use crate::telemetry;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::protocol::{ApiError, Result};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Scope {
    Personal,
    Share {
        #[serde(rename = "shareId")]
        share_id: String,
    },
}

#[derive(Debug, sqlx::FromRow)]
pub(super) struct Access {
    pub(super) owner: i64,
    pub(super) generation: Uuid,
    pub(super) through: i64,
    pub(super) floor: i64,
    pub(super) list_id: Option<String>,
    pub(super) incarnation: Option<Uuid>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Intent {
    Read,
    Write,
}

pub(super) async fn maintenance(
    db: &mut PgConnection,
    intent: Intent,
) -> std::result::Result<bool, sqlx::Error> {
    telemetry::client(
        "db.sync.maintenance",
        sqlx::query_scalar(if intent == Intent::Write {
            "SELECT maintenance FROM sync_deployment WHERE singleton FOR SHARE"
        } else {
            "SELECT maintenance FROM sync_deployment WHERE singleton"
        })
        .fetch_one(db),
    )
    .await
}

pub(super) async fn transaction(
    pool: &PgPool,
    intent: Intent,
) -> Result<Transaction<'_, Postgres>> {
    let mut tx = telemetry::begin(pool).await?;
    if intent == Intent::Read {
        telemetry::client(
            "db.transaction.isolation",
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx),
        )
        .await?;
    }
    telemetry::client(
        "db.transaction.statement_timeout",
        sqlx::query("SET LOCAL statement_timeout='5s'").execute(&mut *tx),
    )
    .await?;
    telemetry::client(
        "db.transaction.lock_timeout",
        sqlx::query("SET LOCAL lock_timeout='3s'").execute(&mut *tx),
    )
    .await?;

    if maintenance(&mut tx, intent).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
        ));
    }

    Ok(tx)
}

pub(super) async fn resolve(
    db: &mut PgConnection,
    actor: i64,
    share: Option<i64>,
    intent: Intent,
) -> Result<Access> {
    telemetry::internal("sync.resolve", async {
    let owner = if let Some(share) = share {
        telemetry::client("db.share.owner", sqlx::query_scalar("SELECT owner_id FROM list_shares WHERE id=$1 AND recipient_id=$2")
            .bind(share)
            .bind(actor)
            .fetch_optional(&mut *db))
            .await?
            .ok_or_else(ApiError::unavailable)?
    } else {
        actor
    };

    let writing = intent == Intent::Write;
    if writing {
        telemetry::client("db.account.lock", sqlx::query("SELECT id FROM accounts WHERE id IN ($1,$2) ORDER BY id FOR KEY SHARE")
            .bind(actor)
            .bind(owner)
            .execute(&mut *db))
            .await?;
    }
    let head = telemetry::client(if writing { "db.workspace.lock" } else { "db.workspace.read" }, sqlx::query_as::<_, (Uuid, i64, i64)>(if writing {
        "SELECT generation,revision,floor_revision FROM account_workspaces WHERE account_id=$1 FOR UPDATE"
    } else {
        "SELECT generation,revision,floor_revision FROM account_workspaces WHERE account_id=$1"
    }).bind(owner).fetch_optional(&mut *db)).await?.ok_or_else(ApiError::unavailable)?;
    if let Some(share) = share {
        let sql = "SELECT l.id,l.incarnation,l.content_version,l.floor_revision FROM list_shares s \
            JOIN workspace_lists l ON (l.owner_id,l.id)=(s.owner_id,s.list_id) \
            WHERE s.id=$1 AND s.owner_id=$2 AND s.recipient_id=$3";
        let sql = if writing {
            format!("{sql} FOR UPDATE OF s")
        } else {
            sql.to_owned()
        };
        let (list_id, incarnation, through, floor) =
            telemetry::client("db.share.access", sqlx::query_as::<_, (String, Uuid, i64, i64)>(sqlx::AssertSqlSafe(sql))
                .bind(share)
                .bind(owner)
                .bind(actor)
                .fetch_optional(db))
                .await?
                .ok_or_else(ApiError::unavailable)?;
        Ok(Access {
            owner,
            generation: head.0,
            through,
            floor,
            list_id: Some(list_id),
            incarnation: Some(incarnation),
        })
    } else {
        Ok(Access {
            owner,
            generation: head.0,
            through: head.1,
            floor: head.2,
            list_id: None,
            incarnation: None,
        })
    }
    }).await
}

pub(super) fn scope(share: Option<i64>) -> Scope {
    match share {
        Some(id) => Scope::Share {
            share_id: id.to_string(),
        },
        None => Scope::Personal,
    }
}
