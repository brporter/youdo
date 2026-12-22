use super::protocol::Presence;
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::{
    access::Access,
    bulk, commands,
    protocol::{self, ApiError, Kind, Result},
    repository,
    write::{self, Effect},
};
use crate::{auth, workspace};

const PART_BYTES: usize = 1024 * 1024;
const UPLOAD_BYTES: usize = 64 * PART_BYTES;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Operation {
    MergeBackup,
    MergeGuest,
    RestoreSelection,
    OwnerCommand,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    index: usize,
    bytes: usize,
    sha256: String,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Counts {
    groups: usize,
    lists: usize,
    tasks: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    operation: Operation,
    transfer_id: Uuid,
    expected_head: String,
    bytes: usize,
    parts: Vec<Part>,
    counts: Counts,
}

impl Manifest {
    fn validate(&self) -> Result<()> {
        if self.transfer_id.is_nil()
            || protocol::counter(&self.expected_head).is_none()
            || self.bytes == 0
            || self.bytes > UPLOAD_BYTES
            || self.parts.is_empty()
            || self.parts.len() > 256
            || self.parts.iter().enumerate().any(|(index, part)| {
                index != part.index
                    || part.bytes == 0
                    || part.bytes > PART_BYTES
                    || part.sha256.len() != 64
                    || !part
                        .sha256
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            || self.parts.iter().map(|part| part.bytes).sum::<usize>() != self.bytes
        {
            return Err(ApiError::invalid());
        }
        Ok(())
    }

    fn matches(&self, workspace: &Value) -> bool {
        let count = |key: &str| workspace[key].as_array().map(Vec::len);
        count("groups") == Some(self.counts.groups)
            && count("lists") == Some(self.counts.lists)
            && count("tasks") == Some(self.counts.tasks)
    }
}

fn expired() -> ApiError {
    ApiError::new(StatusCode::GONE, "upload_expired")
}

async fn manifest(
    db: &mut PgConnection,
    access: &Access,
    actor: i64,
    id: Uuid,
) -> Result<Manifest> {
    let data: Option<Json<Manifest>> = crate::telemetry::client(
        "db.upload.manifest",
        sqlx::query_scalar(
            "SELECT manifest FROM sync_uploads WHERE id=$1 AND actor_id=$2
        AND owner_id=$3 AND generation=$4 AND expires_at>now()",
        )
        .bind(id)
        .bind(actor)
        .bind(access.owner)
        .bind(access.generation)
        .fetch_optional(db),
    )
    .await?;
    data.map(|Json(manifest)| manifest).ok_or_else(expired)
}

pub(super) async fn start(
    db: &mut PgConnection,
    access: &Access,
    actor: i64,
    value: Value,
) -> Result<Effect> {
    let manifest: Manifest =
        serde_json::from_value(value.clone()).map_err(|_| ApiError::invalid())?;
    manifest.validate()?;
    if protocol::counter(&manifest.expected_head) != Some(access.through) {
        return Err(ApiError::structural());
    }
    // Older manifests cannot commit. Release their parts before charging a retry.
    crate::telemetry::client(
        "db.upload.release_stale",
        sqlx::query(
            "DELETE FROM sync_uploads WHERE actor_id=$1 AND owner_id=$2
             AND generation=$3 AND manifest->>'expectedHead' <> $4",
        )
        .bind(actor)
        .bind(access.owner)
        .bind(access.generation)
        .bind(&manifest.expected_head)
        .execute(&mut *db),
    )
    .await?;

    let capacity: (i64, i64) = crate::telemetry::client(
        "db.upload.capacity",
        sqlx::query_as(
            "SELECT count(*),COALESCE(sum((manifest->>'bytes')::integer),0)
        FROM sync_uploads WHERE actor_id=$1 AND expires_at>now()",
        )
        .bind(actor)
        .fetch_one(&mut *db),
    )
    .await?;
    if capacity.0 >= 4 || capacity.1 + manifest.bytes as i64 > 2 * UPLOAD_BYTES as i64 {
        return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, "upload_limit"));
    }
    let (id, expiry): (Uuid, i64) = crate::telemetry::client(
        "db.upload.create",
        sqlx::query_as(
            "INSERT INTO sync_uploads(actor_id,owner_id,generation,manifest)
        VALUES($1,$2,$3,$4) RETURNING id, (extract(epoch from expires_at)*1000)::bigint",
        )
        .bind(actor)
        .bind(access.owner)
        .bind(access.generation)
        .bind(value)
        .fetch_one(db),
    )
    .await?;
    Ok(Effect {
        response: json!({"uploadId":id,"expiresAt":expiry}),
        tag: None,
        status: StatusCode::CREATED,
        changed: 0,
        staging_upload: Some(id),
    })
}

pub(super) async fn part(
    db: &mut PgConnection,
    access: &Access,
    actor: i64,
    id: Uuid,
    index: usize,
    data: Vec<u8>,
) -> Result<Effect> {
    let manifest = manifest(db, access, actor, id).await?;
    let part = manifest.parts.get(index).ok_or_else(ApiError::invalid)?;
    let hash = crate::telemetry::local("upload.digest", || auth::digest(&data));
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    if part.bytes != data.len() || part.sha256 != hex {
        return Err(ApiError::structural());
    }
    crate::telemetry::client(
        "db.upload.store_part",
        sqlx::query(
            "INSERT INTO sync_upload_parts(upload_id,part_index,digest,data) VALUES($1,$2,$3,$4)
        ON CONFLICT(upload_id,part_index) DO NOTHING",
        )
        .bind(id)
        .bind(index as i32)
        .bind(hash.as_slice())
        .bind(data)
        .execute(db),
    )
    .await?;
    Ok(Effect {
        changed: 0,
        response: json!({"index":index,"sha256":hex}),
        tag: None,
        status: StatusCode::OK,
        staging_upload: Some(id),
    })
}

fn merge(current: &mut Value, incoming: Value) -> Result<Vec<(Kind, String)>> {
    let mut inserted = Vec::new();
    for kind in Kind::ALL {
        let records = current[kind.collection()]
            .as_array_mut()
            .expect("assembled collection");
        let existing: std::collections::HashMap<_, _> = records
            .iter()
            .map(|record| (record["id"].as_str().expect("ID"), record))
            .collect();
        let mut new = Vec::new();
        let mut incoming_ids = std::collections::HashSet::new();
        for record in incoming[kind.collection()]
            .as_array()
            .ok_or_else(ApiError::invalid)?
        {
            let valid = match kind {
                Kind::Group => workspace::validate_group(record),
                Kind::List => workspace::validate_list(record),
                Kind::Task => workspace::validate_task(record),
            };
            let id = record["id"]
                .as_str()
                .filter(|id| valid && incoming_ids.insert(*id))
                .ok_or_else(|| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_record"))?;
            if let Some(previous) = existing.get(id) {
                if *previous != record {
                    return Err(ApiError::structural());
                }
            } else {
                new.push(record.clone());
                inserted.push((kind, id.to_owned()));
            }
        }
        records.extend(new);
    }
    Ok(inserted)
}

pub(super) async fn commit(
    db: &mut PgConnection,
    access: &Access,
    actor: i64,
    id: Uuid,
    mutation: Uuid,
) -> Result<Effect> {
    let manifest = manifest(db, access, actor, id).await?;
    if protocol::counter(&manifest.expected_head) != Some(access.through) {
        return Err(ApiError::structural());
    }
    let mut data = Vec::with_capacity(manifest.bytes);
    crate::telemetry::bulk("upload.assemble", manifest.parts.len(), async {
        for part in &manifest.parts {
            let bytes: Option<Vec<u8>> = crate::telemetry::query(
                "db.upload.read_part",
                sqlx::query_scalar(
                    "SELECT data FROM sync_upload_parts WHERE upload_id=$1 AND part_index=$2",
                )
                .bind(id)
                .bind(part.index as i32)
                .fetch_optional(&mut *db),
            )
            .await?;
            let bytes = bytes.ok_or_else(ApiError::structural)?;
            let hex: String = auth::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            if bytes.len() != part.bytes || hex != part.sha256 {
                return Err(ApiError::structural());
            }
            data.extend(bytes);
        }
        Ok::<_, ApiError>(())
    })
    .await?;
    let payload = protocol::parse(&data)?;
    let result = match manifest.operation {
        Operation::MergeBackup | Operation::MergeGuest => {
            crate::telemetry::action(match manifest.operation {
                Operation::MergeGuest => "guest_merge",
                _ => "workspace_import",
            });
            if !manifest.matches(&payload) {
                return Err(ApiError::invalid());
            }
            let mut current = repository::assemble(db, access.owner).await?;
            let inserted =
                crate::telemetry::local("upload.merge", || merge(&mut current, payload))?;
            // Time bulk checks together to keep trace size independent of item count.
            crate::telemetry::bulk("upload.check_items", inserted.len(), async {
                for (kind, id) in &inserted {
                    write::available(db, access, *kind, id).await?;
                }
                Ok::<_, ApiError>(())
            })
            .await?;
            let rev = if inserted.is_empty() {
                access.through
            } else {
                crate::telemetry::internal(
                    "sync.replace",
                    bulk::replace(db, access.owner, &current),
                )
                .await?
            };
            let changes = inserted
                .iter()
                .map(|(kind, id)| write::affected(*kind, id, rev, Presence::Present))
                .collect();
            write::acknowledgment(mutation, rev, changes, None, StatusCode::OK)
        }
        Operation::OwnerCommand => {
            if manifest.counts
                != (Counts {
                    groups: 0,
                    lists: 0,
                    tasks: 0,
                })
            {
                return Err(ApiError::invalid());
            }
            let command: commands::Command =
                serde_json::from_value(payload).map_err(|_| ApiError::invalid())?;
            command.observe();
            commands::apply(db, access, mutation, command).await?
        }
        Operation::RestoreSelection => {
            crate::telemetry::action("selection_restore");
            restore_selection(db, access, mutation, payload, &manifest).await?
        }
    };
    crate::telemetry::client(
        "db.upload.delete",
        sqlx::query("DELETE FROM sync_uploads WHERE id=$1")
            .bind(id)
            .execute(db),
    )
    .await?;
    Ok(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Restoration {
    kind: Kind,
    value: Value,
    after_id: Option<String>,
    expected_version: Option<String>,
    deleted_version: Option<String>,
}

async fn restore_selection(
    db: &mut PgConnection,
    access: &Access,
    mutation: Uuid,
    payload: Value,
    manifest: &Manifest,
) -> Result<Effect> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Selection {
        records: Vec<Restoration>,
    }
    let Selection { records } = crate::telemetry::local("upload.decode_selection", || {
        serde_json::from_value(payload)
    })
    .map_err(|_| ApiError::invalid())?;
    let count = |kind| records.iter().filter(|record| record.kind == kind).count();
    if manifest.counts
        != (Counts {
            groups: count(Kind::Group),
            lists: count(Kind::List),
            tasks: count(Kind::Task),
        })
    {
        return Err(ApiError::invalid());
    }
    let mut document = repository::assemble(db, access.owner).await?;
    let mut affected = Vec::with_capacity(records.len());
    let mut seen = std::collections::HashSet::new();
    crate::telemetry::bulk("upload.restore", records.len(), async {
        for record in records {
            let id = record.value["id"]
                .as_str()
                .filter(|id| workspace::valid_id(id))
                .ok_or_else(ApiError::invalid)?
                .to_owned();
            if !seen.insert((record.kind.name(), id.clone())) {
                return Err(ApiError::invalid());
            }
            let collection = document[record.kind.collection()]
                .as_array_mut()
                .expect("assembled collection");
            let old = collection.iter().position(|value| value["id"] == id);
            match (old, record.expected_version, record.deleted_version) {
                (Some(index), Some(expected), None) => {
                    write::checked_record(
                        db,
                        access,
                        record.kind,
                        &id,
                        protocol::counter(&expected).ok_or_else(ApiError::invalid)?,
                    )
                    .await?;
                    collection.remove(index);
                }
                (None, None, Some(deleted)) => {
                    let expected = protocol::counter(&deleted).ok_or_else(ApiError::invalid)?;
                    if repository::retired(db, access.owner, record.kind, &id).await?
                        != Some(expected)
                    {
                        return Err(ApiError::structural());
                    }
                }
                _ => return Err(ApiError::structural()),
            }
            let position = if let Some(anchor) = record.after_id {
                collection
                    .iter()
                    .position(|value| value["id"] == anchor)
                    .ok_or_else(ApiError::structural)?
                    + 1
            } else {
                0
            };
            collection.insert(position, record.value);
            affected.push((record.kind, id));
        }
        Ok::<_, ApiError>(())
    })
    .await?;
    crate::telemetry::local("upload.dependencies", || {
        let tasks = document["tasks"].as_array().expect("assembled collection");
        let ids: std::collections::HashSet<_> = tasks
            .iter()
            .filter_map(|task| task["id"].as_str())
            .collect();
        let changed: std::collections::HashSet<_> = affected
            .iter()
            .filter_map(|(kind, id)| (*kind == Kind::Task).then_some(id.as_str()))
            .collect();
        if tasks.iter().any(|task| {
            task["id"].as_str().is_some_and(|id| changed.contains(id))
                && task["successorId"]
                    .as_str()
                    .is_some_and(|id| !ids.contains(id))
        }) {
            return Err(ApiError::structural());
        }
        Ok(())
    })?;
    let version =
        crate::telemetry::internal("sync.replace", bulk::replace(db, access.owner, &document))
            .await?;
    Ok(write::acknowledgment(
        mutation,
        version,
        affected
            .iter()
            .map(|(kind, id)| write::affected(*kind, id, version, Presence::Present))
            .collect(),
        None,
        StatusCode::OK,
    ))
}
