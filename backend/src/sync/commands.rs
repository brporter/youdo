use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgConnection};
use uuid::Uuid;

use super::{
    access::Access,
    protocol::{self, ApiError, Kind, Result},
    recurrence,
    repository::{self, Record},
    write::{self, Anchor, Effect},
};
use crate::workspace;

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum Command {
    CompleteRecurring {
        task_id: String,
        expected_version: String,
        completed_at: i64,
        time_zone: String,
        successor_id: String,
    },
    ReopenRecurring {
        task_id: String,
        expected_version: String,
        successor_id: String,
        expected_successor_version: String,
    },
    MoveBefore {
        kind: Kind,
        id: String,
        before_id: Option<String>,
        expected_version: String,
        order_version: String,
        list_id: Option<String>,
        group_id: Option<String>,
        section: String,
    },
    RemoveList {
        list_id: String,
        expected_version: String,
        expected_content_version: String,
        disposition: Disposition,
        destination_id: Option<String>,
    },
    RemoveGroup {
        group_id: String,
        expected_version: String,
        member_order_version: String,
    },
    RestoreTask {
        deleted_version: String,
        value: Value,
        #[serde(default)]
        after_id: Anchor,
    },
}

impl Command {
    pub(super) fn observe(&self) {
        crate::telemetry::refine_command(self.operation());
        crate::telemetry::action(match self {
            Self::CompleteRecurring { .. } => "task_complete_recurring",
            Self::ReopenRecurring { .. } => "task_reopen_recurring",
            Self::RestoreTask { .. } => "task_restore",
            Self::RemoveList {
                disposition: Disposition::Move,
                ..
            } => "list_remove_move",
            Self::RemoveList { .. } => "list_remove_delete",
            Self::RemoveGroup { .. } => "group_remove",
            Self::MoveBefore { kind, .. } => match kind {
                Kind::Task => "task_reorder",
                Kind::List => "list_reorder",
                Kind::Group => "group_reorder",
            },
        });
    }

    pub(super) fn operation(&self) -> crate::telemetry::Operation {
        use crate::telemetry::Operation::*;
        match self {
            Self::CompleteRecurring { .. } => TaskCompleteRecurring,
            Self::ReopenRecurring { .. } => TaskReopenRecurring,
            Self::RestoreTask { .. } => TaskRestore,
            Self::RemoveList { .. } => ListRemove,
            Self::RemoveGroup { .. } => GroupRemove,
            Self::MoveBefore { kind, .. } => match kind {
                Kind::Task => TaskMove,
                Kind::List => ListMove,
                Kind::Group => GroupMove,
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Disposition {
    Delete,
    Move,
}

fn version(value: &str) -> Result<i64> {
    protocol::counter(value).ok_or_else(ApiError::invalid)
}

fn owner_only(access: &Access) -> Result<()> {
    if access.list_id.is_some() {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden"));
    }
    Ok(())
}

async fn checked(
    db: &mut PgConnection,
    access: &Access,
    kind: Kind,
    id: &str,
    expected: &str,
) -> Result<Record> {
    if !workspace::valid_id(id) {
        return Err(ApiError::invalid());
    }
    write::checked_record(db, access, kind, id, version(expected)?).await
}

async fn order_version(
    db: &mut PgConnection,
    access: &Access,
    kind: Kind,
    section: &str,
    scope_id: &str,
    expected: &str,
) -> Result<()> {
    let current: Option<i64> = crate::telemetry::client("db.order.version", sqlx::query_scalar("SELECT version FROM order_scopes WHERE owner_id=$1 AND kind=$2 AND scope_id=$3 AND section=$4")
        .bind(access.owner).bind(kind.name()).bind(scope_id).bind(section).fetch_optional(db)).await?;
    if current.unwrap_or(0) != version(expected)? {
        return Err(ApiError::structural());
    }
    Ok(())
}

async fn apply_records(
    db: &mut PgConnection,
    access: &Access,
    mutation: Uuid,
    changes: Vec<(Kind, Option<Record>, Option<(Value, i64)>)>,
) -> Result<Effect> {
    if changes.is_empty() {
        return Ok(write::acknowledgment(
            mutation,
            access.through,
            Vec::new(),
            None,
            StatusCode::OK,
        ));
    }
    let rev = repository::bump_head(db, access.owner).await?;
    let mut affected = Vec::with_capacity(changes.len());
    for (kind, before, after) in changes {
        let id = before
            .as_ref()
            .map(|record| record.id.as_str())
            .or_else(|| after.as_ref().and_then(|(value, _)| value["id"].as_str()))
            .expect("identified change");
        repository::persist(
            db,
            access.owner,
            kind,
            id,
            rev,
            before.as_ref(),
            after.as_ref().map(|(value, pos)| (value, *pos)),
        )
        .await?;
        affected.push(write::affected(kind, id, rev, after.is_none()));
    }
    Ok(write::acknowledgment(
        mutation,
        rev,
        affected,
        None,
        StatusCode::OK,
    ))
}

pub(super) async fn apply(
    db: &mut PgConnection,
    access: &Access,
    mutation: Uuid,
    command: Command,
) -> Result<Effect> {
    let changes = match command {
        Command::CompleteRecurring {
            task_id,
            expected_version,
            completed_at,
            time_zone,
            successor_id,
        } => {
            if !workspace::valid_id(&successor_id) {
                return Err(ApiError::invalid());
            }
            let before = checked(db, access, Kind::Task, &task_id, &expected_version).await?;
            let successor = crate::telemetry::local("sync.recurrence", || {
                recurrence::successor(&before.value, &successor_id, completed_at, &time_zone)
            })?;
            let mut value = before.value.clone();
            value["completedAt"] = json!(completed_at);
            let next = if let Some(successor) = successor {
                write::available(db, access, Kind::Task, &successor_id).await?;
                write::validate(db, access, Kind::Task, &successor_id, &successor).await?;
                let position =
                    write::insertion(db, access, Kind::Task, &Anchor::After(task_id.clone()))
                        .await?;
                value["successorId"] = json!(successor_id);
                Some((Kind::Task, None, Some((successor, position))))
            } else {
                None
            };
            write::validate(db, access, Kind::Task, &task_id, &value).await?;
            let position = before.position;
            let mut changes = vec![(Kind::Task, Some(before), Some((value, position)))];
            changes.extend(next);
            changes
        }
        Command::ReopenRecurring {
            task_id,
            expected_version,
            successor_id,
            expected_successor_version,
        } => {
            let before = checked(db, access, Kind::Task, &task_id, &expected_version).await?;
            if before.value["completedAt"].is_null() || before.value["successorId"] != successor_id
            {
                return Err(ApiError::structural());
            }
            let next = checked(
                db,
                access,
                Kind::Task,
                &successor_id,
                &expected_successor_version,
            )
            .await
            .map_err(|error| {
                if error.status == StatusCode::NOT_FOUND {
                    ApiError::structural()
                } else {
                    error
                }
            })?;
            if !next.value["completedAt"].is_null() {
                return Err(ApiError::structural());
            }
            let mut value = before.value.clone();
            value["completedAt"] = Value::Null;
            value["successorId"] = Value::Null;
            let position = before.position;
            vec![
                (Kind::Task, Some(before), Some((value, position))),
                (Kind::Task, Some(next), None),
            ]
        }
        Command::RestoreTask {
            deleted_version,
            value,
            after_id,
        } => {
            owner_only(access)?;
            let id = value["id"].as_str().ok_or_else(ApiError::invalid)?;
            if !workspace::valid_id(id) {
                return Err(ApiError::invalid());
            }
            if repository::record(db, access.owner, Kind::Task, id)
                .await?
                .is_some()
                || repository::retired(db, access.owner, Kind::Task, id).await?
                    != Some(version(&deleted_version)?)
            {
                return Err(ApiError::structural());
            }
            write::validate(db, access, Kind::Task, id, &value).await?;
            if let Some(link) = value["successorId"].as_str()
                && repository::record(db, access.owner, Kind::Task, link)
                    .await?
                    .is_none()
            {
                return Err(ApiError::structural());
            }
            let position = write::insertion(db, access, Kind::Task, &after_id).await?;
            vec![(Kind::Task, None, Some((value, position)))]
        }
        Command::RemoveList {
            list_id,
            expected_version,
            expected_content_version,
            disposition,
            destination_id,
        } => {
            owner_only(access)?;
            let list = checked(db, access, Kind::List, &list_id, &expected_version).await?;
            let content: i64 = crate::telemetry::client(
                "db.list.version",
                sqlx::query_scalar(
                    "SELECT content_version FROM workspace_lists WHERE owner_id=$1 AND id=$2",
                )
                .bind(access.owner)
                .bind(&list_id)
                .fetch_one(&mut *db),
            )
            .await?;
            if content != version(&expected_content_version)? {
                return Err(ApiError::structural());
            }
            let destination = match (disposition, destination_id) {
                (Disposition::Delete, None) => None,
                (Disposition::Move, Some(id)) if id != list_id && workspace::valid_id(&id) => {
                    if id != "inbox"
                        && repository::record(db, access.owner, Kind::List, &id)
                            .await?
                            .is_none()
                    {
                        return Err(ApiError::structural());
                    }
                    Some(id)
                }
                _ => return Err(ApiError::invalid()),
            };
            let tasks: Vec<Record> = crate::telemetry::fetch("db.list.tasks", sqlx::query_as("SELECT id,version,position,value FROM workspace_tasks WHERE owner_id=$1 AND list_id=$2 ORDER BY position")
                .bind(access.owner).bind(&list_id).fetch_all(&mut *db)).await?;
            let mut changes = crate::telemetry::local("sync.reassign", || {
                tasks
                    .into_iter()
                    .map(|task| {
                        let next = destination.as_ref().map(|id| {
                            let mut value = task.value.clone();
                            value["listId"] = json!(id);
                            (value, task.position)
                        });
                        (Kind::Task, Some(task), next)
                    })
                    .collect::<Vec<_>>()
            });
            changes.push((Kind::List, Some(list), None));
            changes
        }
        Command::RemoveGroup {
            group_id,
            expected_version,
            member_order_version,
        } => {
            owner_only(access)?;
            let group = checked(db, access, Kind::Group, &group_id, &expected_version).await?;
            order_version(
                db,
                access,
                Kind::List,
                "all",
                &group_id,
                &member_order_version,
            )
            .await?;
            let lists: Vec<Record> = crate::telemetry::fetch("db.group.lists", sqlx::query_as("SELECT id,version,position,value FROM workspace_lists WHERE owner_id=$1 AND group_id=$2 ORDER BY position")
                .bind(access.owner).bind(&group_id).fetch_all(&mut *db)).await?;
            let mut changes = crate::telemetry::local("sync.reassign", || {
                lists
                    .into_iter()
                    .map(|list| {
                        let mut value = list.value.clone();
                        value["groupId"] = json!("");
                        let pos = list.position;
                        (Kind::List, Some(list), Some((value, pos)))
                    })
                    .collect::<Vec<_>>()
            });
            changes.push((Kind::Group, Some(group), None));
            changes
        }
        Command::MoveBefore {
            kind,
            id,
            before_id,
            expected_version,
            order_version: order,
            list_id,
            group_id,
            section,
        } => {
            if kind != Kind::Task {
                owner_only(access)?;
            }
            let item = checked(db, access, kind, &id, &expected_version).await?;
            let (scope_id, actual_section) = repository::membership(kind, &item.value);
            let context = match kind {
                Kind::Task if group_id.is_none() => list_id.as_deref(),
                Kind::List if list_id.is_none() => group_id.as_deref(),
                Kind::Group if list_id.is_none() && group_id.is_none() => Some(""),
                _ => None,
            };
            if context != Some(scope_id) || section != actual_section {
                return Err(ApiError::structural());
            }
            if kind == Kind::Task {
                let list = repository::record(db, access.owner, Kind::List, scope_id)
                    .await?
                    .ok_or_else(ApiError::structural)?;
                if list.value["sort"] != "manual" {
                    return Err(ApiError::structural());
                }
            }
            order_version(db, access, kind, &section, scope_id, &order).await?;
            let (filter, parent) = match kind {
                Kind::Task => (" AND list_id=$2 AND completed=$3", Some(scope_id)),
                Kind::List => (
                    " AND group_id IS NOT DISTINCT FROM nullif($2,'')",
                    Some(scope_id),
                ),
                Kind::Group => ("", None),
            };
            let sql = format!(
                "SELECT id,version,position,value FROM {} WHERE owner_id=$1{filter} ORDER BY position",
                kind.table()
            );
            let mut query = sqlx::query_as::<_, Record>(AssertSqlSafe(sql)).bind(access.owner);
            if let Some(parent) = parent {
                query = query.bind(parent);
            }
            if kind == Kind::Task {
                query = query.bind(section == "done");
            }
            let mut records =
                crate::telemetry::fetch("db.order.records", query.fetch_all(&mut *db)).await?;
            let from = records
                .iter()
                .position(|record| record.id == id)
                .ok_or_else(ApiError::structural)?;
            if before_id.as_ref() == Some(&id) {
                return Ok(write::acknowledgment(
                    mutation,
                    access.through,
                    Vec::new(),
                    None,
                    StatusCode::OK,
                ));
            }
            crate::telemetry::local("sync.reorder", || {
                let positions: Vec<i64> = records.iter().map(|record| record.position).collect();
                let moving = records.remove(from);
                let to = if let Some(before_id) = before_id {
                    records
                        .iter()
                        .position(|record| record.id == before_id)
                        .ok_or_else(ApiError::structural)?
                } else {
                    records.len()
                };
                records.insert(to, moving);
                Ok::<_, ApiError>(
                    records
                        .into_iter()
                        .zip(positions)
                        .filter_map(|(record, position)| {
                            (record.position != position).then(|| {
                                let next = Some((record.value.clone(), position));
                                (kind, Some(record), next)
                            })
                        })
                        .collect(),
                )
            })?
        }
    };
    crate::telemetry::bulk(
        "sync.persist",
        changes.len(),
        apply_records(db, access, mutation, changes),
    )
    .await
}
