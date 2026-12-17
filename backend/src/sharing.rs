use crate::telemetry::{self, MailKind};
mod mail;
use crate::telemetry::TracedJson as Json;
use crate::{
    WORKSPACE_LIMIT,
    auth::{self, Account, Auth},
    sync, unavailable, workspace,
};
use axum::{
    Extension, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    middleware::from_fn_with_state,
    routing::{get, post},
};
use mail::{InvitationEmail, Mailer};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::{HashMap, HashSet},
    env,
};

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
        .route("/api/shares", get(catalog).post(invite))
        .route("/api/shares/accept", post(accept))
        .route("/api/shares/{id}", get(read).put(save).delete(revoke))
        .layer(DefaultBodyLimit::max(WORKSPACE_LIMIT))
        .route_layer(from_fn_with_state(auth, auth::authenticate))
        .with_state(state)
}

async fn catalog(
    State(s): State<Sharing>,
    Extension(account): Extension<Account>,
) -> Result<Json<Value>> {
    telemetry::internal("share.catalog", async {
    let mut tx = telemetry::begin(&s.pool).await.map_err(unavailable)?;
    telemetry::client("db.transaction.isolation", sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx))
        .await
        .map_err(unavailable)?;
    if sync::legacy_mode(&mut tx, false).await? {
        let rows = sync::normalized_catalog(&mut tx, account.id)
            .await
            .map_err(unavailable)?;
        telemetry::client("db.commit", tx.commit()).await.map_err(unavailable)?;
        return Ok(Json(json!(rows)));
    }
    let rows: Vec<Value> = telemetry::fetch("db.share.catalog", sqlx::query_scalar("SELECT jsonb_build_object('id',s.id::text,'listId',s.list_id,'name',l->>'name','sort',l->>'sort','owned',s.owner_id=$1,'email',CASE WHEN s.owner_id=$1 THEN s.email END,'pending',s.recipient_id IS NULL) FROM list_shares s JOIN account_workspaces w ON w.account_id=s.owner_id CROSS JOIN LATERAL jsonb_array_elements(w.document->'lists') l WHERE l->>'id'=s.list_id AND (s.owner_id=$1 OR s.recipient_id=$1) AND (s.recipient_id IS NOT NULL OR s.expires_at>now()) ORDER BY s.id")
        .bind(account.id).fetch_all(&mut *tx)).await.map_err(unavailable)?;
    telemetry::client("db.commit", tx.commit()).await.map_err(unavailable)?;
    Ok(Json(json!(rows)))
    }).await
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
    let rows = sync::legacy_mode(&mut tx, true).await?;
    let sql = if rows {
        "SELECT l.value->>'name' FROM account_workspaces w JOIN workspace_lists l ON l.owner_id=w.account_id
         WHERE w.account_id=$1 AND l.id=$2 FOR UPDATE OF w"
    } else {
        "SELECT l->>'name' FROM account_workspaces w, jsonb_array_elements(w.document->'lists') l
         WHERE account_id=$1 AND l->>'id'=$2 FOR UPDATE OF w"
    };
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
    sync::legacy_mode(&mut tx, true).await?;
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
        sync::legacy_mode(&mut tx, true).await?;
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

#[derive(sqlx::FromRow)]
struct Shared {
    owner_id: i64,
    list_id: String,
    revision: i64,
    document: Value,
}

// Return only tasks in this list. References to a successor in another list stay private.
fn projection(shared: &Shared) -> Vec<Value> {
    telemetry::local("share.project", || {
        let mut tasks: Vec<_> = shared.document["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["listId"] == shared.list_id)
            .cloned()
            .collect();
        let ids: std::collections::HashSet<_> = tasks.iter().map(|t| t["id"].clone()).collect();
        for task in &mut tasks {
            if !ids.contains(&task["successorId"]) {
                task["successorId"] = Value::Null;
            }
        }
        tasks
    })
}

macro_rules! select_shared { ($lock:literal) => { concat!("SELECT s.owner_id,s.list_id,w.revision,w.document FROM account_workspaces w JOIN list_shares s ON s.owner_id=w.account_id WHERE s.id=$1 AND s.recipient_id=$2", $lock) }; }

async fn read(
    State(s): State<Sharing>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
) -> Result<Json<Value>> {
    telemetry::internal("share.read", async {
    let mut tx = telemetry::begin(&s.pool).await.map_err(unavailable)?;
    telemetry::client("db.transaction.isolation", sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx))
        .await
        .map_err(unavailable)?;
    if sync::legacy_mode(&mut tx, false).await? {
        let (owner, list, revision): (i64, String, i64) = telemetry::client("db.share.list", sqlx::query_as(
            "SELECT s.owner_id,s.list_id,w.revision FROM list_shares s JOIN account_workspaces w ON w.account_id=s.owner_id
             WHERE s.id=$1 AND s.recipient_id=$2")
            .bind(id).bind(account.id).fetch_optional(&mut *tx)).await.map_err(unavailable)?.ok_or(StatusCode::NOT_FOUND)?;
        let tasks: Vec<Value> = telemetry::fetch("db.share.tasks", sqlx::query_scalar(
            "SELECT CASE WHEN successor.id IS NULL THEN jsonb_set(t.value,'{successorId}','null') ELSE t.value END
             FROM workspace_tasks t LEFT JOIN workspace_tasks successor ON (successor.owner_id,successor.list_id,successor.id)=(t.owner_id,t.list_id,t.successor_id)
             WHERE t.owner_id=$1 AND t.list_id=$2 ORDER BY t.position")
            .bind(owner).bind(list).fetch_all(&mut *tx)).await.map_err(unavailable)?;
        telemetry::client("db.commit", tx.commit()).await.map_err(unavailable)?;
        return Ok(Json(json!({"revision":revision,"tasks":tasks})));
    }
    let shared = telemetry::client("db.share.document", sqlx::query_as::<_, Shared>(select_shared!(""))
        .bind(id)
        .bind(account.id)
        .fetch_optional(&mut *tx))
        .await
        .map_err(unavailable)?
        .ok_or(StatusCode::NOT_FOUND)?;
    telemetry::client("db.commit", tx.commit()).await.map_err(unavailable)?;
    Ok(Json(
        json!({"revision":shared.revision,"tasks":projection(&shared)}),
    ))
    }).await
}

#[derive(Deserialize)]
struct TaskUpdate {
    revision: i64,
    tasks: Vec<Value>,
}

async fn save(
    State(s): State<Sharing>,
    Extension(account): Extension<Account>,
    Path(id): Path<i64>,
    Json(input): Json<TaskUpdate>,
) -> Result<Json<Value>> {
    telemetry::internal("share.save", async {
        let mut tx = telemetry::begin(&s.pool).await.map_err(unavailable)?;
        let rows = sync::legacy_mode(&mut tx, true).await?;
        let owner: Option<i64> = telemetry::client(
            "db.share.owner",
            sqlx::query_scalar("SELECT owner_id FROM list_shares WHERE id=$1 AND recipient_id=$2")
                .bind(id)
                .bind(account.id)
                .fetch_optional(&mut *tx),
        )
        .await
        .map_err(unavailable)?;
        telemetry::client(
            "db.workspace.lock",
            sqlx::query("SELECT account_id FROM account_workspaces WHERE account_id=$1 FOR UPDATE")
                .bind(owner.ok_or(StatusCode::NOT_FOUND)?)
                .execute(&mut *tx),
        )
        .await
        .map_err(unavailable)?;
        let mut shared = telemetry::client(
            "db.share.lock",
            sqlx::query_as::<_, Shared>(select_shared!(" FOR UPDATE OF w,s"))
                .bind(id)
                .bind(account.id)
                .fetch_optional(&mut *tx),
        )
        .await
        .map_err(unavailable)?
        .ok_or(StatusCode::NOT_FOUND)?;
        if input.revision != shared.revision {
            return Err(StatusCode::CONFLICT);
        }
        if rows {
            shared.document = sync::assemble(&mut tx, shared.owner_id).await?;
        }
        telemetry::local("share.reconcile", || {
            let members: std::collections::HashSet<_> =
                input.tasks.iter().map(|t| t["id"].clone()).collect();
            let original = shared.document["tasks"].as_array_mut().unwrap();
            let visible_ids: HashSet<_> = original
                .iter()
                .filter(|t| t["listId"] == shared.list_id)
                .map(|t| t["id"].as_str().unwrap())
                .collect();
            let hidden_links: HashMap<_, _> = original
                .iter()
                .filter(|t| {
                    t["listId"] == shared.list_id
                        && t["successorId"]
                            .as_str()
                            .is_some_and(|id| !visible_ids.contains(id))
                })
                .map(|t| (t["id"].as_str().unwrap(), t))
                .collect();
            let mut edits = input.tasks;
            for task in &mut edits {
                if task["listId"] != shared.list_id
                    || (!task["successorId"].is_null() && !members.contains(&task["successorId"]))
                {
                    return Err(StatusCode::UNPROCESSABLE_ENTITY);
                }
                if let Some(previous) = task["id"].as_str().and_then(|id| hidden_links.get(id)) {
                    if task["completedAt"] != previous["completedAt"] {
                        return Err(StatusCode::CONFLICT);
                    }
                    task["successorId"] = previous["successorId"].clone();
                }
            }
            // Replace shared slots in place so unrelated tasks keep their relative positions.
            let mut replacements = edits.into_iter();
            original.retain_mut(|t| {
                if t["listId"] != shared.list_id {
                    return true;
                }
                if let Some(next) = replacements.next() {
                    *t = next;
                    true
                } else {
                    false
                }
            });
            original.extend(replacements);
            Ok(())
        })?;
        if !telemetry::local("workspace.validate", || {
            workspace::validate(&shared.document)
        }) {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        if telemetry::local("workspace.measure", || shared.document.to_string().len()) + 64
            > WORKSPACE_LIMIT
        {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        let revision = if rows {
            sync::replace(&mut tx, shared.owner_id, &shared.document, true).await?
        } else {
            telemetry::client("db.share.save", sqlx::query(
                "UPDATE account_workspaces SET document=$1,revision=revision+1 WHERE account_id=$2",
            )
            .bind(&shared.document)
            .bind(shared.owner_id)
            .execute(&mut *tx))
            .await
            .map_err(unavailable)?;
            shared.revision + 1
        };
        telemetry::client("db.commit", tx.commit())
            .await
            .map_err(unavailable)?;
        Ok(Json(
            json!({"revision":revision,"tasks":projection(&shared)}),
        ))
    })
    .await
}

#[cfg(test)]
mod tests;
