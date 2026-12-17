use std::{
    collections::{HashMap, HashSet},
    error::Error,
};

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::{
    access,
    protocol::{ApiError, Kind, Result},
    repository::{self, Record},
};
use crate::{auth, workspace};

fn collection(value: &Value, kind: Kind) -> &[Value] {
    value[kind.collection()]
        .as_array()
        .expect("validated document")
}

fn id(value: &Value) -> &str {
    value["id"].as_str().expect("validated ID")
}

fn digest(value: &Value) -> [u8; 32] {
    auth::digest(serde_json::to_vec(value).expect("serializable document"))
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

pub(super) async fn replace(
    db: &mut PgConnection,
    owner: i64,
    desired: &Value,
    collaborator: bool,
) -> Result<i64> {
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
                if collaborator
                    && before.is_none()
                    && repository::retired(db, owner, kind, key).await?.is_some()
                {
                    return Err(ApiError::structural());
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

async fn convert_owner(
    pool: &PgPool,
    owner: i64,
    verify_only: bool,
    dry_run: bool,
) -> std::result::Result<(), Box<dyn Error>> {
    let mut tx = pool.begin().await?;
    if access::mode(&mut tx, true).await? != "maintenance" {
        return Err("conversion requires maintenance mode".into());
    }
    let (revision, source): (i64, Value) = sqlx::query_as(
        "SELECT revision,document FROM account_workspaces WHERE account_id=$1 FOR UPDATE",
    )
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    validate(&source).map_err(|_| "source workspace failed validation")?;
    let valid_lists: HashSet<_> = collection(&source, Kind::List).iter().map(id).collect();
    let grants: Vec<String> =
        sqlx::query_scalar("SELECT list_id FROM list_shares WHERE owner_id=$1 ORDER BY id")
            .bind(owner)
            .fetch_all(&mut *tx)
            .await?;
    if grants.iter().any(|id| !valid_lists.contains(id.as_str())) {
        return Err("source has a stale list grant".into());
    }
    let hash = digest(&source);
    let previous: Option<(i64, Vec<u8>)> = sqlx::query_as(
        "SELECT source_revision,source_digest FROM sync_conversion WHERE owner_id=$1",
    )
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(previous) = previous {
        if previous != (revision, hash.to_vec()) {
            return Err("verified source changed".into());
        }
    } else if verify_only {
        return Err("owner has not been converted".into());
    } else {
        for kind in Kind::ALL {
            let (columns, version_column) = if kind == Kind::List {
                (",content_version,floor_revision", ",$2,$2")
            } else {
                ("", "")
            };
            let sql = format!(
                "INSERT INTO {}(owner_id,id,version,position,value{columns})
                SELECT $1,value->>'id',$2,ordinality*1024,value{version_column}
                FROM jsonb_array_elements($3) WITH ORDINALITY",
                kind.table()
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(owner)
                .bind(revision)
                .bind(&source[kind.collection()])
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO workspace_changes(owner_id,kind,id,revision,deleted)
                SELECT $1,$2,value->>'id',$3,false FROM jsonb_array_elements($4)",
            )
            .bind(owner)
            .bind(kind.name())
            .bind(revision)
            .bind(&source[kind.collection()])
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("INSERT INTO list_changes(owner_id,list_id,task_id,revision,removed)
            SELECT owner_id,list_id,id,$2,false FROM workspace_tasks WHERE owner_id=$1 AND list_id IS NOT NULL")
            .bind(owner).bind(revision).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO order_scopes(owner_id,kind,scope_id,section,version)
            SELECT $1,kind,scope,section,$2 FROM (
                SELECT 'group' AS kind,'' AS scope,'all' AS section FROM workspace_groups WHERE owner_id=$1
                UNION SELECT 'list',COALESCE(group_id,''),'all' FROM workspace_lists WHERE owner_id=$1
                UNION SELECT 'task',COALESCE(list_id,'inbox'),CASE WHEN completed THEN 'done' ELSE 'open' END
                    FROM workspace_tasks WHERE owner_id=$1
            ) scopes").bind(owner).bind(revision).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE account_workspaces SET storage_version=2,floor_revision=$2 WHERE account_id=$1",
        )
        .bind(owner)
        .bind(revision)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO sync_conversion(owner_id,source_revision,source_digest,counts) VALUES($1,$2,$3,$4)")
            .bind(owner).bind(revision).bind(hash.as_slice()).bind(json!({
                "groups":collection(&source, Kind::Group).len(), "lists":collection(&source, Kind::List).len(),
                "tasks":collection(&source, Kind::Task).len(),
            })).execute(&mut *tx).await?;
    }
    if repository::assemble(&mut tx, owner)
        .await
        .map_err(|_| "could not assemble workspace")?
        != source
    {
        return Err("conversion round trip differs from source".into());
    }
    sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
        .execute(&mut *tx)
        .await?;
    if dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    Ok(())
}

pub(crate) async fn operate(
    pool: &PgPool,
    command: &str,
) -> std::result::Result<(), Box<dyn Error>> {
    let mut tx = pool.begin().await?;
    let mode: String =
        sqlx::query_scalar("SELECT mode FROM sync_deployment WHERE singleton FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?;
    match command {
        "maintenance" => {
            sqlx::query("UPDATE sync_deployment SET mode='maintenance'")
                .execute(&mut *tx)
                .await?;
        }
        "convert" | "dry-run" | "verify" => {
            if mode != "maintenance" {
                return Err("conversion requires maintenance mode".into());
            }
            tx.commit().await?;
            let mut count = 0;
            let mut last = 0;
            loop {
                let owners: Vec<i64> = sqlx::query_scalar("SELECT account_id FROM account_workspaces WHERE account_id>$1 ORDER BY account_id LIMIT 100")
                    .bind(last).fetch_all(pool).await?;
                if owners.is_empty() {
                    break;
                }
                for owner in owners {
                    convert_owner(pool, owner, command == "verify", command == "dry-run").await?;
                    last = owner;
                    count += 1;
                }
            }
            eprintln!("Validated {count} workspaces");
            return Ok(());
        }
        "reset-generations" if mode == "maintenance" => {
            sqlx::query("UPDATE account_workspaces SET generation=gen_random_uuid() WHERE storage_version=2")
                .execute(&mut *tx).await?;
            sqlx::query("DELETE FROM sync_reads")
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM sync_uploads")
                .execute(&mut *tx)
                .await?;
        }
        "rows" if mode == "maintenance" => {
            let missing: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM accounts a LEFT JOIN account_workspaces w ON w.account_id=a.id
                WHERE w.account_id IS NULL OR w.storage_version<>2)").fetch_one(&mut *tx).await?;
            if missing {
                return Err("unconverted workspaces remain".into());
            }
            let has_fk: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_constraint WHERE conrelid='list_shares'::regclass AND conname='list_shares_workspace_list')")
                .fetch_one(&mut *tx).await?;
            if !has_fk {
                sqlx::query("ALTER TABLE list_shares ADD CONSTRAINT list_shares_workspace_list FOREIGN KEY(owner_id,list_id)
                    REFERENCES workspace_lists(owner_id,id) ON DELETE CASCADE").execute(&mut *tx).await?;
                sqlx::query(
                    "ALTER TABLE account_workspaces DISABLE TRIGGER forget_deleted_list_shares",
                )
                .execute(&mut *tx)
                .await?;
            }
            sqlx::query("UPDATE sync_deployment SET mode='rows'")
                .execute(&mut *tx)
                .await?;
        }
        "documents" if mode == "maintenance" => {
            let changed: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM account_workspaces w LEFT JOIN sync_conversion c ON c.owner_id=w.account_id
                WHERE w.storage_version=2 AND (c.owner_id IS NULL OR c.source_revision<>w.revision))")
                .fetch_one(&mut *tx).await?;
            if changed {
                return Err("row-mode writes prevent document rollback".into());
            }
            sqlx::query(
                "ALTER TABLE list_shares DROP CONSTRAINT IF EXISTS list_shares_workspace_list",
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query("ALTER TABLE account_workspaces ENABLE TRIGGER forget_deleted_list_shares")
                .execute(&mut *tx)
                .await?;
            for table in [
                "workspace_tasks",
                "workspace_lists",
                "workspace_groups",
                "workspace_changes",
                "order_scopes",
                "sync_conversion",
                "sync_reads",
                "mutation_receipts",
                "retired_items",
                "sync_uploads",
            ] {
                sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
                    .execute(&mut *tx)
                    .await?;
            }
            sqlx::query("UPDATE account_workspaces SET storage_version=1,floor_revision=0,generation=gen_random_uuid()").execute(&mut *tx).await?;
            sqlx::query("UPDATE sync_deployment SET mode='documents'")
                .execute(&mut *tx)
                .await?;
        }
        _ => {
            return Err(
                "expected sync maintenance, dry-run, convert, verify, rows, documents or reset-generations".into(),
            );
        }
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests;
