use std::{
    collections::{HashMap, HashSet},
    error::Error,
};

use axum::http::StatusCode;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use super::{
    protocol::{ApiError, Kind, Result},
    repository::{self, Record},
};
use crate::workspace;

fn collection(value: &Value, kind: Kind) -> &[Value] {
    value[kind.collection()]
        .as_array()
        .expect("validated document")
}

fn id(value: &Value) -> &str {
    value["id"].as_str().expect("validated ID")
}

fn validate(value: &Value) -> Result<()> {
    if !workspace::validate(value) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_record",
        ));
    }
    for kind in Kind::ALL {
        for record in collection(value, kind) {
            if serde_json::to_vec(record)
                .expect("serializable record")
                .len()
                > super::protocol::RECORD_LIMIT
            {
                return Err(ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "record_too_large",
                ));
            }
        }
    }
    Ok(())
}

pub(super) async fn replace(db: &mut PgConnection, owner: i64, desired: &Value) -> Result<i64> {
    crate::telemetry::local("workspace.validate", || validate(desired))?;
    let revision = repository::bump_head(db, owner).await?;
    let mut removals = Vec::new();
    for kind in Kind::ALL {
        let sql = format!(
            "SELECT id,version,position,value FROM {} WHERE owner_id=$1 ORDER BY position",
            kind.table()
        );
        let old: Vec<Record> = crate::telemetry::fetch(
            "db.workspace.existing",
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(owner)
                .fetch_all(&mut *db),
        )
        .await?;
        let new = collection(desired, kind);
        let (keep, old_positions, positions) = crate::telemetry::local("workspace.diff", || {
            let keep: HashSet<_> = new.iter().map(id).collect();
            let old_positions: HashMap<_, _> = old
                .iter()
                .map(|record| (record.id.as_str(), record))
                .collect();
            let mut previous = None;
            let mut positions = Vec::with_capacity(new.len());
            for value in new {
                let position = old_positions
                    .get(id(value))
                    .map(|record| record.position)
                    .or_else(|| previous.unwrap_or(0_i64).checked_add(1024));
                let Some(position) = position
                    .filter(|position| previous.is_none_or(|previous| *position > previous))
                else {
                    positions.clear();
                    break;
                };
                positions.push(position);
                previous = Some(position);
            }
            if positions.len() != new.len() {
                positions = (1..=new.len()).map(|i| i as i64 * 1024).collect();
            }
            (keep, old_positions, positions)
        });
        crate::telemetry::bulk("workspace.apply", new.len(), async {
            for (value, position) in new.iter().zip(positions) {
                let key = id(value);
                let before = old_positions.get(key).copied();
                if before
                    .is_some_and(|record| record.value == *value && record.position == position)
                {
                    continue;
                }
                repository::persist(
                    db,
                    owner,
                    kind,
                    key,
                    revision,
                    before,
                    Some((value, position)),
                )
                .await?;
            }
            Ok::<_, ApiError>(())
        })
        .await?;
        for record in old {
            if !keep.contains(record.id.as_str()) {
                removals.push((kind, record));
            }
        }
    }
    crate::telemetry::bulk("workspace.remove", removals.len(), async {
        for (kind, record) in removals.into_iter().rev() {
            repository::persist(db, owner, kind, &record.id, revision, Some(&record), None).await?;
        }
        Ok::<_, ApiError>(())
    })
    .await?;
    Ok(revision)
}

pub(crate) async fn operate(
    pool: &PgPool,
    command: &str,
) -> std::result::Result<(), Box<dyn Error>> {
    let mut tx = pool.begin().await?;
    match command {
        "maintenance" | "resume" => {
            sqlx::query("UPDATE sync_deployment SET maintenance=$1 WHERE singleton")
                .bind(command == "maintenance")
                .execute(&mut *tx)
                .await?;
        }
        "reset-generations" => {
            let maintenance: bool = sqlx::query_scalar(
                "SELECT maintenance FROM sync_deployment WHERE singleton FOR UPDATE",
            )
            .fetch_one(&mut *tx)
            .await?;
            if !maintenance {
                return Err("run sync maintenance first".into());
            }

            sqlx::query("UPDATE account_workspaces SET generation=gen_random_uuid()")
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM sync_reads")
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM sync_uploads")
                .execute(&mut *tx)
                .await?;
        }
        _ => {
            return Err("expected sync maintenance, resume or reset-generations".into());
        }
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests;
