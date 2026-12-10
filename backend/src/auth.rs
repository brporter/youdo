use std::sync::Arc;

use axum::{
    Form, Json, Router,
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

use crate::{oidc::Provider, unavailable};

const SESSION: &str = "__Host-youdo-session";
const ATTEMPT: &str = "__Host-youdo-login";

#[derive(Clone)]
pub struct Auth {
    pub pool: PgPool,
    pub origin: String,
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
    account: Option<Account>,
    providers: Vec<&'static str>,
    #[serde(rename = "developmentLogin")]
    development_login: bool,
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
    fn provider(&self, name: &str) -> ResultStatus<&Provider> {
        self.providers
            .iter()
            .find(|provider| provider.name == name)
            .ok_or(StatusCode::NOT_FOUND)
    }

    async fn account(&self, jar: &CookieJar) -> ResultStatus<Option<Account>> {
        let Some(token) = jar
            .get(SESSION)
            .map(Cookie::value)
            .filter(|token| token.len() == 43)
        else {
            return Ok(None);
        };
        sqlx::query_as(
            "SELECT a.id, a.provider FROM sessions s JOIN accounts a ON a.id = s.account_id
             WHERE s.token_hash = $1 AND s.expires_at > now() AND (a.provider <> 'development' OR $2)",
        )
        .bind(digest(token).as_slice())
        .bind(cfg!(debug_assertions) && self.development_login)
        .fetch_optional(&self.pool)
        .await
        .map_err(unavailable)
    }

    async fn session(
        &self,
        provider: &str,
        issuer: &str,
        subject: &str,
        previous: Option<&str>,
    ) -> ResultStatus<String> {
        let token = new_session()?;
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO accounts(provider, issuer, subject) VALUES ($1, $2, $3)
             ON CONFLICT (provider, issuer, subject) DO UPDATE SET subject = EXCLUDED.subject
             RETURNING id",
        )
        .bind(provider)
        .bind(issuer)
        .bind(subject)
        .fetch_one(&mut *transaction)
        .await
        .map_err(unavailable)?;
        sqlx::query(
            "INSERT INTO account_workspaces (account_id) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .execute(&mut *transaction)
        .await
        .map_err(unavailable)?;
        sqlx::query("DELETE FROM sessions WHERE expires_at <= now() OR token_hash = $1")
            .bind(previous.map(digest).as_ref().map(<[u8; 32]>::as_slice))
            .execute(&mut *transaction)
            .await
            .map_err(unavailable)?;
        sqlx::query("INSERT INTO sessions (token_hash, account_id, expires_at) VALUES ($1, $2, now() + interval '7 days')")
            .bind(digest(&token).as_slice()).bind(id)
            .execute(&mut *transaction).await.map_err(unavailable)?;
        transaction.commit().await.map_err(unavailable)?;
        Ok(token)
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
    check_account(req.headers(), &account)?;
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        check_origin(req.headers(), &auth.origin)?;
    }
    req.extensions_mut().insert(account);
    Ok(next.run(req).await)
}

async fn session_info(
    State(auth): State<Auth>,
    jar: CookieJar,
) -> ResultStatus<Json<SessionResponse>> {
    Ok(Json(SessionResponse {
        sharing: true,
        account: auth.account(&jar).await?,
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
    State(auth): State<Auth>,
    Path(name): Path<String>,
    jar: CookieJar,
) -> ResultStatus<impl IntoResponse> {
    let provider = auth.provider(&name)?;
    let attempt = provider.authorize().await.map_err(|error| {
        eprintln!("{} authorization unavailable: {error}", provider.name);
        StatusCode::SERVICE_UNAVAILABLE
    })?;
    let mut transaction = auth.pool.begin().await.map_err(unavailable)?;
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
        "INSERT INTO login_attempts (state_hash, provider, nonce, verifier, expires_at)
         VALUES ($1, $2, $3, $4, now() + interval '10 minutes')",
    )
    .bind(digest(&attempt.state).as_slice())
    .bind(provider.name)
    .bind(attempt.nonce)
    .bind(attempt.verifier)
    .execute(&mut *transaction)
    .await
    .map_err(unavailable)?;
    transaction.commit().await.map_err(unavailable)?;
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
    state: Option<String>,
    code: Option<String>,
}

async fn callback(
    auth: &Auth,
    name: &str,
    jar: &CookieJar,
    data: Callback,
) -> ResultStatus<String> {
    let provider = auth.provider(name)?;
    let state = data
        .state
        .filter(|value| value.len() <= 128)
        .ok_or(StatusCode::BAD_REQUEST)?;
    if jar.get(ATTEMPT).map(Cookie::value) != Some(&state) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let attempt: Option<(String, Option<String>)> = sqlx::query_as(
        "DELETE FROM login_attempts WHERE state_hash = $1 AND provider = $2 AND expires_at > now()
         RETURNING nonce, verifier",
    )
    .bind(digest(state).as_slice())
    .bind(provider.name)
    .fetch_optional(&auth.pool)
    .await
    .map_err(unavailable)?;
    let (nonce, verifier) = attempt.ok_or(StatusCode::BAD_REQUEST)?;
    let code = data
        .code
        .filter(|value| !value.is_empty() && value.len() <= 4096)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let identity = provider
        .verify(code, nonce, verifier)
        .await
        .map_err(|error| {
            eprintln!("{} sign-in failed: {error}", provider.name);
            StatusCode::UNAUTHORIZED
        })?;
    auth.session(
        provider.name,
        &identity.issuer,
        &identity.subject,
        jar.get(SESSION).map(Cookie::value),
    )
    .await
}

async fn finish(auth: Auth, name: String, jar: CookieJar, data: Callback) -> Response {
    let matches_attempt = jar
        .get(ATTEMPT)
        .is_some_and(|cookie| Some(cookie.value()) == data.state.as_deref());
    let result = callback(&auth, &name, &jar, data).await;
    let jar = if matches_attempt {
        jar.remove(remove(ATTEMPT))
    } else {
        jar
    };
    match result {
        Ok(token) => (
            jar.add(cookie(SESSION, token, SameSite::Lax, 604800)),
            Redirect::to("/?auth=complete"),
        )
            .into_response(),
        Err(_) => (jar, Redirect::to("/?auth=failed")).into_response(),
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
        Redirect::to("/?auth=complete"),
    ))
}

pub fn routes(auth: Auth) -> Router {
    let router = Router::new();
    #[cfg(debug_assertions)]
    let router = router.route("/auth/development", post(development_sign_in));
    router
        .route("/api/session", get(session_info))
        .route("/auth/logout", post(logout))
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
