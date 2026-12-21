use crate::telemetry;
mod access;
mod activity;
mod cleanup;
mod commands;
mod conversion;
mod live;
pub(crate) mod metrics;
mod protocol;
mod read;
mod recurrence;
mod repository;
mod uploads;
mod write;

use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, Request, State, rejection::BytesRejection},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use crate::{
    WORKSPACE_LIMIT,
    auth::{self, Account, Auth},
};
use protocol::{ApiError, Kind, Result};

pub(crate) use conversion::operate;

pub(crate) async fn legacy_mode(
    db: &mut PgConnection,
    locking: bool,
) -> std::result::Result<bool, StatusCode> {
    match access::mode(db, locking)
        .await
        .map_err(crate::unavailable)?
        .as_str()
    {
        "documents" => Ok(false),
        "rows" => Ok(true),
        _ => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

pub(crate) async fn assemble(
    db: &mut PgConnection,
    owner: i64,
) -> std::result::Result<Value, StatusCode> {
    telemetry::internal("sync.assemble", async {
        repository::assemble(db, owner)
            .await
            .map_err(|error| error.status)
    })
    .await
}

pub(crate) async fn replace(
    db: &mut PgConnection,
    owner: i64,
    document: &Value,
    collaborator: bool,
) -> std::result::Result<i64, StatusCode> {
    telemetry::internal("sync.replace", async {
        conversion::replace(db, owner, document, collaborator)
            .await
            .map_err(|error| error.status)
    })
    .await
}

pub(crate) fn routes(auth: Auth) -> Router {
    let mut routes = Router::new()
        .route("/api/v2/capabilities", get(capabilities))
        .route("/api/v2/snapshot", get(snapshot))
        .route("/api/v2/changes", get(changes))
        .route("/api/v2/pages/{token}", get(page))
        .route("/api/v2/shares", get(catalog))
        .route("/api/v2/commands", post(command))
        .route("/api/v2/uploads", post(start_upload))
        .route("/api/v2/uploads/{upload}/parts/{index}", put(upload_part))
        .route("/api/v2/uploads/{upload}/commit", post(commit_upload))
        .route("/api/v2/claim", post(claim).layer(Extension(auth.clone())))
        .route("/api/v2/shares/{share}/commands", post(command))
        .route("/api/v2/shares/{share}/snapshot", get(snapshot))
        .route("/api/v2/shares/{share}/changes", get(changes))
        .route("/api/v2/shares/{share}/pages/{token}", get(page));
    for kind in Kind::ALL {
        let methods = get(item).put(item).patch(item);
        let methods = if kind == Kind::Task {
            methods.delete(item)
        } else {
            methods
        };
        routes = routes.route(
            &format!("/api/v2/{}/{{id}}", kind.collection()),
            methods.layer(Extension(kind)),
        );
    }
    routes
        .route(
            "/api/v2/shares/{share}/tasks/{id}",
            get(item)
                .put(item)
                .patch(item)
                .delete(item)
                .layer(Extension(Kind::Task)),
        )
        .layer(DefaultBodyLimit::max(WORKSPACE_LIMIT))
        .route_layer(from_fn_with_state(auth.clone(), authenticate))
        .merge(live::routes(auth.clone()))
        .with_state(auth.pool)
}

async fn authenticate(State(auth): State<Auth>, req: Request, next: Next) -> Result<Response> {
    auth::native::authenticate(State(auth), req, next)
        .await
        .map_err(|status| {
            let code = match status {
                StatusCode::UNAUTHORIZED => "session_expired",
                StatusCode::FORBIDDEN | StatusCode::CONFLICT => "forbidden",
                _ => "temporarily_unavailable",
            };
            ApiError::new(status, code)
        })
}

fn share(path: &[String]) -> Result<Option<i64>> {
    path.first()
        .map(|id| {
            protocol::counter(id)
                .filter(|id| *id > 0)
                .ok_or_else(ApiError::unavailable)
        })
        .transpose()
}

async fn capabilities(State(pool): State<PgPool>) -> Result<Json<Value>> {
    let mut connection = telemetry::acquire(&pool).await?;
    let mode = access::mode(&mut connection, false).await?;
    Ok(Json(
        json!({"itemSync":mode == "rows" && std::env::var("YOUDO_SYNC_V2_NATIVE").as_deref() == Ok("1")}),
    ))
}

async fn snapshot(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    path: Option<Path<Vec<String>>>,
) -> Result<Response> {
    read::pull(
        &pool,
        account.id,
        share(&path.map(|Path(path)| path).unwrap_or_default())?,
        None,
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Changes {
    cursor: String,
}

async fn changes(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    path: Option<Path<Vec<String>>>,
    query: std::result::Result<Query<Changes>, axum::extract::rejection::QueryRejection>,
) -> Result<Response> {
    let Query(query) =
        query.map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_cursor"))?;
    read::pull(
        &pool,
        account.id,
        share(&path.map(|Path(path)| path).unwrap_or_default())?,
        Some(&query.cursor),
    )
    .await
}

async fn page(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    Path(mut path): Path<Vec<String>>,
) -> Result<Response> {
    let token = path.pop().ok_or_else(ApiError::invalid)?;
    read::page(&pool, account.id, share(&path)?, &token).await
}

async fn item(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    Extension(kind): Extension<Kind>,
    Path(mut path): Path<Vec<String>>,
    method: Method,
    headers: HeaderMap,
    body: RequestBody,
) -> Result<Response> {
    let id = path.pop().ok_or_else(ApiError::invalid)?;
    let share = share(&path)?;
    if matches!(method, Method::GET | Method::HEAD) {
        return write::point(&pool, account.id, share, kind, &id).await;
    }
    if matches!(method, Method::PUT | Method::PATCH) && !json_content(&headers) {
        return Err(ApiError::invalid());
    }
    let body = bounded_body(body)?;
    write::WriteRequest {
        actor: account.id,
        share,
        method,
        headers: &headers,
        body: &body,
    }
    .item(&pool, kind, &id)
    .await
}

fn json_content(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
}

// Preserve the route's validation order even when extraction fails.
struct RequestBody(std::result::Result<Bytes, BytesRejection>);

impl<S: Send + Sync> axum::extract::FromRequest<S> for RequestBody {
    type Rejection = std::convert::Infallible;

    async fn from_request(req: Request, state: &S) -> std::result::Result<Self, Self::Rejection> {
        Ok(Self(
            telemetry::internal("http.read_body", Bytes::from_request(req, state)).await,
        ))
    }
}

fn bounded_body(body: RequestBody) -> Result<Bytes> {
    body.0.map_err(|error| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::new(error.status(), "request_too_large")
        } else {
            ApiError::invalid()
        }
    })
}

async fn command(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    path: Option<Path<Vec<String>>>,
    method: Method,
    headers: HeaderMap,
    body: RequestBody,
) -> Result<Response> {
    let share = share(&path.map(|Path(path)| path).unwrap_or_default())?;
    let body = bounded_body(body)?;
    write::WriteRequest {
        actor: account.id,
        share,
        method,
        headers: &headers,
        body: &body,
    }
    .command(&pool)
    .await
}

pub(crate) fn flush_metrics() {
    metrics::flush();
}

pub(crate) async fn cleanup_loop(pool: PgPool) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(300));
    loop {
        interval.tick().await;
        metrics::flush();
        if cleanup::run(&pool).await.is_err() {
            eprintln!("Item sync cleanup failed");
        }
    }
}

async fn start_upload(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    headers: HeaderMap,
    body: RequestBody,
) -> Result<Response> {
    telemetry::internal("upload.start", async {
        let body = bounded_body(body)?;
        let value = protocol::parse(&body)?;
        write::WriteRequest {
            actor: account.id,
            share: None,
            method: Method::POST,
            headers: &headers,
            body: &body,
        }
        .run(&pool, "uploads", move |db, access, _| {
            Box::pin(uploads::start(db, access, account.id, value))
        })
        .await
    })
    .await
}

async fn upload_part(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    headers: HeaderMap,
    Path((upload, index)): Path<(uuid::Uuid, String)>,
    body: RequestBody,
) -> Result<Response> {
    telemetry::internal("upload.part", async {
        if headers
            .get(header::CONTENT_TYPE)
            .is_none_or(|value| value != "application/octet-stream")
        {
            return Err(ApiError::invalid());
        }
        let index = protocol::counter(&index)
            .filter(|index| *index < 256)
            .ok_or_else(ApiError::invalid)? as usize;
        let body = bounded_body(body)?;
        if body.len() > 1024 * 1024 {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
            ));
        }
        let data = body.to_vec();
        write::WriteRequest {
            actor: account.id,
            share: None,
            method: Method::PUT,
            headers: &headers,
            body: &body,
        }
        .run(
            &pool,
            &format!("uploads/{upload}/parts/{index}"),
            move |db, access, _| {
                Box::pin(uploads::part(db, access, account.id, upload, index, data))
            },
        )
        .await
    })
    .await
}

async fn commit_upload(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    headers: HeaderMap,
    Path(upload): Path<uuid::Uuid>,
    body: RequestBody,
) -> Result<Response> {
    telemetry::internal("upload.commit", async {
        let body = bounded_body(body)?;
        if protocol::parse(&body)? != json!({}) {
            return Err(ApiError::invalid());
        }
        write::WriteRequest {
            actor: account.id,
            share: None,
            method: Method::POST,
            headers: &headers,
            body: &body,
        }
        .run(
            &pool,
            &format!("uploads/{upload}/commit"),
            move |db, access, mutation| {
                Box::pin(uploads::commit(db, access, account.id, upload, mutation))
            },
        )
        .await
    })
    .await
}

async fn claim(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    Extension(auth): Extension<Auth>,
    headers: HeaderMap,
    body: RequestBody,
) -> Result<Response> {
    use subtle::ConstantTimeEq;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Claim {
        key: String,
    }
    let body = bounded_body(body)?;
    let expected = auth.legacy_key.ok_or_else(ApiError::unavailable)?;
    let claim: Claim =
        serde_json::from_value(protocol::parse(&body)?).map_err(|_| ApiError::invalid())?;
    if !bool::from(auth::digest(claim.key).ct_eq(&expected)) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden"));
    }
    write::WriteRequest {
        actor: account.id,
        share: None,
        method: Method::POST,
        headers: &headers,
        body: &[],
    }
    .run(&pool, "claim", move |db, access, mutation| {
        Box::pin(async move {
            if access.through != 0
                || repository::assemble(db, access.owner).await?
                    != json!({"groups":[],"lists":[],"tasks":[]})
            {
                return Err(ApiError::structural());
            }
            let source: Option<Value> = telemetry::client("db.claim.lock", sqlx::query_scalar(
                "SELECT document FROM workspace WHERE singleton AND claimed_by IS NULL FOR UPDATE",
            )
            .fetch_optional(&mut *db))
            .await?;
            let source = source.ok_or_else(ApiError::structural)?;
            let revision = telemetry::internal(
                "sync.replace",
                conversion::replace(db, access.owner, &source, false),
            )
            .await?;
            telemetry::client(
                "db.claim.assign",
                sqlx::query("UPDATE workspace SET claimed_by=$1 WHERE singleton")
                    .bind(access.owner)
                    .execute(db),
            )
            .await?;
            Ok(write::acknowledgment(
                mutation,
                revision,
                Vec::new(),
                None,
                StatusCode::OK,
            ))
        })
    })
    .await
}

async fn catalog(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    headers: HeaderMap,
) -> Result<Response> {
    telemetry::internal("share.catalog", async {
        let mut tx = access::transaction(&pool, false).await?;
        let rows = normalized_catalog(&mut tx, account.id).await?;
        telemetry::client("db.commit", tx.commit()).await?;
        let tag = telemetry::local("share.etag", || {
            format!(
                "\"{}\"",
                base64::Engine::encode(
                    &base64::engine::general_purpose::URL_SAFE_NO_PAD,
                    auth::digest(serde_json::to_vec(&rows).expect("serializable catalog"))
                )
            )
        });
        let mut response = if headers
            .get(header::IF_NONE_MATCH)
            .is_some_and(|value| value.as_bytes() == tag.as_bytes())
        {
            StatusCode::NOT_MODIFIED.into_response()
        } else {
            telemetry::local("share.serialize", || Json(rows).into_response())
        };
        response
            .headers_mut()
            .insert(header::ETAG, tag.parse().expect("generated ETag"));
        Ok(response)
    })
    .await
}

pub(crate) async fn normalized_catalog(
    db: &mut PgConnection,
    actor: i64,
) -> std::result::Result<Vec<Value>, sqlx::Error> {
    telemetry::fetch("db.share.catalog", sqlx::query_scalar("SELECT jsonb_build_object('id',s.id::text,'listId',s.list_id,
        'name',l.value->>'name','sort',l.value->>'sort','owned',s.owner_id=$1,
        'email',CASE WHEN s.owner_id=$1 THEN s.email END,'pending',s.recipient_id IS NULL)
        FROM list_shares s JOIN workspace_lists l ON (l.owner_id,l.id)=(s.owner_id,s.list_id)
        WHERE (s.owner_id=$1 OR s.recipient_id=$1) AND (s.recipient_id IS NOT NULL OR s.expires_at>now())
        ORDER BY s.id").bind(actor).fetch_all(db)).await
}

#[cfg(test)]
mod tests;
