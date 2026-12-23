mod auth;
mod oidc;
mod sharing;
mod sync;
mod telemetry;
mod workspace;

use std::{env, net::SocketAddr, sync::Arc};

use crate::telemetry::TracedJson as Json;
use axum::{
    Extension, Router,
    extract::{MatchedPath, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{Next, from_fn, from_fn_with_state},
    response::Response,
    routing::get,
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tower_http::{
    catch_panic::CatchPanicLayer,
    services::{ServeDir, ServeFile},
};

const WORKSPACE_LIMIT: usize = 1_500_000;

fn unavailable(_: sqlx::Error) -> StatusCode {
    eprintln!("Database operation failed");
    StatusCode::SERVICE_UNAVAILABLE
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
    match telemetry::internal("ready", async {
        let mut connection = telemetry::acquire(&pool).await?;
        telemetry::client(
            "db.ready",
            sqlx::query_scalar::<_, i32>("SELECT 1 FROM sync_deployment WHERE singleton")
                .fetch_one(&mut *connection),
        )
        .await
    })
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

#[derive(Default)]
struct SiteOptions {
    telemetry: telemetry::Telemetry,
    flags: auth::SiteFlags,
    apple_app: Option<String>,
}

fn wrap(router: Router, telemetry: telemetry::Telemetry) -> Router {
    router
        .layer(CatchPanicLayer::custom(
            |_: Box<dyn std::any::Any + Send>| {
                axum::response::IntoResponse::into_response(StatusCode::INTERNAL_SERVER_ERROR)
            },
        ))
        .layer(from_fn(response_headers))
        .layer(from_fn_with_state(telemetry, telemetry::measure))
}

fn app_router(auth: auth::Auth, web: &str, options: SiteOptions) -> Router {
    let pool = auth.pool.clone();
    let mut app = Router::new()
        .route("/ready", get(ready))
        .with_state(pool)
        .merge(sharing::routes(auth.clone()))
        .merge(sync::routes(auth.clone()))
        .merge(telemetry::browser::routes(
            options.telemetry.clone(),
            auth.origin.clone(),
            options.flags.browser,
        ))
        .merge(auth::routes(auth).layer(Extension(options.flags)))
        .nest(
            "/api",
            Router::new().fallback(|| async { StatusCode::NOT_FOUND }),
        )
        .route_service("/", ServeFile::new(format!("{web}/index.html")))
        .fallback_service(ServeDir::new(web))
        .route("/health", get(|| async { StatusCode::OK }))
        .nest(
            "/auth",
            Router::new().fallback(|| async { StatusCode::NOT_FOUND }),
        )
        .nest(
            "/admin/telemetry",
            Router::new().fallback(|| async { StatusCode::NOT_FOUND }),
        )
        .nest(
            "/internal",
            Router::new().fallback(|| async { StatusCode::NOT_FOUND }),
        );
    if let Some(app_id) = options.apple_app {
        app =
            app.route(
                "/.well-known/apple-app-site-association",
                get(move || async move {
                    Json(serde_json::json!({"webcredentials": {"apps": [app_id]}}))
                }),
            );
    }
    wrap(app, options.telemetry)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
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
    sqlx::query(include_str!("preflight.sql"))
        .execute(&pool)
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
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let auth = auth::Auth {
        pool: pool.clone(),
        origin,
        base_path,
        development_login,
        providers: Arc::new(providers),
    };
    let (telemetry, providers) = telemetry::Telemetry::start(pool).await;
    let app = app_router(
        auth.clone(),
        &web,
        SiteOptions {
            flags: auth::SiteFlags {
                browser: if telemetry.enabled()
                    && env::var("YOUDO_BROWSER_TELEMETRY").as_deref() == Ok("1")
                {
                    telemetry::browser::Reporting::Enabled
                } else {
                    telemetry::browser::Reporting::Disabled
                },
            },
            apple_app: env::var("YOUDO_IOS_APP_ID")
                .ok()
                .filter(|value| !value.is_empty()),
            telemetry: telemetry.clone(),
        },
    );

    eprintln!("YouDo listening on {}", listener.local_addr()?);
    let (stop, stopped) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown().await;
        let _ = stop.send(true);
    });
    let served = serve_listener(listener, app, stopped).await;
    if let Some(providers) = providers {
        providers.shutdown().await;
    }
    served?;
    sync::flush_metrics();
    Ok(())
}

async fn serve_listener(
    listener: tokio::net::TcpListener,
    router: Router,
    mut stopped: tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<()> {
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = stopped.wait_for(|value| *value).await;
        })
        .await
}

#[cfg(test)]
mod tests;
