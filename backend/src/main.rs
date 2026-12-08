mod workspace;

use std::{env, net::SocketAddr};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{Next, from_fn, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use subtle::ConstantTimeEq;
use tower_http::services::{ServeDir, ServeFile};

const WORKSPACE_LIMIT: usize = 1_500_000;

#[derive(Debug, Serialize, sqlx::FromRow)]
struct Snapshot {
    revision: i64,
    workspace: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveRequest {
    base_revision: i64,
    workspace: Value,
}

type ApiResult = Result<Json<Snapshot>, StatusCode>;

async fn load(pool: &PgPool) -> Result<Snapshot, sqlx::Error> {
    sqlx::query_as("SELECT revision, document AS workspace FROM workspace WHERE singleton")
        .fetch_one(pool)
        .await
}

fn unavailable(error: sqlx::Error) -> StatusCode {
    eprintln!("Workspace database operation failed: {}", error);
    StatusCode::SERVICE_UNAVAILABLE
}

async fn read_workspace(State(pool): State<PgPool>) -> ApiResult {
    load(&pool).await.map(Json).map_err(unavailable)
}

async fn save_workspace(State(pool): State<PgPool>, Json(request): Json<SaveRequest>) -> ApiResult {
    if request.base_revision < 0 || !workspace::validate(&request.workspace) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let updated = sqlx::query_as(
        "UPDATE workspace SET revision = revision + 1, document = $2
         WHERE singleton AND revision = $1 RETURNING revision, document AS workspace",
    )
    .bind(request.base_revision)
    .bind(request.workspace)
    .fetch_optional(&pool)
    .await
    .map_err(unavailable)?;

    updated.map(Json).ok_or(StatusCode::CONFLICT)
}

async fn authenticate(State(expected): State<[u8; 32]>, req: Request, next: Next) -> Response {
    let authenticated = req
        .headers()
        .get(header::AUTHORIZATION)
        .is_some_and(|value| {
            let key = value
                .to_str()
                .ok()
                .and_then(|value| value.split_once(' '))
                .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                .map(|(_, key)| key);
            key.is_some_and(|key| {
                let actual: [u8; 32] = Sha256::digest(key).into();
                bool::from(actual.ct_eq(&expected))
            })
        });
    if authenticated {
        return next.run(req).await;
    }
    StatusCode::UNAUTHORIZED.into_response()
}

async fn response_headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; form-action 'self'"),
    );
    response
}

async fn ready(State(pool): State<PgPool>) -> StatusCode {
    match sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&pool)
        .await
    {
        Ok(1) => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install SIGTERM handler");
        tokio::select! {
            _ = term.recv() => {},
            _ = tokio::signal::ctrl_c() => {},
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

fn app_router(pool: PgPool, expected: [u8; 32], web: &str) -> Router {
    let private = Router::new()
        .route("/api/workspace", get(read_workspace).put(save_workspace))
        .layer(DefaultBodyLimit::max(WORKSPACE_LIMIT))
        .route_layer(from_fn_with_state(expected, authenticate))
        .with_state(pool.clone());
    Router::new()
        .merge(private)
        .nest(
            "/api",
            Router::new().fallback(|| async { StatusCode::NOT_FOUND }),
        )
        .route_service("/", ServeFile::new(format!("{web}/index.html")))
        .fallback_service(ServeDir::new(web))
        .route("/health", get(|| async { StatusCode::OK }))
        .route("/ready", get(ready))
        .with_state(pool)
        .layer(from_fn(response_headers))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let access_key = env::var("YOUDO_ACCESS_KEY")?;
    if access_key.len() != 64 || !access_key.bytes().all(|value| value.is_ascii_hexdigit()) {
        return Err("YOUDO_ACCESS_KEY must be a 64-character hexadecimal key".into());
    }
    let expected: [u8; 32] = Sha256::digest(access_key).into();
    let addr: SocketAddr = env::var("YOUDO_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8080".into())
        .parse()?;
    let web = env::var("YOUDO_WEB_ROOT").unwrap_or_else(|_| "dist".into());
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&env::var("DATABASE_URL")?)
        .await?;
    sqlx::migrate!().run(&pool).await?;

    let app = app_router(pool, expected, &web);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("YouDo listening on {}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Method};
    use tower::ServiceExt;

    #[tokio::test]
    async fn public_site_and_private_api_have_separate_access_controls() {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://unused:unused@127.0.0.1/unused")
            .unwrap();
        let app = app_router(
            pool,
            Sha256::digest("test-key").into(),
            concat!(env!("CARGO_MANIFEST_DIR"), "/.."),
        );
        for path in ["/", "/index.html", "/health"] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
        }
        for method in [Method::GET, Method::PUT] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri("/api/workspace")
                        .header(header::AUTHORIZATION, "Bearer wrong-key")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
        }
    }
}
