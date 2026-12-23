use super::protocol::Presence;
use crate::telemetry;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{
    access::{self, Access, Scope},
    protocol::{self, ApiError, Kind, Result},
    repository::{self, Record},
};
use crate::auth;

const BATCH: i64 = 128;
const PAGE_ITEMS: usize = 250;
const PAGE_TARGET: usize = 256 * 1024;
const PAGE_LIMIT: usize = 2 * 1024 * 1024;
const READ_LIMIT: usize = 96 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cursor {
    protocol: u8,
    actor: String,
    scope: Scope,
    generation: Uuid,
    incarnation: Option<Uuid>,
    through: String,
}

impl Cursor {
    fn encode(actor: i64, share: Option<i64>, access: &Access) -> String {
        let cursor = Self {
            protocol: 2,
            actor: actor.to_string(),
            scope: access::scope(share),
            generation: access.generation,
            incarnation: access.incarnation,
            through: access.through.to_string(),
        };
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&cursor).expect("serializable cursor"))
    }

    fn decode(text: &str, actor: i64, share: Option<i64>, access: &Access) -> Result<i64> {
        let invalid = || ApiError::new(StatusCode::BAD_REQUEST, "invalid_cursor");
        if text.len() > 512 {
            return Err(invalid());
        }
        let bytes = URL_SAFE_NO_PAD.decode(text).map_err(|_| invalid())?;
        let cursor: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if cursor.protocol != 2
            || cursor.actor != actor.to_string()
            || cursor.scope != access::scope(share)
        {
            return Err(invalid());
        }
        if cursor.generation != access.generation || cursor.incarnation != access.incarnation {
            return Err(ApiError::new(StatusCode::GONE, "generation_changed"));
        }
        let through = protocol::counter(&cursor.through).ok_or_else(invalid)?;
        if !(access.floor..=access.through).contains(&through) {
            return Err(ApiError::new(StatusCode::GONE, "cursor_expired"));
        }
        Ok(through)
    }
}

fn random_bytes<const N: usize>(
    fill: fn(&mut [u8]) -> std::result::Result<(), getrandom::Error>,
) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    fill(&mut bytes)
        .map_err(|_| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable"))?;
    Ok(bytes)
}

pub(super) fn uuid() -> Result<Uuid> {
    let mut bytes = random_bytes::<16>(getrandom::fill)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(Uuid::from_bytes(bytes))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    mode: &'static str,
    generation: Uuid,
    scope: Scope,
    read_id: Uuid,
    page_index: i32,
    metadata: Vec<Value>,
    through: String,
    changes: Vec<Value>,
    next_page: Option<String>,
    cursor: Option<String>,
}

enum Section {
    Metadata,
    Changes,
}

struct Traversal {
    page: Page,
    current_token: Option<String>,
    first: Option<Vec<u8>>,
    bytes: usize,
    total: usize,
}

impl Traversal {
    fn new(access: &Access, share: Option<i64>, after: Option<i64>) -> Result<Self> {
        Ok(Self {
            page: Page {
                mode: if after.is_none() {
                    "snapshot"
                } else {
                    "changes"
                },
                generation: access.generation,
                scope: access::scope(share),
                read_id: uuid()?,
                page_index: 0,
                metadata: Vec::new(),
                through: access.through.to_string(),
                changes: Vec::new(),
                next_page: None,
                cursor: None,
            },
            current_token: None,
            first: None,
            bytes: 512,
            total: 0,
        })
    }

    async fn add(
        &mut self,
        db: &mut PgConnection,
        actor: i64,
        access: &Access,
        share: Option<i64>,
        value: Value,
        section: Section,
    ) -> Result<()> {
        let size = serde_json::to_vec(&value)
            .expect("serializable record")
            .len()
            + 1;
        let count = self.page.metadata.len() + self.page.changes.len();
        if count > 0 && (count >= PAGE_ITEMS || self.bytes + size > PAGE_TARGET) {
            if self.page.page_index == 0 {
                let count: i64 = telemetry::client(
                    "db.sync.read_count",
                    sqlx::query_scalar(
                        "SELECT count(*) FROM sync_reads WHERE actor_id=$1 AND expires_at>now()",
                    )
                    .bind(actor)
                    .fetch_one(&mut *db),
                )
                .await?;
                if count >= 4 {
                    return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, "read_limit"));
                }
                telemetry::client(
                    "db.sync.create_read",
                    sqlx::query(
                        "INSERT INTO sync_reads(id,actor_id,owner_id,share_id,generation,boundary)
                    VALUES($1,$2,$3,$4,$5,$6)",
                    )
                    .bind(self.page.read_id)
                    .bind(actor)
                    .bind(access.owner)
                    .bind(share)
                    .bind(access.generation)
                    .bind(access.through)
                    .execute(&mut *db),
                )
                .await?;
            }
            let token = URL_SAFE_NO_PAD.encode(random_bytes::<32>(getrandom::fill)?);
            self.page.next_page = Some(token.clone());
            self.seal(db).await?;
            self.current_token = Some(token);
            self.page.page_index += 1;
            self.page.changes.clear();
            self.page.metadata.clear();
            self.page.next_page = None;
            self.bytes = 512;
        }
        self.bytes += size;
        if matches!(section, Section::Metadata) {
            self.page.metadata.push(value);
        } else {
            self.page.changes.push(value);
        }
        Ok(())
    }

    async fn seal(&mut self, db: &mut PgConnection) -> Result<()> {
        let bytes = telemetry::local("sync.serialize_page", || {
            serde_json::to_vec(&self.page).expect("serializable page")
        });
        if bytes.len() > PAGE_LIMIT {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "record_too_large",
            ));
        }
        self.total += bytes.len();
        if self.total > READ_LIMIT {
            return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, "read_limit"));
        }
        if let Some(token) = &self.current_token {
            telemetry::client("sync.stage_page", sqlx::query(
                "INSERT INTO sync_pages(read_id,page_index,token_hash,payload) VALUES($1,$2,$3,$4)",
            )
            .bind(self.page.read_id)
            .bind(self.page.page_index)
            .bind(auth::digest(token).as_slice())
            .bind(bytes)
            .execute(db))
            .await?;
        } else {
            self.first = Some(bytes);
        }
        Ok(())
    }

    async fn finish(
        mut self,
        db: &mut PgConnection,
        actor: i64,
        share: Option<i64>,
        access: &Access,
    ) -> Result<Vec<u8>> {
        self.page.cursor = Some(Cursor::encode(actor, share, access));
        self.seal(db).await?;
        Ok(self.first.expect("traversal has a first page"))
    }
}

fn encoded(bytes: Vec<u8>) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
}

pub(super) async fn pull(
    pool: &PgPool,
    actor: i64,
    share: Option<i64>,
    cursor: Option<&str>,
) -> Result<Response> {
    telemetry::internal("sync.pull", async {
        let mut tx = access::transaction(pool, access::Intent::Read).await?;
        let access = access::resolve(&mut tx, actor, share, access::Intent::Read).await?;
        let after = cursor
            .map(|cursor| Cursor::decode(cursor, actor, share, &access))
            .transpose()?;
        let mut traversal = Traversal::new(&access, share, after)?;
        if after != Some(access.through) {
            let mut reader = Reader {
                db: &mut tx,
                traversal: &mut traversal,
                actor,
                share,
                access: &access,
            };
            telemetry::internal("sync.read_rows", async {
                reader.metadata(after.unwrap_or(-1)).await?;
                if let Some(after) = after {
                    reader.delta(after).await?;
                } else {
                    reader.snapshot().await?;
                }
                Ok::<_, ApiError>(())
            })
            .await?;
        }
        let bytes = traversal.finish(&mut tx, actor, share, &access).await?;
        telemetry::client("db.commit", tx.commit()).await?;
        Ok(encoded(bytes))
    })
    .await
}

struct Reader<'a> {
    db: &'a mut PgConnection,
    traversal: &'a mut Traversal,
    actor: i64,
    share: Option<i64>,
    access: &'a Access,
}

impl Reader<'_> {
    async fn add(&mut self, value: Value, section: Section) -> Result<()> {
        self.traversal
            .add(self.db, self.actor, self.access, self.share, value, section)
            .await
    }

    async fn metadata(&mut self, after: i64) -> Result<()> {
        let mut key = (after + 1, String::new(), String::new(), String::new());
        loop {
            let rows: Vec<(i64, String, String, String)> =
                if let Some(list) = &self.access.list_id {
                    telemetry::fetch(
                        "db.order.shared",
                        sqlx::query_as(
                            "SELECT version,kind,scope_id,section FROM order_scopes
                     WHERE owner_id=$1 AND kind='task' AND scope_id=$2 AND (version,section)>($3,$4)
                     ORDER BY version,section LIMIT $5",
                        )
                        .bind(self.access.owner)
                        .bind(list)
                        .bind(key.0)
                        .bind(&key.3)
                        .bind(BATCH)
                        .fetch_all(&mut *self.db),
                    )
                    .await?
                } else {
                    telemetry::fetch("db.order.workspace", sqlx::query_as(
                    "SELECT version,kind,scope_id,section FROM order_scopes WHERE owner_id=$1
                     AND (version,kind,scope_id,section)>($2,$3,$4,$5)
                     ORDER BY version,kind,scope_id,section LIMIT $6",
                )
                .bind(self.access.owner)
                .bind(key.0)
                .bind(&key.1)
                .bind(&key.2)
                .bind(&key.3)
                .bind(BATCH)
                .fetch_all(&mut *self.db))
                .await?
                };
            if rows.is_empty() {
                break;
            }
            telemetry::internal("sync.assemble_page", async {
                for row in rows {
                    self.add(
                        json!({"kind":"order","collection":format!("{}s",row.1),
                    "scopeId":row.2,"section":row.3,"version":row.0.to_string()}),
                        Section::Metadata,
                    )
                    .await?;
                    key = row;
                }
                Ok::<_, ApiError>(())
            })
            .await?;
        }
        if let Some(list) = &self.access.list_id {
            let row: (i64, Value) = telemetry::client(
                "db.list.info",
                sqlx::query_as(
                    "SELECT version,value FROM workspace_lists WHERE owner_id=$1 AND id=$2",
                )
                .bind(self.access.owner)
                .bind(list)
                .fetch_one(&mut *self.db),
            )
            .await?;
            if row.0 > after {
                self.add(
                    json!({"kind":"listInfo","id":list,"name":row.1["name"],
                    "sort":row.1["sort"],"version":row.0.to_string()}),
                    Section::Metadata,
                )
                .await?;
            }
        } else {
            let mut key = (after + 1, String::new());
            loop {
                let rows: Vec<(i64, String)> = telemetry::fetch("db.list.versions", sqlx::query_as(
                    "SELECT content_version,id FROM workspace_lists WHERE owner_id=$1 AND (content_version,id)>($2,$3)
                    ORDER BY content_version,id LIMIT $4")
                    .bind(self.access.owner).bind(key.0).bind(&key.1).bind(BATCH).fetch_all(&mut *self.db)).await?;
                if rows.is_empty() {
                    break;
                }
                telemetry::internal("sync.assemble_page", async {
                    for row in rows {
                        self.add(
                            json!({"kind":"content","listId":row.1,"version":row.0.to_string()}),
                            Section::Metadata,
                        )
                        .await?;
                        key = row;
                    }
                    Ok::<_, ApiError>(())
                })
                .await?;
            }
        }
        Ok(())
    }

    async fn snapshot(&mut self) -> Result<()> {
        for kind in Kind::ALL {
            if self.share.is_some() && kind != Kind::Task {
                continue;
            }
            let mut position: Option<i64> = None;
            loop {
                let (sql, shared) = if let Some(list) = &self.access.list_id {
                    ("SELECT t.id,t.version,t.position,CASE WHEN t.successor_id IS NOT NULL AND s.id IS NULL
                         THEN jsonb_set(t.value,'{successorId}','null') ELSE t.value END AS value
                     FROM workspace_tasks t LEFT JOIN workspace_tasks s ON s.owner_id=t.owner_id AND s.id=t.successor_id AND s.list_id=t.list_id
                     WHERE t.owner_id=$1 AND ($2::bigint IS NULL OR t.position>$2) AND t.list_id=$4
                     ORDER BY t.position LIMIT $3".to_owned(), Some(list))
                } else {
                    (format!("SELECT id,version,position,value FROM {} WHERE owner_id=$1 AND ($2::bigint IS NULL OR position>$2)
                    ORDER BY position LIMIT $3", kind.table()), None)
                };
                let mut query = sqlx::query_as::<_, Record>(sqlx::AssertSqlSafe(sql))
                    .bind(self.access.owner)
                    .bind(position)
                    .bind(BATCH);
                if let Some(list) = shared {
                    query = query.bind(list);
                }
                let rows =
                    telemetry::fetch("db.sync.snapshot_batch", query.fetch_all(&mut *self.db))
                        .await?;
                if rows.is_empty() {
                    break;
                }
                telemetry::internal("sync.assemble_page", async {
                    for row in rows {
                        self.add(row.envelope(kind), Section::Changes).await?;
                        position = Some(row.position);
                    }
                    Ok::<_, ApiError>(())
                })
                .await?;
            }
        }
        Ok(())
    }

    async fn delta(&mut self, after: i64) -> Result<()> {
        if let Some(list) = &self.access.list_id {
            let mut key = (after + 1, String::new());
            loop {
                type SharedDelta = (i64, String, bool, Option<i64>, Option<Value>);
                let rows: Vec<SharedDelta> = telemetry::fetch("db.sync.shared_delta", sqlx::query_as(
                    "WITH batch AS MATERIALIZED (
                        SELECT revision,task_id,removed FROM list_changes WHERE owner_id=$1 AND list_id=$2
                        AND (revision,task_id)>($3,$4) ORDER BY revision,task_id LIMIT $5)
                    SELECT c.revision,c.task_id,c.removed,t.position,
                        CASE WHEN t.successor_id IS NOT NULL AND s.id IS NULL
                             THEN jsonb_set(t.value,'{successorId}','null') ELSE t.value END
                    FROM batch c
                    LEFT JOIN workspace_tasks t ON NOT c.removed AND t.owner_id=$1 AND t.id=c.task_id AND t.list_id=$2
                    LEFT JOIN workspace_tasks s ON s.owner_id=$1 AND s.id=t.successor_id AND s.list_id=$2
                    ORDER BY c.revision,c.task_id")
                    .bind(self.access.owner).bind(list).bind(key.0).bind(&key.1).bind(BATCH).fetch_all(&mut *self.db)).await?;
                if rows.is_empty() {
                    break;
                }
                telemetry::internal("sync.assemble_page", async {
                    for (version, id, removed, position, value) in rows {
                        self.add(
                            delta_value(Kind::Task, &id, version, removed.into(), position, value)?,
                            Section::Changes,
                        )
                        .await?;
                        key = (version, id);
                    }
                    Ok::<_, ApiError>(())
                })
                .await?;
            }
        } else {
            let mut key = (after + 1, String::new(), String::new());
            loop {
                type WorkspaceDelta = (i64, String, String, bool, Option<i64>, Option<Value>);
                let rows: Vec<WorkspaceDelta> = telemetry::fetch("db.sync.workspace_delta", sqlx::query_as(
                    "WITH batch AS MATERIALIZED (
                        SELECT revision,kind,id,deleted FROM workspace_changes WHERE owner_id=$1 AND (revision,kind,id)>($2,$3,$4)
                        ORDER BY revision,kind,id LIMIT $5)
                    SELECT c.revision,c.kind,c.id,c.deleted,
                        coalesce(g.position,l.position,t.position),coalesce(g.value,l.value,t.value)
                    FROM batch c
                    LEFT JOIN workspace_groups g ON NOT c.deleted AND c.kind='group' AND g.owner_id=$1 AND g.id=c.id
                    LEFT JOIN workspace_lists l ON NOT c.deleted AND c.kind='list' AND l.owner_id=$1 AND l.id=c.id
                    LEFT JOIN workspace_tasks t ON NOT c.deleted AND c.kind='task' AND t.owner_id=$1 AND t.id=c.id
                    ORDER BY c.revision,c.kind,c.id")
                    .bind(self.access.owner).bind(key.0).bind(&key.1).bind(&key.2).bind(BATCH).fetch_all(&mut *self.db)).await?;
                if rows.is_empty() {
                    break;
                }
                telemetry::internal("sync.assemble_page", async {
                    for (version, kind, id, deleted, position, value) in rows {
                        let entity = Kind::ALL
                            .into_iter()
                            .find(|candidate| candidate.name() == kind)
                            .expect("constrained kind");
                        self.add(
                            delta_value(entity, &id, version, deleted.into(), position, value)?,
                            Section::Changes,
                        )
                        .await?;
                        key = (version, kind, id);
                    }
                    Ok::<_, ApiError>(())
                })
                .await?;
            }
        }
        Ok(())
    }
}

fn delta_value(
    kind: Kind,
    id: &str,
    version: i64,
    presence: Presence,
    position: Option<i64>,
    value: Option<Value>,
) -> Result<Value> {
    if presence == Presence::Deleted {
        return Ok(repository::tombstone(kind, id, version));
    }
    let (Some(position), Some(value)) = (position, value) else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
        ));
    };
    Ok(Record {
        id: id.to_owned(),
        version,
        position,
        value,
    }
    .envelope(kind))
}

pub(super) async fn page(
    pool: &PgPool,
    actor: i64,
    share: Option<i64>,
    token: &str,
) -> Result<Response> {
    let expired = || ApiError::new(StatusCode::GONE, "page_expired");
    if token.len() != 43 {
        return Err(expired());
    }
    let mut tx = access::transaction(pool, access::Intent::Read).await?;
    let access = access::resolve(&mut tx, actor, share, access::Intent::Read).await?;
    let stored: Option<(Uuid, i64, Vec<u8>)> = telemetry::client("db.sync.page", sqlx::query_as("SELECT r.generation,r.boundary,p.payload FROM sync_pages p
        JOIN sync_reads r ON r.id=p.read_id
        WHERE p.token_hash=$1 AND r.actor_id=$2 AND r.owner_id=$3 AND r.share_id IS NOT DISTINCT FROM $4 AND r.expires_at>now()")
        .bind(auth::digest(token).as_slice()).bind(actor).bind(access.owner).bind(share).fetch_optional(&mut *tx)).await?;
    let (generation, through, bytes) = stored.ok_or_else(expired)?;
    if generation != access.generation
        || (share.is_some() && through != access.through)
        || through > access.through
    {
        return Err(expired());
    }
    telemetry::client("db.commit", tx.commit()).await?;
    Ok(encoded(bytes))
}

#[cfg(test)]
mod tests;
