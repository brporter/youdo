use std::{
    env,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use axum_extra::extract::cookie::CookieJar;
use tokio::{net::TcpListener, sync::Semaphore};

use super::{Auth, BrowserAccount, ResultStatus, SESSION, check_origin};
use crate::telemetry;

const PREFIX: &str = "/admin/telemetry";
const QUERY: &str = "/admin/telemetry/api/ds/query";
const MAX_PENDING: usize = 64;
const AUTH_LIMIT: Duration = Duration::from_millis(750);

pub(crate) fn local_dashboard(auth: &Auth, bind: SocketAddr) -> Result<bool, &'static str> {
    if env::var("YOUDO_LOCAL_DASHBOARD").as_deref() != Ok("1") {
        return Ok(false);
    }
    if cfg!(debug_assertions)
        && auth.development_login
        && bind.ip().is_loopback()
        && auth.origin == "http://127.0.0.1:5173"
        && auth.base_path.is_empty()
        && telemetry::environment() == "development"
    {
        return Ok(true);
    }
    Err("Local dashboard requires isolated loopback development")
}

fn private_bind(bind: &str) -> Option<SocketAddr> {
    let addr: SocketAddr = bind.parse().ok()?;
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_private() && addr.port() == 8081 => Some(addr),
        _ => None,
    }
}

pub(crate) async fn gate_listener() -> Option<TcpListener> {
    if env::var("YOUDO_DASHBOARD_ENABLED").as_deref() != Ok("1") {
        return None;
    }
    let setting = env::var("YOUDO_DASHBOARD_AUTH_BIND").unwrap_or_default();
    listen_private(private_bind(&setting)).await
}

async fn listen_private(addr: Option<SocketAddr>) -> Option<TcpListener> {
    if let Some(addr) = addr
        && let Ok(listener) = TcpListener::bind(addr).await
    {
        return Some(listener);
    }
    eprintln!("Dashboard authorization listener unavailable");
    None
}

#[derive(Clone)]
struct Gate {
    auth: Auth,
    local: bool,
    slots: Arc<Semaphore>,
    pending: Arc<Semaphore>,
}

pub(crate) fn gate_routes(auth: Auth, local: bool) -> Router {
    Router::new()
        .route(telemetry::AUTH_ROUTE, get(authorize))
        .with_state(Gate {
            auth,
            local,
            slots: Arc::new(Semaphore::new(2)),
            pending: Arc::new(Semaphore::new(MAX_PENDING)),
        })
}

pub(super) fn eligible(auth: &Auth, session: &BrowserAccount, local: bool) -> bool {
    if !session.admin {
        return false;
    }
    if session.account.provider == "development" {
        return cfg!(debug_assertions) && local && session.local_identity;
    }
    auth.provider(&session.account.provider).is_ok()
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    Some(value)
}

fn unsafe_credentials(headers: &HeaderMap) -> bool {
    headers.contains_key(header::AUTHORIZATION)
        || headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(';'))
            .filter(|pair| {
                pair.split_once('=')
                    .is_some_and(|(name, _)| name.trim() == SESSION)
            })
            .take(2)
            .count()
            > 1
}

fn validate_request(headers: &HeaderMap, origin: &str) -> ResultStatus<bool> {
    if unsafe_credentials(headers) {
        return Err(StatusCode::FORBIDDEN);
    }
    let path = single(headers, "x-youdo-gate-path").ok_or(StatusCode::FORBIDDEN)?;
    if path != PREFIX && !path.starts_with("/admin/telemetry/") {
        return Err(StatusCode::FORBIDDEN);
    }
    match single(headers, "x-youdo-gate-method") {
        Some("GET" | "HEAD") => {}
        Some("POST") if path == QUERY => {
            check_origin(headers, origin)?;
            if single(headers, "origin") != Some(origin)
                || single(headers, "content-type")
                    .and_then(|value| value.split(';').next())
                    .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"))
                || headers
                    .get_all("sec-fetch-site")
                    .iter()
                    .any(|value| value != "same-origin")
            {
                return Err(StatusCode::FORBIDDEN);
            }
        }
        _ => return Err(StatusCode::FORBIDDEN),
    }
    Ok(single(headers, "x-youdo-gate-navigation") == Some("1"))
}

async fn authorize(
    State(gate): State<Gate>,
    headers: HeaderMap,
    jar: CookieJar,
) -> ResultStatus<Response> {
    let navigation = validate_request(&headers, &gate.auth.origin)?;
    let _pending = gate
        .pending
        .try_acquire()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let session = tokio::time::timeout(AUTH_LIMIT, async {
        let _permit = gate.slots.acquire().await.expect("authorization semaphore");
        gate.auth.browser_account(&jar).await
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)??;
    let Some(session) = session else {
        if navigation {
            return Ok(
                Redirect::to(&format!("{}/?adminSignIn=1", gate.auth.base_path)).into_response(),
            );
        }
        return Err(StatusCode::UNAUTHORIZED);
    };
    if !eligible(&gate.auth, &session, gate.local) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok((
        StatusCode::NO_CONTENT,
        [("x-youdo-grafana-user", format!("yd-{}", session.account.id))],
    )
        .into_response())
}

#[cfg(test)]
mod tests;
