mod dashboard;
mod deletion;
pub(crate) use dashboard::{gate_listener, gate_routes, local_dashboard};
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
    pub legacy_key: Option<[u8; 32]>,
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
    #[serde(rename = "itemSync")]
    item_sync: bool,
    account: Option<Account>,
    providers: Vec<&'static str>,
    #[serde(rename = "developmentLogin")]
    development_login: bool,
    admin: bool,
    #[serde(rename = "dashboardEnabled")]
    dashboard_enabled: bool,
    #[serde(rename = "browserTelemetry")]
    browser_telemetry: bool,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SiteFlags {
    pub(crate) dashboard: bool,
    pub(crate) browser: bool,
    pub(crate) local: bool,
}

#[derive(sqlx::FromRow)]
struct BrowserAccount {
    #[sqlx(flatten)]
    account: Account,
    admin: bool,
    local_identity: bool,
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

    async fn account(&self, jar: &CookieJar) -> ResultStatus<Option<Account>> {
        Ok(self
            .browser_account(jar)
            .await?
            .map(|session| session.account))
    }

    async fn browser_account(&self, jar: &CookieJar) -> ResultStatus<Option<BrowserAccount>> {
        crate::telemetry::internal("auth.session", async {
            let Some(token) = jar.get(SESSION).map(Cookie::value).filter(|token| token.len() == 43) else {
                return Ok(None);
            };
            crate::telemetry::client("db.session.lookup", sqlx::query_as(
                "SELECT a.id, a.provider, a.admin,
                 (a.provider='development' AND a.issuer='youdo-local' AND a.subject='developer') AS local_identity
                 FROM sessions s JOIN accounts a ON a.id = s.account_id
                 WHERE s.token_hash = $1 AND s.expires_at > now() AND (a.provider <> 'development' OR $2)",
            )
            .bind(digest(token).as_slice())
            .bind(cfg!(debug_assertions) && self.development_login)
            .fetch_optional(&self.pool))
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
        let rows = crate::sync::legacy_mode(connection, true).await?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO accounts(provider, issuer, subject) VALUES ($1, $2, $3)
             ON CONFLICT (provider, issuer, subject) DO UPDATE SET subject = EXCLUDED.subject
             RETURNING id",
        )
        .bind(provider)
        .bind(issuer)
        .bind(subject)
        .fetch_one(&mut *connection)
        .await
        .map_err(unavailable)?;
        sqlx::query(
            "INSERT INTO account_workspaces (account_id, storage_version) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(if rows { 2_i16 } else { 1_i16 })
        .execute(connection)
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
    ) -> ResultStatus<String> {
        telemetry::internal("session.create", async {
        let token = new_session()?;
        let mut transaction = telemetry::client("db.begin", self.pool.begin()).await.map_err(unavailable)?;
        let id = Self::ensure_account(&mut transaction, provider, issuer, subject).await?;
        sqlx::query("DELETE FROM sessions WHERE expires_at <= now() OR token_hash = $1")
            .bind(previous.map(digest).as_ref().map(<[u8; 32]>::as_slice))
            .execute(&mut *transaction)
            .await
            .map_err(unavailable)?;
        sqlx::query("INSERT INTO sessions (token_hash, account_id, expires_at) VALUES ($1, $2, now() + interval '7 days')")
            .bind(digest(&token).as_slice()).bind(id)
            .execute(&mut *transaction).await.map_err(unavailable)?;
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
    crate::telemetry::allow_legacy_hint(&req);
    req.extensions_mut().insert(account);
    Ok(next.run(req).await)
}

async fn session_info(
    State(auth): State<Auth>,
    Extension(flags): Extension<SiteFlags>,
    jar: CookieJar,
) -> ResultStatus<Json<SessionResponse>> {
    let session = auth.browser_account(&jar).await?;
    let admin = session
        .as_ref()
        .is_some_and(|session| dashboard::eligible(&auth, session, flags.local));
    Ok(Json(SessionResponse {
        sharing: true,
        item_sync: std::env::var("YOUDO_SYNC_V2_WEB").as_deref() == Ok("1"),
        account: session.map(|session| session.account),
        admin,
        dashboard_enabled: flags.dashboard,
        browser_telemetry: flags.browser,
        development_login: cfg!(debug_assertions) && auth.development_login,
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
        sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
            .bind(digest(token.value()).as_slice())
            .execute(&auth.pool)
            .await
            .map_err(unavailable)?;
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
}

async fn start_login(
    State(auth): State<Auth>,
    Path(name): Path<String>,
    jar: CookieJar,
    purpose: LoginPurpose,
) -> ResultStatus<impl IntoResponse> {
    let (challenge, app_state, deletion_id) = match &purpose {
        LoginPurpose::Native(parameters) => (
            Some(parameters.challenge.as_str()),
            Some(parameters.state.as_str()),
            None,
        ),
        LoginPurpose::Delete(id) => (None, None, Some(id.as_str())),
        LoginPurpose::Browser => (None, None, None),
    };
    let provider = auth.provider(&name)?;
    let attempt = provider
        .authorize(deletion_id.is_some())
        .await
        .map_err(|error| {
            eprintln!("{} authorization unavailable: {error}", provider.name);
            StatusCode::SERVICE_UNAVAILABLE
        })?;
    let mut transaction = telemetry::client("db.begin", auth.pool.begin())
        .await
        .map_err(unavailable)?;
    // Serialize the cap check and insertion across application instances.
    sqlx::query("SELECT pg_advisory_xact_lock(4655151207290294)")
        .execute(&mut *transaction)
        .await
        .map_err(unavailable)?;
    sqlx::query("DELETE FROM login_attempts WHERE expires_at <= now()")
        .execute(&mut *transaction)
        .await
        .map_err(unavailable)?;
    if !sqlx::query_scalar::<_, bool>("SELECT count(*) < 2000 FROM login_attempts")
        .fetch_one(&mut *transaction)
        .await
        .map_err(unavailable)?
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    sqlx::query(
        "INSERT INTO login_attempts (state_hash, provider, nonce, verifier, expires_at, native_challenge, native_state, deletion_id)
         VALUES ($1, $2, $3, $4, now() + interval '10 minutes', $5, $6, $7)",
    )
    .bind(digest(&attempt.state).as_slice())
    .bind(provider.name)
    .bind(attempt.nonce)
    .bind(attempt.verifier)
    .bind(challenge)
    .bind(app_state)
    .bind(deletion_id)
    .execute(&mut *transaction)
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
}

#[derive(sqlx::FromRow)]
struct LoginAttempt {
    nonce: String,
    verifier: Option<String>,
    native_challenge: Option<String>,
    native_state: Option<String>,
    deletion_id: Option<String>,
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
    let attempt: Option<LoginAttempt> = sqlx::query_as(
        "DELETE FROM login_attempts WHERE state_hash = $1 AND provider = $2 AND expires_at > now()
         RETURNING nonce, verifier, native_challenge, native_state, deletion_id",
    )
    .bind(digest(state).as_slice())
    .bind(provider.name)
    .fetch_optional(&auth.pool)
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
                attempt.deletion_id.is_some(),
            )
            .await
            .map_err(|error| {
                eprintln!("{} sign-in failed: {error}", provider.name);
                StatusCode::UNAUTHORIZED
            })?;
        if let Some(id) = attempt.deletion_id {
            deletion::apply(auth, &id, provider, identity).await?;
            return Ok(LoginDestination::Deleted);
        }
        if let (Some(challenge), Some(state)) = (attempt.native_challenge, attempt.native_state) {
            let callback = native::handoff(
                auth,
                provider.name,
                &identity.issuer,
                &identity.subject,
                challenge,
                state,
            )
            .await?;
            return Ok(LoginDestination::Native(callback));
        }
        auth.session(
            provider.name,
            &identity.issuer,
            &identity.subject,
            jar.get(SESSION).map(Cookie::value),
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
    let failure = if attempt.deletion_id.is_some() {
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
        )
        .await?;
    Ok((
        jar.add(cookie(SESSION, token, SameSite::Lax, 604800)),
        Redirect::to(&auth.browser_return("complete")),
    ))
}

pub fn routes(auth: Auth) -> Router {
    let router = Router::new();
    #[cfg(debug_assertions)]
    let router = router.route("/auth/development", post(development_sign_in));
    let authenticated = Router::new()
        .route("/api/v1/account-deletions", post(deletion::prepare))
        .route_layer(axum::middleware::from_fn_with_state(
            auth.clone(),
            native::authenticate,
        ));
    router
        .merge(authenticated)
        .route("/api/v1/account-deletions/{id}", get(deletion::status))
        .route("/auth/delete/{id}", get(deletion::begin))
        .route(
            "/auth/delete/complete",
            get(|| async { "Return to YouDo to check your account deletion request." }),
        )
        .route("/api/session", get(session_info))
        .route("/auth/logout", post(logout))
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
