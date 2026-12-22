use crate::telemetry::{self, MailKind};
mod mail;
use crate::telemetry::TracedJson as Json;
use crate::{
    WORKSPACE_LIMIT,
    auth::{self, Account, Auth},
    sync, unavailable,
};
use axum::{
    Extension, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    middleware::from_fn_with_state,
    routing::{delete, post},
};
use mail::{InvitationEmail, Mailer};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::env;

type Result<T> = std::result::Result<T, StatusCode>;

#[derive(Clone)]
struct Sharing {
    pool: PgPool,
    public_base: String,
    mailer: Option<Mailer>,
}

pub fn routes(auth: Auth) -> Router {
    let state = Sharing {
        pool: auth.pool.clone(),
        public_base: auth.public_base(),
        mailer: Mailer::configured(
            &env::var("YOUDO_EMAIL_PROVIDER").unwrap_or_else(|_| "resend".into()),
            env::var("YOUDO_SHARE_FROM").ok(),
            env::var("YOUDO_SMTP2GO_API_KEY").ok(),
            env::var("YOUDO_RESEND_API_KEY").ok(),
        ),
    };
    Router::new()
        .route("/api/shares", post(invite))
        .route("/api/shares/accept", post(accept))
        .route("/api/shares/{id}", delete(revoke))
        .layer(DefaultBodyLimit::max(WORKSPACE_LIMIT))
        .route_layer(from_fn_with_state(auth, auth::authenticate))
        .with_state(state)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Invitation {
    list_id: String,
    email: String,
}

async fn invite(
    State(s): State<Sharing>,
    Extension(account): Extension<Account>,
    Json(input): Json<Invitation>,
) -> Result<StatusCode> {
    telemetry::internal("share.invite", async {
    let email = input.email.trim().to_ascii_lowercase();
    if email.len() > 254
        || !email.is_ascii()
        || email
            .bytes()
            .any(|b| b <= 32 || b >= 127 || b"<>,;:".contains(&b))
        || !email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && domain.contains('.') && !domain.contains('@')
        })
    {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let mailer = s.mailer.as_ref().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let token = auth::new_session()?;
    let mut tx = telemetry::begin(&s.pool).await.map_err(unavailable)?;
    sync::ensure_writable(&mut tx).await?;
    let sql =
        "SELECT l.value->>'name' FROM account_workspaces w JOIN workspace_lists l ON l.owner_id=w.account_id
         WHERE w.account_id=$1 AND l.id=$2 FOR UPDATE OF w";
    let name: String = telemetry::client("db.share.list_name", sqlx::query_scalar(sql)
        .bind(account.id)
        .bind(&input.list_id)
        .fetch_optional(&mut *tx))
        .await
        .map_err(unavailable)?
        .ok_or(StatusCode::NOT_FOUND)?;

    // The statement snapshot contains an existing invite only when this send renews it.
    let renewed: bool = telemetry::client("db.share.invite", sqlx::query_scalar(
        "WITH issued AS (
            INSERT INTO list_shares(owner_id,list_id,email,token_hash,expires_at)
            VALUES($1,$2,$3,$4,now()+interval '7 days')
            ON CONFLICT(owner_id,list_id,email) DO UPDATE
            SET token_hash=excluded.token_hash,expires_at=excluded.expires_at
            WHERE list_shares.recipient_id IS NULL AND list_shares.expires_at<=now()
            RETURNING id
        )
        SELECT EXISTS (SELECT 1 FROM list_shares WHERE list_shares.id=issued.id) FROM issued",
    )
        .bind(account.id).bind(input.list_id).bind(&email).bind(auth::digest(&token).as_slice())
        .fetch_optional(&mut *tx)).await.map_err(unavailable)?.ok_or(StatusCode::CONFLICT)?;
    telemetry::client("db.share.rate_limit", sqlx::query("INSERT INTO invitation_limits(owner_id,hour,sent) VALUES ($1,date_trunc('hour',now()),1)
        ON CONFLICT(owner_id) DO UPDATE SET hour=excluded.hour,sent=CASE WHEN invitation_limits.hour=excluded.hour THEN invitation_limits.sent+1 ELSE 1 END
        WHERE invitation_limits.hour<>excluded.hour OR invitation_limits.sent<20 RETURNING sent")
        .bind(account.id).fetch_optional(&mut *tx)).await.map_err(unavailable)?.ok_or(StatusCode::TOO_MANY_REQUESTS)?;
    let message = InvitationEmail::new(&name, &format!("{}/#invite={token}", s.public_base));
    let kind = if renewed { MailKind::Resend } else { MailKind::Initial };
    mailer
        .send(&email, &message, kind)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    telemetry::client("db.commit", tx.commit()).await.map_err(unavailable)?;
    telemetry::committed(1);
    Ok(StatusCode::CREATED)
    }).await
}

#[derive(Deserialize)]
struct Redemption {
    token: String,
}

async fn accept(
    State(s): State<Sharing>,
    Extension(account): Extension<Account>,
    Json(input): Json<Redemption>,
) -> Result<Json<Value>> {
    telemetry::internal("share.accept", async {
    let mut tx = telemetry::begin(&s.pool).await.map_err(unavailable)?;
    sync::ensure_writable(&mut tx).await?;
    let hash = auth::digest(input.token);
    let owner: Option<i64> = telemetry::client("db.share.invitation", sqlx::query_scalar(
        "SELECT owner_id FROM list_shares WHERE token_hash=$1 AND recipient_id IS NULL",
    )
    .bind(hash.as_slice())
    .fetch_optional(&mut *tx))
    .await
    .map_err(unavailable)?;
    let owner = owner.ok_or(StatusCode::NOT_FOUND)?;
    telemetry::client("db.workspace.lock", sqlx::query("SELECT account_id FROM account_workspaces WHERE account_id=$1 FOR UPDATE")
        .bind(owner)
        .execute(&mut *tx))
        .await
        .map_err(unavailable)?;
    let id: i64 = telemetry::client("db.share.accept", sqlx::query_scalar("UPDATE list_shares SET recipient_id=$1,token_hash=NULL WHERE token_hash=$2 AND recipient_id IS NULL AND expires_at>now() AND owner_id<>$1 RETURNING id")
        .bind(account.id).bind(hash.as_slice()).fetch_optional(&mut *tx)).await.map_err(unavailable)?.ok_or(StatusCode::NOT_FOUND)?;
    telemetry::client("db.commit", tx.commit()).await.map_err(unavailable)?;
    telemetry::committed(1);
    Ok(Json(json!({"id":id.to_string()})))
    }).await
}

async fn revoke(
    State(s): State<Sharing>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    telemetry::internal("share.revoke", async {
        let mut tx = telemetry::begin(&s.pool).await.map_err(unavailable)?;
        sync::ensure_writable(&mut tx).await?;
        telemetry::client(
            "db.workspace.lock",
            sqlx::query("SELECT account_id FROM account_workspaces WHERE account_id=$1 FOR UPDATE")
                .bind(account.id)
                .execute(&mut *tx),
        )
        .await
        .map_err(unavailable)?;
        telemetry::client(
            "db.share.revoke",
            sqlx::query("DELETE FROM list_shares WHERE id=$1 AND owner_id=$2 RETURNING id")
                .bind(id)
                .bind(account.id)
                .fetch_optional(&mut *tx),
        )
        .await
        .map_err(unavailable)?
        .ok_or(StatusCode::NOT_FOUND)?;
        telemetry::client("db.commit", tx.commit())
            .await
            .map_err(unavailable)?;
        telemetry::committed(1);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[cfg(test)]
mod tests;
