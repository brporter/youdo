mod auth;
mod oidc;
mod workspace;

use std::{env, net::SocketAddr, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{Next, from_fn, from_fn_with_state},
    response::Response,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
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

async fn load(pool: &PgPool, account_id: i64) -> Result<Snapshot, sqlx::Error> {
    sqlx::query_as(
        "SELECT revision, document AS workspace FROM account_workspaces WHERE account_id = $1",
    )
    .bind(account_id)
    .fetch_one(pool)
    .await
}

fn unavailable(error: sqlx::Error) -> StatusCode {
    eprintln!("Workspace database operation failed: {}", error);
    StatusCode::SERVICE_UNAVAILABLE
}

async fn read_workspace(
    State(pool): State<PgPool>,
    Extension(account): Extension<auth::Account>,
) -> ApiResult {
    load(&pool, account.id).await.map(Json).map_err(unavailable)
}

async fn save_workspace(
    State(pool): State<PgPool>,
    Extension(account): Extension<auth::Account>,
    Json(request): Json<SaveRequest>,
) -> ApiResult {
    if request.base_revision < 0 || !workspace::validate(&request.workspace) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let updated = sqlx::query_as(
        "UPDATE account_workspaces SET revision = revision + 1, document = $3
         WHERE account_id = $1 AND revision = $2 RETURNING revision, document AS workspace",
    )
    .bind(account.id)
    .bind(request.base_revision)
    .bind(request.workspace)
    .fetch_optional(&pool)
    .await
    .map_err(unavailable)?;

    updated.map(Json).ok_or(StatusCode::CONFLICT)
}

#[derive(Deserialize)]
struct LegacyClaim {
    key: String,
}

async fn claim_legacy(
    State(auth): State<auth::Auth>,
    Extension(account): Extension<auth::Account>,
    Json(claim): Json<LegacyClaim>,
) -> ApiResult {
    let expected = auth.legacy_key.ok_or(StatusCode::NOT_FOUND)?;
    if !bool::from(auth::digest(claim.key).ct_eq(&expected)) {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut transaction = auth.pool.begin().await.map_err(unavailable)?;
    let document: Option<Value> = sqlx::query_scalar(
        "UPDATE workspace SET claimed_by = $1 WHERE singleton AND claimed_by IS NULL RETURNING document",
    )
    .bind(account.id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(unavailable)?;
    let document = document.ok_or(StatusCode::CONFLICT)?;
    let updated = sqlx::query_as(
        "UPDATE account_workspaces SET document = $2, revision = revision + 1
         WHERE account_id = $1 AND revision = 0 RETURNING revision, document AS workspace",
    )
    .bind(account.id)
    .bind(document)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(unavailable)?
    .ok_or(StatusCode::CONFLICT)?;
    transaction.commit().await.map_err(unavailable)?;
    Ok(Json(updated))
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

fn app_router(auth: auth::Auth, web: &str) -> Router {
    let pool = auth.pool.clone();
    let private = Router::new()
        .route("/api/workspace", get(read_workspace).put(save_workspace))
        .layer(DefaultBodyLimit::max(WORKSPACE_LIMIT))
        .route_layer(from_fn_with_state(auth.clone(), auth::authenticate))
        .with_state(pool.clone());
    let migration = Router::new()
        .route("/api/workspace/claim", post(claim_legacy))
        .layer(DefaultBodyLimit::max(4096))
        .route_layer(from_fn_with_state(auth.clone(), auth::authenticate))
        .with_state(auth.clone());
    Router::new()
        .route("/ready", get(ready))
        .with_state(pool)
        .merge(private)
        .merge(migration)
        .merge(auth::routes(auth))
        .nest(
            "/api",
            Router::new().fallback(|| async { StatusCode::NOT_FOUND }),
        )
        .route_service("/", ServeFile::new(format!("{web}/index.html")))
        .fallback_service(ServeDir::new(web))
        .route("/health", get(|| async { StatusCode::OK }))
        .layer(from_fn(response_headers))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let legacy_key = env::var("YOUDO_ACCESS_KEY")
        .ok()
        .filter(|value| !value.is_empty());
    if legacy_key
        .as_ref()
        .is_some_and(|key| key.len() != 64 || !key.bytes().all(|value| value.is_ascii_hexdigit()))
    {
        return Err("YOUDO_ACCESS_KEY must be a 64-character hexadecimal key".into());
    }
    let origin =
        env::var("YOUDO_BASE_URL").unwrap_or_else(|_| "https://youdo.onebighead.com".into());
    let parsed = reqwest::Url::parse(&origin)?;
    if parsed.scheme() != "https" || parsed.origin().ascii_serialization() != origin {
        return Err("YOUDO_BASE_URL must be an HTTPS origin without a trailing slash".into());
    }
    let mut providers = Vec::new();
    for name in ["microsoft", "google", "apple"] {
        if let Some(provider) = oidc::Provider::from_env(name, &origin)? {
            providers.push(provider);
        }
    }
    let addr: SocketAddr = env::var("YOUDO_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8080".into())
        .parse()?;
    let web = env::var("YOUDO_WEB_ROOT").unwrap_or_else(|_| "dist".into());
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&env::var("DATABASE_URL")?)
        .await?;
    sqlx::migrate!().run(&pool).await?;

    let app = app_router(
        auth::Auth {
            pool,
            origin,
            legacy_key: legacy_key.map(auth::digest),
            providers: Arc::new(providers),
        },
        &web,
    );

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
            auth::Auth {
                pool,
                origin: "https://youdo.example".into(),
                legacy_key: None,
                providers: Arc::new(Vec::new()),
            },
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
