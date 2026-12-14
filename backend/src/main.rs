mod auth;
mod oidc;
mod sharing;
mod sync;
mod workspace;

use std::{env, net::SocketAddr, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, MatchedPath, Request, State},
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

fn unavailable(error: sqlx::Error) -> StatusCode {
    eprintln!("Workspace database operation failed: {}", error);
    StatusCode::SERVICE_UNAVAILABLE
}

async fn read_workspace(
    State(pool): State<PgPool>,
    Extension(account): Extension<auth::Account>,
) -> ApiResult {
    let mut tx = pool.begin().await.map_err(unavailable)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
    let rows = sync::legacy_mode(&mut tx, false).await?;
    let snapshot = if rows {
        let revision =
            sqlx::query_scalar("SELECT revision FROM account_workspaces WHERE account_id=$1")
                .bind(account.id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(unavailable)?
                .ok_or(StatusCode::NOT_FOUND)?;
        Snapshot {
            revision,
            workspace: sync::assemble(&mut tx, account.id).await?,
        }
    } else {
        sqlx::query_as(
            "SELECT revision,document AS workspace FROM account_workspaces WHERE account_id=$1",
        )
        .bind(account.id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?
        .ok_or(StatusCode::NOT_FOUND)?
    };
    tx.commit().await.map_err(unavailable)?;
    Ok(Json(snapshot))
}

async fn save_workspace(
    State(pool): State<PgPool>,
    Extension(account): Extension<auth::Account>,
    Json(request): Json<SaveRequest>,
) -> ApiResult {
    if request.base_revision < 0 || !workspace::validate(&request.workspace) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let mut tx = pool.begin().await.map_err(unavailable)?;
    if sync::legacy_mode(&mut tx, true).await? {
        let revision = sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM account_workspaces WHERE account_id=$1 FOR UPDATE",
        )
        .bind(account.id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        if revision != Some(request.base_revision) {
            return Err(StatusCode::CONFLICT);
        }
        let revision = sync::replace(&mut tx, account.id, &request.workspace, false).await?;
        tx.commit().await.map_err(unavailable)?;
        return Ok(Json(Snapshot {
            revision,
            workspace: request.workspace,
        }));
    }
    let updated = sqlx::query_as(
        "UPDATE account_workspaces SET revision = revision + 1, document = $3
         WHERE account_id = $1 AND revision = $2 RETURNING revision, document AS workspace",
    )
    .bind(account.id)
    .bind(request.base_revision)
    .bind(request.workspace)
    .fetch_optional(&mut *tx)
    .await
    .map_err(unavailable)?;

    tx.commit().await.map_err(unavailable)?;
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
    let rows = sync::legacy_mode(&mut transaction, true).await?;
    let eligible: Option<bool> = sqlx::query_scalar(r#"SELECT revision=0 AND document='{"tasks":[],"lists":[],"groups":[]}'::jsonb FROM account_workspaces WHERE account_id=$1 FOR UPDATE"#)
        .bind(account.id).fetch_optional(&mut *transaction).await.map_err(unavailable)?;
    if eligible != Some(true)
        || (rows
            && sync::assemble(&mut transaction, account.id).await?
                != serde_json::json!({"tasks":[],"lists":[],"groups":[]}))
    {
        return Err(StatusCode::CONFLICT);
    }
    let document: Option<Value> = sqlx::query_scalar(
        "UPDATE workspace SET claimed_by = $1 WHERE singleton AND claimed_by IS NULL RETURNING document",
    )
    .bind(account.id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(unavailable)?;
    let document = document.ok_or(StatusCode::CONFLICT)?;
    if !workspace::validate(&document) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    if rows {
        let revision = sync::replace(&mut transaction, account.id, &document, false).await?;
        transaction.commit().await.map_err(unavailable)?;
        return Ok(Json(Snapshot {
            revision,
            workspace: document,
        }));
    }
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
    let template = req.extensions().get::<MatchedPath>().cloned();
    let method = req.method().clone();
    let start = std::time::Instant::now();
    let mut response = next.run(req).await;
    if let Some(template) = template {
        sync::metrics::observe(
            template.as_str(),
            method.as_str(),
            response.status().as_u16(),
            start.elapsed(),
        );
    }
    let status = response.status();
    let headers = response.headers_mut();
    if status == StatusCode::SERVICE_UNAVAILABLE {
        headers
            .entry(header::RETRY_AFTER)
            .or_insert(HeaderValue::from_static("5"));
    }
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
    match sqlx::query_scalar::<_, i32>("SELECT 1 FROM sync_deployment WHERE singleton")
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
        .route_layer(from_fn_with_state(auth.clone(), auth::native::authenticate))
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
        .merge(sharing::routes(auth.clone()))
        .merge(sync::routes(auth.clone()))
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
    let origin = env::var("YOUDO_BASE_URL").unwrap_or_else(|_| "https://getyoudo.com".into());
    let addr: SocketAddr = env::var("YOUDO_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8080".into())
        .parse()?;
    let parsed = reqwest::Url::parse(&origin)?;
    let base_path = env::var("YOUDO_BASE_PATH").unwrap_or_default();
    let development_login =
        cfg!(debug_assertions) && env::var("YOUDO_DEV_LOGIN").as_deref() == Ok("1");
    if development_login && (!addr.ip().is_loopback() || parsed.host_str() != Some("127.0.0.1")) {
        return Err("YOUDO_DEV_LOGIN requires a loopback bind and a 127.0.0.1 origin".into());
    }
    if (parsed.scheme() != "https" && !(development_login && parsed.scheme() == "http"))
        || parsed.origin().ascii_serialization() != origin
    {
        return Err("YOUDO_BASE_URL must be an HTTPS origin without a trailing slash (HTTP is allowed for local development sign-in)".into());
    }
    if !base_path.is_empty()
        && (parsed.scheme() != "https"
            || !base_path.strip_prefix('/').is_some_and(|name| {
                name.len() <= 32
                    && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                    && name.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
            }))
    {
        return Err("YOUDO_BASE_PATH requires HTTPS and one lowercase developer path without a trailing slash".into());
    }
    let public_base = format!("{origin}{base_path}");
    let mut providers = Vec::new();
    for name in ["microsoft", "google", "apple"] {
        if let Some(provider) = oidc::Provider::from_env(name, &public_base)? {
            providers.push(provider);
        }
    }
    let web = env::var("YOUDO_WEB_ROOT").unwrap_or_else(|_| "dist".into());
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&env::var("DATABASE_URL")?)
        .await?;
    sqlx::migrate!().run(&pool).await?;
    let mut args = env::args().skip(1);
    if let Some(group) = args.next() {
        let command = args
            .next()
            .filter(|_| group == "sync" && args.next().is_none())
            .ok_or("expected youdo-server sync <operation>")?;
        return sync::operate(&pool, &command).await;
    }

    tokio::spawn(sync::cleanup_loop(pool.clone()));
    let mut app = app_router(
        auth::Auth {
            pool,
            origin,
            base_path,
            legacy_key: legacy_key.map(auth::digest),
            development_login,
            providers: Arc::new(providers),
        },
        &web,
    );
    if let Ok(app_id) = env::var("YOUDO_IOS_APP_ID")
        && !app_id.is_empty()
    {
        app =
            app.route(
                "/.well-known/apple-app-site-association",
                get(move || async move {
                    Json(serde_json::json!({"webcredentials": {"apps": [app_id]}}))
                }),
            );
    }

    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("YouDo listening on {}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    sync::flush_metrics();
    Ok(())
}

#[cfg(test)]
mod tests;
