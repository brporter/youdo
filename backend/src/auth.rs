mod deletion;
mod links;
mod merge;
pub(crate) mod native;

use std::sync::Arc;

use axum::{
    Extension, Form, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::{oidc::Provider, telemetry, unavailable};

const SESSION: &str = "__Host-youdo-session";
const ATTEMPT: &str = "__Host-youdo-login";

#[derive(Clone)]
pub struct Auth {
    pub pool: PgPool,
    pub origin: String,
    pub base_path: String,
    pub development_login: bool,
    pub providers: Arc<Vec<Provider>>,
}

#[derive(Clone, Serialize, sqlx::FromRow)]
pub struct Account {
    #[serde(serialize_with = "as_string")]
    pub id: i64,
    pub provider: String,
}

fn as_string<S: serde::Serializer>(id: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(id)
}

#[derive(Serialize)]
struct SessionResponse {
    sharing: bool,
    account: Option<Account>,
    #[serde(rename = "signIns")]
    sign_ins: Option<serde_json::Value>,
    ios: Vec<serde_json::Value>,
    providers: Vec<&'static str>,
    #[serde(rename = "developmentLogin")]
    development_login: bool,
    #[serde(rename = "browserTelemetry")]
    browser_telemetry: bool,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SiteFlags {
    pub(crate) browser: crate::telemetry::browser::Reporting,
}

type ResultStatus<T> = Result<T, StatusCode>;

pub fn digest(value: impl AsRef<[u8]>) -> [u8; 32] {
    Sha256::digest(value).into()
}

pub(crate) fn new_session() -> ResultStatus<String> {
    let mut token = [0_u8; 32];
    getrandom::fill(&mut token).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(URL_SAFE_NO_PAD.encode(token))
}

fn cookie(name: &'static str, value: String, same_site: SameSite, seconds: i64) -> Cookie<'static> {
    Cookie::build((name, value))
        .path("/")
        .secure(true)
        .http_only(true)
        .same_site(same_site)
        .max_age(time::Duration::seconds(seconds))
        .build()
}

fn remove(name: &'static str) -> Cookie<'static> {
    cookie(name, String::new(), SameSite::Lax, 0)
}

impl Auth {
    pub(super) fn public_base(&self) -> String {
        format!("{}{}", self.origin, self.base_path)
    }

    fn browser_return(&self, outcome: &str) -> String {
        format!("{}/?auth={outcome}", self.base_path)
    }

    fn provider(&self, name: &str) -> ResultStatus<&Provider> {
        self.providers
            .iter()
            .find(|provider| provider.name == name)
            .ok_or(StatusCode::NOT_FOUND)
    }

    async fn end_session(&self, token: &str) -> ResultStatus<()> {
        telemetry::client(
            "db.session.delete",
            sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
                .bind(digest(token).as_slice())
                .execute(&mut *telemetry::acquire(&self.pool).await.map_err(unavailable)?),
        )
        .await
        .map_err(unavailable)?;
        Ok(())
    }

    async fn account(&self, jar: &CookieJar) -> ResultStatus<Option<Account>> {
        crate::telemetry::internal("auth.session", async {
            let Some(token) = jar.get(SESSION).map(Cookie::value).filter(|token| token.len() == 43) else {
                return Ok(None);
            };
            crate::telemetry::client("db.session.lookup", sqlx::query_as(
                "SELECT a.id, coalesce(s.provider,a.provider) AS provider
                 FROM sessions s JOIN accounts a ON a.id = s.account_id
                 WHERE s.token_hash = $1 AND s.expires_at > now() AND (a.provider <> 'development' OR $2)",
            )
            .bind(digest(token).as_slice())
            .bind(cfg!(debug_assertions) && self.development_login)
            .fetch_optional(&mut *telemetry::acquire(&self.pool).await.map_err(unavailable)?))
            .await
            .map_err(unavailable)
        }).await
    }

    async fn ensure_account(
        connection: &mut sqlx::PgConnection,
        provider: &str,
        issuer: &str,
        subject: &str,
    ) -> ResultStatus<i64> {
        telemetry::internal("account.ensure", async {
        crate::sync::ensure_writable(connection).await?;
        // Serialize first sign-in with a concurrent link of the same identity.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(subject).execute(&mut *connection).await.map_err(unavailable)?;
        let id: i64 = telemetry::client("db.account.ensure", sqlx::query_scalar(
            "WITH existing AS (
                SELECT account_id FROM account_identities WHERE provider=$1 AND issuer=$2 AND subject=$3 FOR UPDATE
             ), created AS (
                INSERT INTO accounts(provider, issuer, subject)
                SELECT $1,$2,$3 WHERE NOT EXISTS(SELECT FROM existing) RETURNING id
             ) SELECT account_id FROM existing UNION ALL SELECT id FROM created",
        )
        .bind(provider)
        .bind(issuer)
        .bind(subject)
        .fetch_one(&mut *connection))
        .await
        .map_err(unavailable)?;
        telemetry::client("db.workspace.ensure", sqlx::query(
            "INSERT INTO account_workspaces (account_id) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .execute(connection))
        .await
        .map_err(unavailable)?;
        Ok(id)
    }).await
    }

    async fn session(
        &self,
        provider: &str,
        issuer: &str,
        subject: &str,
        previous: Option<&str>,
        profile: Option<&crate::oidc::VerifiedIdentity>,
    ) -> ResultStatus<String> {
        telemetry::internal("session.create", async {
        let token = new_session()?;
        let mut transaction = telemetry::begin(&self.pool).await.map_err(unavailable)?;
        let id = Self::ensure_account(&mut transaction, provider, issuer, subject).await?;
        if let Some(profile)=profile {remember_email(&mut transaction,provider,profile).await?;}
        telemetry::client("db.session.cleanup", sqlx::query("DELETE FROM sessions WHERE expires_at <= now() OR token_hash = $1")
            .bind(previous.map(digest).as_ref().map(<[u8; 32]>::as_slice))
            .execute(&mut *transaction))
            .await
            .map_err(unavailable)?;
        telemetry::client("db.session.create", sqlx::query("INSERT INTO sessions (token_hash, account_id, provider, expires_at) VALUES ($1, $2, $3, now() + interval '7 days')")
            .bind(digest(&token).as_slice()).bind(id).bind(provider)
            .execute(&mut *transaction)).await.map_err(unavailable)?;
        telemetry::client("db.commit", transaction.commit()).await.map_err(unavailable)?;
        telemetry::action("sign_in");
        Ok(token)
    }).await
    }
}

pub fn check_origin(headers: &HeaderMap, expected: &str) -> ResultStatus<()> {
    if headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        == Some(expected)
    {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

fn check_account(headers: &HeaderMap, account: &Account) -> ResultStatus<()> {
    let expected = account.id.to_string();
    if headers
        .get("x-youdo-account")
        .and_then(|value| value.to_str().ok())
        != Some(expected.as_str())
    {
        // Another browser tab may have switched the account cookie. Never let
        // the previous account's local cache update the new account's workspace.
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

pub async fn authenticate(
    State(auth): State<Auth>,
    mut req: Request,
    next: Next,
) -> ResultStatus<Response> {
    let jar = CookieJar::from_headers(req.headers());
    let account = auth.account(&jar).await?.ok_or(StatusCode::UNAUTHORIZED)?;
    crate::telemetry::local("auth.account_check", || {
        check_account(req.headers(), &account)
    })?;
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        crate::telemetry::local("auth.origin", || check_origin(req.headers(), &auth.origin))?;
    }
    req.extensions_mut().insert(account);
    Ok(next.run(req).await)
}

async fn session_info(
    State(auth): State<Auth>,
    Extension(flags): Extension<SiteFlags>,
    jar: CookieJar,
) -> ResultStatus<Json<SessionResponse>> {
    let account = auth.account(&jar).await?;
    let sign_ins = if let Some(active) = account.clone() {
        Some(
            links::methods(State(auth.clone()), Extension(active))
                .await?
                .0,
        )
    } else {
        None
    };
    Ok(Json(SessionResponse {
        sign_ins,
        sharing: true,
        account,
        browser_telemetry: flags.browser == crate::telemetry::browser::Reporting::Enabled,
        development_login: cfg!(debug_assertions) && auth.development_login,
        ios: auth
            .providers
            .iter()
            .filter_map(Provider::ios_config)
            .collect(),
        providers: auth
            .providers
            .iter()
            .map(|provider| provider.name)
            .collect(),
    }))
}

async fn logout(
    State(auth): State<Auth>,
    headers: HeaderMap,
    jar: CookieJar,
) -> ResultStatus<impl IntoResponse> {
    check_origin(&headers, &auth.origin)?;
    if let Some(account) = auth.account(&jar).await? {
        check_account(&headers, &account)?;
    }
    if let Some(token) = jar.get(SESSION) {
        auth.end_session(token.value()).await?;
    }
    Ok((jar.remove(remove(SESSION)), StatusCode::NO_CONTENT))
}

async fn start(
    auth: State<Auth>,
    path: Path<String>,
    jar: CookieJar,
) -> ResultStatus<impl IntoResponse> {
    start_login(auth, path, jar, LoginPurpose::Browser).await
}

enum LoginPurpose {
    Browser,
    Native(native::Initiate),
    Delete(String),
    Link(String),
}

async fn start_login(
    State(auth): State<Auth>,
    Path(name): Path<String>,
    jar: CookieJar,
    purpose: LoginPurpose,
) -> ResultStatus<impl IntoResponse> {
    let link_id = if let LoginPurpose::Link(id) = &purpose {
        Some(id)
    } else {
        None
    };
    let (challenge, app_state, deletion_id) = match &purpose {
        LoginPurpose::Native(parameters) => (
            Some(parameters.challenge.as_str()),
            Some(parameters.state.as_str()),
            None,
        ),
        LoginPurpose::Delete(id) => (None, None, Some(id.as_str())),
        LoginPurpose::Link(_) | LoginPurpose::Browser => (None, None, None),
    };
    let provider = auth.provider(&name)?;
    let attempt = provider
        .authorize(crate::oidc::Purpose::for_attempt(
            deletion_id,
            link_id.map(String::as_str),
        ))
        .await
        .map_err(|error| {
            eprintln!("{} authorization unavailable: {error}", provider.name);
            StatusCode::SERVICE_UNAVAILABLE
        })?;
    let mut transaction = telemetry::begin(&auth.pool).await.map_err(unavailable)?;
    // Serialize the cap check and insertion across application instances.
    telemetry::client(
        "db.login.lock",
        sqlx::query("SELECT pg_advisory_xact_lock(4655151207290294)").execute(&mut *transaction),
    )
    .await
    .map_err(unavailable)?;
    telemetry::client(
        "db.login.cleanup",
        sqlx::query("DELETE FROM login_attempts WHERE expires_at <= now()")
            .execute(&mut *transaction),
    )
    .await
    .map_err(unavailable)?;
    if !telemetry::client(
        "db.login.capacity",
        sqlx::query_scalar::<_, bool>("SELECT count(*) < 2000 FROM login_attempts")
            .fetch_one(&mut *transaction),
    )
    .await
    .map_err(unavailable)?
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    telemetry::client("db.login.create", sqlx::query(
        "INSERT INTO login_attempts (state_hash, provider, nonce, verifier, expires_at, native_challenge, native_state, deletion_id, link_id)
         VALUES ($1, $2, $3, $4, now() + interval '10 minutes', $5, $6, $7, $8)",
    )
    .bind(digest(&attempt.state).as_slice())
    .bind(provider.name)
    .bind(attempt.nonce)
    .bind(attempt.verifier)
    .bind(challenge)
    .bind(app_state)
    .bind(deletion_id).bind(link_id)
    .execute(&mut *transaction))
    .await
    .map_err(unavailable)?;
    telemetry::client("db.commit", transaction.commit())
        .await
        .map_err(unavailable)?;
    let mode = if provider.name == "apple" {
        SameSite::None
    } else {
        SameSite::Lax
    };
    Ok((
        jar.add(cookie(ATTEMPT, attempt.state, mode, 600)),
        Redirect::to(&attempt.url),
    ))
}

#[derive(Deserialize)]
struct Callback {
    error: Option<String>,
    state: Option<String>,
    code: Option<String>,
}

enum LoginDestination {
    Browser(String),
    Native(String),
    Deleted,
    Next(String, String),
}

#[derive(sqlx::FromRow)]
struct LoginAttempt {
    nonce: String,
    verifier: Option<String>,
    native_challenge: Option<String>,
    native_state: Option<String>,
    deletion_id: Option<String>,
    link_id: Option<String>,
}
async fn consume_attempt<'a>(
    auth: &'a Auth,
    name: &str,
    jar: &CookieJar,
    data: &Callback,
) -> ResultStatus<(&'a Provider, LoginAttempt)> {
    let provider = auth.provider(name)?;
    let state = data
        .state
        .as_deref()
        .filter(|value| value.len() <= 128)
        .ok_or(StatusCode::BAD_REQUEST)?;
    if jar.get(ATTEMPT).map(Cookie::value) != Some(state) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let attempt: Option<LoginAttempt> = telemetry::client("db.login.consume", sqlx::query_as(
        "DELETE FROM login_attempts WHERE state_hash = $1 AND provider = $2 AND expires_at > now()
         RETURNING nonce, verifier, native_challenge, native_state, deletion_id, link_id",
    )
    .bind(digest(state).as_slice())
    .bind(provider.name)
    .fetch_optional(&mut *telemetry::acquire(&auth.pool).await.map_err(unavailable)?))
    .await
    .map_err(unavailable)?;
    let attempt = attempt.ok_or(StatusCode::BAD_REQUEST)?;
    Ok((provider, attempt))
}

async fn callback(
    auth: &Auth,
    provider: &Provider,
    attempt: LoginAttempt,
    jar: &CookieJar,
    data: Callback,
) -> ResultStatus<LoginDestination> {
    telemetry::internal("oidc.callback", async {
        if data.error.is_some() {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let code = data
            .code
            .filter(|value| !value.is_empty() && value.len() <= 4096)
            .ok_or(StatusCode::BAD_REQUEST)?;
        let identity = provider
            .verify(
                code,
                attempt.nonce,
                attempt.verifier,
                crate::oidc::Purpose::for_attempt(
                    attempt.deletion_id.as_deref(),
                    attempt.link_id.as_deref(),
                ),
            )
            .await
            .map_err(|error| {
                eprintln!("{} sign-in failed: {error}", provider.name);
                StatusCode::UNAUTHORIZED
            })?;
        if let Some(id) = attempt.link_id {
            return links::prove(auth, id, provider.name, identity).await;
        }
        if let Some(id) = attempt.deletion_id {
            deletion::apply(auth, &id, provider, identity).await?;
            return Ok(LoginDestination::Deleted);
        }
        if let (Some(challenge), Some(state)) = (attempt.native_challenge, attempt.native_state) {
            let callback =
                native::handoff(auth, provider.name, &identity, challenge, state).await?;
            return Ok(LoginDestination::Native(callback));
        }
        auth.session(
            provider.name,
            &identity.issuer,
            &identity.subject,
            jar.get(SESSION).map(Cookie::value),
            Some(&identity),
        )
        .await
        .map(LoginDestination::Browser)
    })
    .await
}

async fn finish(auth: Auth, name: String, jar: CookieJar, data: Callback) -> Response {
    let matches_attempt = jar
        .get(ATTEMPT)
        .is_some_and(|cookie| Some(cookie.value()) == data.state.as_deref());
    let attempt = consume_attempt(&auth, &name, &jar, &data).await;
    let jar = if matches_attempt {
        jar.remove(remove(ATTEMPT))
    } else {
        jar
    };
    let Ok((provider, attempt)) = attempt else {
        return (jar, Redirect::to(&auth.browser_return("failed"))).into_response();
    };
    // Only the consumed attempt can select the return path and app state.
    let failure = if attempt.link_id.is_some() {
        format!(
            "{}/auth/link/complete?error=auth_failed",
            auth.public_base()
        )
    } else if attempt.deletion_id.is_some() {
        format!(
            "{}/auth/delete/complete?error=auth_failed",
            auth.public_base()
        )
    } else if let Some(state) = &attempt.native_state {
        format!(
            "{}/auth/native/complete?error=auth_failed&state={state}",
            auth.public_base()
        )
    } else {
        auth.browser_return("failed")
    };
    match callback(&auth, provider, attempt, &jar, data).await {
        Ok(LoginDestination::Next(id, target)) => {
            start_login(State(auth), Path(target), jar, LoginPurpose::Link(id))
                .await
                .into_response()
        }
        Ok(LoginDestination::Deleted) => (
            jar.remove(remove(SESSION)),
            Redirect::to(&format!("{}/auth/delete/complete", auth.public_base())),
        )
            .into_response(),
        Ok(LoginDestination::Native(callback)) => (jar, Redirect::to(&callback)).into_response(),
        Ok(LoginDestination::Browser(token)) => (
            jar.add(cookie(SESSION, token, SameSite::Lax, 604800)),
            Redirect::to(&auth.browser_return("complete")),
        )
            .into_response(),
        Err(_) => (jar, Redirect::to(&failure)).into_response(),
    }
}

async fn callback_query(
    State(auth): State<Auth>,
    Path(name): Path<String>,
    jar: CookieJar,
    Query(data): Query<Callback>,
) -> Response {
    if name == "apple" {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    finish(auth, name, jar, data).await
}

async fn callback_form(
    State(auth): State<Auth>,
    Path(name): Path<String>,
    jar: CookieJar,
    Form(data): Form<Callback>,
) -> Response {
    if name != "apple" {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    finish(auth, name, jar, data).await
}

#[cfg(debug_assertions)]
async fn development_sign_in(
    State(auth): State<Auth>,
    headers: HeaderMap,
    jar: CookieJar,
) -> ResultStatus<impl IntoResponse> {
    if !auth.development_login {
        return Err(StatusCode::NOT_FOUND);
    }
    check_origin(&headers, &auth.origin)?;
    let token = auth
        .session(
            "development",
            "youdo-local",
            "developer",
            jar.get(SESSION).map(Cookie::value),
            None,
        )
        .await?;
    Ok((
        jar.add(cookie(SESSION, token, SameSite::Lax, 604800)),
        Redirect::to(&auth.browser_return("complete")),
    ))
}

async fn remember_email(
    db: &mut sqlx::PgConnection,
    provider: &str,
    profile: &crate::oidc::VerifiedIdentity,
) -> ResultStatus<()> {
    if let Some(email) = &profile.email {
        sqlx::query("UPDATE account_identities SET email=$4,verified=$5 WHERE provider=$1 AND issuer=$2 AND subject=$3")
            .bind(provider).bind(&profile.issuer).bind(&profile.subject).bind(email).bind(profile.verified)
            .execute(db).await.map_err(unavailable)?;
    }
    Ok(())
}

pub fn routes(auth: Auth) -> Router {
    let router = Router::new();
    #[cfg(debug_assertions)]
    let router = router.route("/auth/development", post(development_sign_in));
    let authenticated = Router::new()
        .route("/api/v1/sign-ins", get(links::methods).post(links::review))
        .route("/api/v1/sign-ins/{provider}", post(links::prepare))
        .route("/api/v1/account-deletions", post(deletion::prepare))
        .route_layer(axum::middleware::from_fn_with_state(
            auth.clone(),
            native::authenticate,
        ));
    router
        .merge(authenticated)
        .route(
            "/auth/link/complete",
            get(|| async { "Return to YouDo to review your sign-in methods." }),
        )
        .route("/auth/link/{id}", get(links::begin))
        .route("/api/v1/account-deletions/{id}", get(deletion::status))
        .route("/auth/delete/{id}", get(deletion::begin))
        .route(
            "/auth/delete/complete",
            get(|| async { "Return to YouDo to check your account deletion request." }),
        )
        .route("/api/session", get(session_info))
        .route("/auth/logout", post(logout))
        .route("/api/v1/ios/{provider}/challenge", post(native::challenge))
        .route("/api/v1/ios/{provider}/login", post(native::app_login))
        .route("/auth/native/{provider}", get(native::begin))
        .route(
            "/api/v1/native-session",
            post(native::exchange).delete(native::revoke),
        )
        .route("/auth/{provider}/start", get(start))
        .route(
            "/auth/{provider}/callback",
            get(callback_query).post(callback_form),
        )
        .layer(DefaultBodyLimit::max(16_384))
        .with_state(auth)
}

#[cfg(test)]
mod tests;
