use super::protocol::Presence;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::protocol::{Kind, Result};

#[derive(Clone, Debug, sqlx::FromRow)]
pub(super) struct Record {
    pub(super) id: String,
    pub(super) version: i64,
    pub(super) position: i64,
    pub(super) value: Value,
}

impl Record {
    pub(super) fn envelope(&self, kind: Kind) -> Value {
        json!({"kind":kind,"id":self.id,"version":self.version.to_string(),
            "position":self.position.to_string(),"deleted":false,"value":self.value})
    }
}

pub(super) fn tombstone(kind: Kind, id: &str, version: i64) -> Value {
    json!({"kind":kind,"id":id,"version":version.to_string(),"deleted":true})
}

pub(super) async fn record(
    db: &mut PgConnection,
    owner: i64,
    kind: Kind,
    id: &str,
) -> Result<Option<Record>> {
    let sql = format!(
        "SELECT id, version, position, value FROM {} WHERE owner_id=$1 AND id=$2",
        kind.table()
    );
    Ok(crate::telemetry::query(
        "db.item.read",
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(owner)
            .bind(id)
            .fetch_optional(db),
    )
    .await?)
}

pub(super) async fn project(
    db: &mut PgConnection,
    owner: i64,
    list: &str,
    record: &mut Record,
) -> Result<()> {
    if let Some(id) = record.value["successorId"].as_str() {
        let visible: bool = crate::telemetry::query("db.item.successor_visible", sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workspace_tasks WHERE owner_id=$1 AND id=$2 AND list_id=$3)")
            .bind(owner).bind(id).bind(list).fetch_one(db)).await?;
        if !visible {
            record.value["successorId"] = Value::Null;
        }
    }
    Ok(())
}

pub(super) async fn assemble(db: &mut PgConnection, owner: i64) -> Result<Value> {
    let mut document = json!({});
    for kind in Kind::ALL {
        let sql = format!(
            "SELECT COALESCE(jsonb_agg(value ORDER BY position,id),'[]'::jsonb) FROM {} WHERE owner_id=$1",
            kind.table()
        );
        document[kind.collection()] = crate::telemetry::client(
            "db.workspace.collection",
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(owner)
                .fetch_one(&mut *db),
        )
        .await?;
    }
    Ok(document)
}

pub(super) async fn bump_head(db: &mut PgConnection, owner: i64) -> Result<i64> {
    Ok(crate::telemetry::query("db.workspace.bump_revision", sqlx::query_scalar(
        "UPDATE account_workspaces SET revision=revision+1 WHERE account_id=$1 RETURNING revision",
    )
    .bind(owner)
    .fetch_one(db))
    .await?)
}

pub(super) async fn order(
    db: &mut PgConnection,
    owner: i64,
    kind: Kind,
    scope: &str,
    section: &str,
    version: i64,
) -> Result<()> {
    crate::telemetry::query("db.order.update", sqlx::query(
        "INSERT INTO order_scopes(owner_id,kind,scope_id,section,version) VALUES($1,$2,$3,$4,$5)
        ON CONFLICT(owner_id,kind,scope_id,section) DO UPDATE SET version=EXCLUDED.version",
    )
    .bind(owner)
    .bind(kind.name())
    .bind(scope)
    .bind(section)
    .bind(version)
    .execute(db))
    .await?;
    Ok(())
}

pub(super) fn membership(kind: Kind, value: &Value) -> (&str, &'static str) {
    match kind {
        Kind::Group => ("", "all"),
        Kind::List => (value["groupId"].as_str().expect("validated group"), "all"),
        Kind::Task => (
            value["listId"].as_str().expect("validated list"),
            if value["completedAt"].is_null() {
                "open"
            } else {
                "done"
            },
        ),
    }
}

async fn index_change(
    db: &mut PgConnection,
    owner: i64,
    kind: Kind,
    id: &str,
    version: i64,
    presence: Presence,
) -> Result<()> {
    crate::telemetry::query("db.workspace.index_change", sqlx::query("INSERT INTO workspace_changes(owner_id,kind,id,revision,deleted) VALUES($1,$2,$3,$4,$5)
        ON CONFLICT(owner_id,kind,id) DO UPDATE SET revision=EXCLUDED.revision,deleted=EXCLUDED.deleted,changed_at=now()")
        .bind(owner).bind(kind.name()).bind(id).bind(version).bind(presence == Presence::Deleted).execute(db)).await?;
    Ok(())
}

async fn list_change(
    db: &mut PgConnection,
    owner: i64,
    list: &str,
    id: &str,
    version: i64,
    presence: Presence,
) -> Result<()> {
    if list != "inbox" {
        crate::telemetry::query(
            "db.list.update_version",
            sqlx::query(
                "UPDATE workspace_lists SET content_version=$3 WHERE owner_id=$1 AND id=$2",
            )
            .bind(owner)
            .bind(list)
            .bind(version)
            .execute(&mut *db),
        )
        .await?;
        crate::telemetry::query("db.list.index_change", sqlx::query("INSERT INTO list_changes(owner_id,list_id,task_id,revision,removed) VALUES($1,$2,$3,$4,$5)
            ON CONFLICT(owner_id,list_id,task_id) DO UPDATE SET revision=EXCLUDED.revision,removed=EXCLUDED.removed,changed_at=now()")
            .bind(owner).bind(list).bind(id).bind(version).bind(presence == Presence::Deleted).execute(db)).await?;
    }
    Ok(())
}

pub(super) async fn persist(
    db: &mut PgConnection,
    owner: i64,
    kind: Kind,
    id: &str,
    version: i64,
    before: Option<&Record>,
    after: Option<(&Value, i64)>,
) -> Result<()> {
    let old_scope = before.map(|record| membership(kind, &record.value));
    let new_scope = after.map(|(value, _)| membership(kind, value));
    if let Some((value, position)) = after {
        let columns = if kind == Kind::List {
            ",content_version"
        } else {
            ""
        };
        let content = if kind == Kind::List { ",$3" } else { "" };
        let update = if kind == Kind::List {
            ",content_version=$3"
        } else {
            ""
        };
        let sql = format!("INSERT INTO {}(owner_id,id,version,position,value{columns}) VALUES($1,$2,$3,$4,$5{content})
            ON CONFLICT(owner_id,id) DO UPDATE SET version=$3,position=$4,value=$5{update}", kind.table());
        crate::telemetry::query(
            "db.item.upsert",
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(owner)
                .bind(id)
                .bind(version)
                .bind(position)
                .bind(value)
                .execute(&mut *db),
        )
        .await?;
        if before.is_none() {
            crate::telemetry::query(
                "db.item.unretire",
                sqlx::query("DELETE FROM retired_items WHERE owner_id=$1 AND kind=$2 AND id=$3")
                    .bind(owner)
                    .bind(kind.name())
                    .bind(id)
                    .execute(&mut *db),
            )
            .await?;
        }
    } else {
        if kind == Kind::List {
            crate::telemetry::query(
                "db.share.delete_list",
                sqlx::query("DELETE FROM list_shares WHERE owner_id=$1 AND list_id=$2")
                    .bind(owner)
                    .bind(id)
                    .execute(&mut *db),
            )
            .await?;
            crate::telemetry::query(
                "db.order.delete_list",
                sqlx::query(
                    "DELETE FROM order_scopes WHERE owner_id=$1 AND kind='task' AND scope_id=$2",
                )
                .bind(owner)
                .bind(id)
                .execute(&mut *db),
            )
            .await?;
        } else if kind == Kind::Group {
            crate::telemetry::query(
                "db.order.delete_group",
                sqlx::query(
                    "DELETE FROM order_scopes WHERE owner_id=$1 AND kind='list' AND scope_id=$2",
                )
                .bind(owner)
                .bind(id)
                .execute(&mut *db),
            )
            .await?;
        }
        let sql = format!("DELETE FROM {} WHERE owner_id=$1 AND id=$2", kind.table());
        crate::telemetry::query(
            "db.item.delete",
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(owner)
                .bind(id)
                .execute(&mut *db),
        )
        .await?;
        crate::telemetry::query(
            "db.item.retire",
            sqlx::query(
                "INSERT INTO retired_items(owner_id,kind,id,last_version) VALUES($1,$2,$3,$4)
            ON CONFLICT(owner_id,kind,id) DO UPDATE SET last_version=$4",
            )
            .bind(owner)
            .bind(kind.name())
            .bind(id)
            .bind(version)
            .execute(&mut *db),
        )
        .await?;
    }
    index_change(
        db,
        owner,
        kind,
        id,
        version,
        Presence::from(after.is_none()),
    )
    .await?;

    if old_scope != new_scope
        || before
            .zip(after)
            .is_some_and(|(old, (_, position))| old.position != position)
    {
        for (scope, section) in old_scope
            .into_iter()
            .chain(new_scope.filter(|scope| Some(*scope) != old_scope))
        {
            order(db, owner, kind, scope, section, version).await?;
        }
    }

    if kind == Kind::Task {
        let old_list = old_scope.map(|(id, _)| id);
        let new_list = new_scope.map(|(id, _)| id);
        if let Some(list) = old_list.filter(|list| Some(*list) != new_list) {
            list_change(db, owner, list, id, version, Presence::Deleted).await?;
        }
        if let Some(list) = new_list {
            list_change(db, owner, list, id, version, Presence::Present).await?;
        }
        if old_list != new_list {
            let predecessors: Vec<(String, String)> = crate::telemetry::query(
                "db.item.update_predecessors",
                sqlx::query_as(
                    "UPDATE workspace_tasks SET version=$3
                WHERE owner_id=$1 AND successor_id=$2 AND list_id IS NOT NULL AND list_id IN ($4,$5)
                RETURNING id,list_id",
                )
                .bind(owner)
                .bind(id)
                .bind(version)
                .bind(old_list)
                .bind(new_list)
                .fetch_all(&mut *db),
            )
            .await?;
            crate::telemetry::bulk("sync.predecessors", predecessors.len(), async {
                for (id, list) in predecessors {
                    list_change(db, owner, &list, &id, version, Presence::Present).await?;
                    index_change(db, owner, Kind::Task, &id, version, Presence::Present).await?;
                }
                Ok::<_, super::protocol::ApiError>(())
            })
            .await?;
        }
    }
    Ok(())
}

pub(super) async fn retired(
    db: &mut PgConnection,
    owner: i64,
    kind: Kind,
    id: &str,
) -> Result<Option<i64>> {
    Ok(crate::telemetry::query(
        "db.item.retired",
        sqlx::query_scalar(
            "SELECT last_version FROM retired_items WHERE owner_id=$1 AND kind=$2 AND id=$3",
        )
        .bind(owner)
        .bind(kind.name())
        .bind(id)
        .fetch_optional(db),
    )
    .await?)
}

pub(crate) async fn normalized_catalog(
    db: &mut PgConnection,
    actor: i64,
) -> std::result::Result<Vec<Value>, sqlx::Error> {
    crate::telemetry::fetch("db.share.catalog", sqlx::query_scalar("SELECT jsonb_build_object('id',s.id::text,'listId',s.list_id,
        'name',l.value->>'name','sort',l.value->>'sort','owned',s.owner_id=$1,
        'email',CASE WHEN s.owner_id=$1 THEN s.email END,'pending',s.recipient_id IS NULL)
        FROM list_shares s JOIN workspace_lists l ON (l.owner_id,l.id)=(s.owner_id,s.list_id)
        WHERE (s.owner_id=$1 OR s.recipient_id=$1) AND (s.recipient_id IS NOT NULL OR s.expires_at>now())
        ORDER BY s.id").bind(actor).fetch_all(db)).await
}
