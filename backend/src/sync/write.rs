use super::protocol::Presence;
use crate::telemetry;
use axum::{
    http::{HeaderMap, HeaderName, Method, StatusCode, header},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use std::{future::Future, pin::Pin};
use uuid::Uuid;

use super::{
    access::{self, Access},
    protocol::{self, ApiError, Kind, Result},
    repository::{self, Record},
};
use crate::workspace;

#[derive(Debug, Default)]
pub(super) enum Anchor {
    #[default]
    End,
    Beginning,
    After(String),
}

impl<'de> Deserialize<'de> for Anchor {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Ok(match Option::<String>::deserialize(deserializer)? {
            Some(id) => Self::After(id),
            None => Self::Beginning,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    value: Value,
    #[serde(default)]
    after_id: Anchor,
}

enum ItemAction {
    Create(Create),
    Patch(Map<String, Value>, i64),
    Delete(i64),
}

#[derive(sqlx::FromRow)]
struct Receipt {
    request_hash: Vec<u8>,
    generation: Uuid,
    status: i16,
    response: Value,
    etag: Option<String>,
    staging_expired: bool,
}

struct Mutation {
    id: Uuid,
    generation: Uuid,
    hash: [u8; 32],
}

fn mutation(
    headers: &HeaderMap,
    method: &Method,
    path: &str,
    actor: i64,
    body: &[u8],
) -> Result<Mutation> {
    let required_uuid = |name: &'static str| {
        let value = protocol::required_header(headers, &HeaderName::from_static(name))?;
        let uuid = Uuid::parse_str(&value)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_precondition"))?;
        if uuid.to_string() != value.to_ascii_lowercase() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_precondition",
            ));
        }
        Ok(uuid)
    };
    let id = required_uuid(protocol::MUTATION)?;
    let generation = required_uuid(protocol::GENERATION)?;
    let mut hash = Sha256::new();
    let actor = actor.to_string();
    let tag = protocol::one_header(headers, &header::IF_MATCH)?;
    let absent = protocol::one_header(headers, &header::IF_NONE_MATCH)?;
    for field in [
        method.as_str().as_bytes(),
        path.as_bytes(),
        actor.as_bytes(),
        generation.as_bytes(),
        tag.as_deref().unwrap_or("").as_bytes(),
        absent.as_deref().unwrap_or("").as_bytes(),
        body,
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field);
    }
    Ok(Mutation {
        id,
        generation,
        hash: hash.finalize().into(),
    })
}

impl Receipt {
    fn respond(self, mutation: &Mutation) -> Result<Response> {
        if self.request_hash != mutation.hash || self.generation != mutation.generation {
            return Err(ApiError::new(StatusCode::CONFLICT, "idempotency_mismatch"));
        }
        if self.staging_expired {
            return Err(ApiError::new(StatusCode::GONE, "upload_expired"));
        }
        Ok(protocol::json_response(
            StatusCode::from_u16(self.status as u16).expect("constrained status"),
            self.response,
            self.etag.as_deref(),
        ))
    }
}

async fn receipt(db: &mut PgConnection, actor: i64, id: Uuid) -> Result<Option<Receipt>> {
    Ok(sqlx::query_as("SELECT r.request_hash,r.generation,r.status,r.response,r.etag,COALESCE(u.expires_at<=now(),false) AS staging_expired FROM mutation_receipts r LEFT JOIN sync_uploads u ON u.id=r.staging_upload WHERE r.actor_id=$1 AND r.mutation_id=$2")
        .bind(actor).bind(id).fetch_optional(db).await?)
}

pub(super) struct WriteRequest<'a> {
    pub(super) actor: i64,
    pub(super) share: Option<i64>,
    pub(super) method: Method,
    pub(super) headers: &'a HeaderMap,
    pub(super) body: &'a [u8],
}

pub(super) struct Effect {
    pub(super) response: Value,
    pub(super) tag: Option<String>,
    pub(super) status: StatusCode,
    pub(super) changed: usize,
    pub(super) staging_upload: Option<Uuid>,
}

impl WriteRequest<'_> {
    pub(super) async fn run<F>(self, pool: &PgPool, route: &str, operation: F) -> Result<Response>
    where
        F: for<'a> FnOnce(
            &'a mut PgConnection,
            &'a Access,
            Uuid,
        ) -> Pin<Box<dyn Future<Output = Result<Effect>> + Send + 'a>>,
    {
        let write = async {
            let path = self.share.map_or_else(
                || route.to_owned(),
                |share| format!("shares/{share}/{route}"),
            );
            let mutation = telemetry::local("sync.mutation", || {
                mutation(self.headers, &self.method, &path, self.actor, self.body)
            })?;
            let mut tx = access::transaction(pool, access::Intent::Write).await?;
            let access =
                access::resolve(&mut tx, self.actor, self.share, access::Intent::Write).await?;
            if mutation.generation != access.generation {
                return Err(ApiError::new(StatusCode::GONE, "generation_changed"));
            }
            if let Some(existing) = self.lock_receipt(&mut tx, mutation.id).await? {
                let response = existing.respond(&mutation);
                telemetry::outcome(if response.is_ok() {
                    "replayed"
                } else {
                    "conflict"
                });
                if response.is_ok() {
                    telemetry::replay();
                }
                return response;
            }
            let result =
                telemetry::internal("sync.apply", operation(&mut tx, &access, mutation.id)).await?;
            self.save_receipt(&mut tx, &access, &mutation, &result)
                .await?;
            telemetry::client("db.commit", tx.commit()).await?;
            if result.staging_upload.is_none() {
                telemetry::committed(result.changed);
            }
            Ok(protocol::json_response(
                result.status,
                result.response,
                result.tag.as_deref(),
            ))
        };
        telemetry::internal("sync.write", write).await
    }

    // Lock the receipt after checking owner access. A key may span owners.
    async fn lock_receipt(&self, db: &mut PgConnection, id: Uuid) -> Result<Option<Receipt>> {
        let lock_id = i64::from_be_bytes(id.as_bytes()[..8].try_into().expect("UUID prefix"));
        let lock = sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(lock_id);
        telemetry::client("db.receipt_lock", lock.execute(&mut *db)).await?;
        telemetry::client("db.receipt_lookup", receipt(db, self.actor, id)).await
    }

    async fn save_receipt(
        &self,
        db: &mut PgConnection,
        access: &Access,
        mutation: &Mutation,
        result: &Effect,
    ) -> Result<()> {
        telemetry::client("db.receipt_insert", sqlx::query("INSERT INTO mutation_receipts(actor_id,mutation_id,owner_id,share_id,request_hash,generation,status,response,etag,staging_upload)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
            .bind(self.actor)
            .bind(mutation.id)
            .bind(access.owner)
            .bind(self.share)
            .bind(mutation.hash.as_slice())
            .bind(mutation.generation)
            .bind(result.status.as_u16() as i16)
            .bind(&result.response)
            .bind(&result.tag)
            .bind(result.staging_upload).execute(db)).await?;
        Ok(())
    }

    pub(super) async fn command(self, pool: &PgPool) -> Result<Response> {
        let command: super::commands::Command = telemetry::local("sync.validate", || {
            serde_json::from_value(protocol::parse(self.body)?).map_err(|_| ApiError::invalid())
        })?;
        command.observe();
        self.run(pool, "commands", move |db, access, mutation| {
            Box::pin(telemetry::internal(
                "sync.command",
                super::commands::apply(db, access, mutation, command),
            ))
        })
        .await
    }

    pub(super) async fn item(self, pool: &PgPool, kind: Kind, id: &str) -> Result<Response> {
        if !workspace::valid_id(id) {
            return Err(ApiError::invalid());
        }
        if self.share.is_some() && kind != Kind::Task {
            return Err(ApiError::unavailable());
        }
        let action = match self.method {
            Method::PUT => {
                if protocol::required_header(self.headers, &header::IF_NONE_MATCH)? != "*"
                    || self.headers.contains_key(header::IF_MATCH)
                {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_precondition",
                    ));
                }
                ItemAction::Create(
                    serde_json::from_value(protocol::parse(self.body)?)
                        .map_err(|_| ApiError::invalid())?,
                )
            }
            Method::PATCH => {
                let expected = protocol::if_match(self.headers)?;
                let Value::Object(fields) = protocol::parse(self.body)? else {
                    return Err(ApiError::invalid());
                };
                // Stale versions and receipt replays return before loading the original item.
                telemetry::action(super::activity::edit(kind, &fields, &Value::Null));
                ItemAction::Patch(fields, expected)
            }
            Method::DELETE if kind == Kind::Task && self.body.is_empty() => {
                ItemAction::Delete(protocol::if_match(self.headers)?)
            }
            _ => return Err(ApiError::invalid()),
        };
        let route = format!("{}/{id}", kind.collection());
        let id = id.to_owned();
        self.run(pool, &route, move |db, access, mutation| {
            Box::pin(async move { apply_item(db, access, kind, &id, action, mutation).await })
        })
        .await
    }
}

pub(super) async fn point(
    pool: &PgPool,
    actor: i64,
    share: Option<i64>,
    kind: Kind,
    id: &str,
) -> Result<Response> {
    if !workspace::valid_id(id) {
        return Err(ApiError::invalid());
    }
    let mut tx = access::transaction(pool, access::Intent::Read).await?;
    let access = access::resolve(&mut tx, actor, share, access::Intent::Read).await?;
    let mut record = repository::record(&mut tx, access.owner, kind, id)
        .await?
        .ok_or_else(ApiError::unavailable)?;
    visible(&access, kind, &record)?;
    if let Some(list) = &access.list_id {
        repository::project(&mut tx, access.owner, list, &mut record).await?;
    }
    telemetry::client("db.commit", tx.commit()).await?;
    Ok(protocol::json_response(
        StatusCode::OK,
        record.envelope(kind),
        Some(&protocol::etag(record.version)),
    ))
}

fn visible(access: &Access, kind: Kind, record: &Record) -> Result<()> {
    if let Some(list) = &access.list_id
        && (kind != Kind::Task || record.value["listId"] != *list)
    {
        return Err(ApiError::unavailable());
    }
    Ok(())
}

pub(super) async fn checked_record(
    db: &mut PgConnection,
    access: &Access,
    kind: Kind,
    id: &str,
    expected: i64,
) -> Result<Record> {
    let Some(record) = repository::record(db, access.owner, kind, id).await? else {
        if access.list_id.is_none()
            && let Some(version) = repository::retired(db, access.owner, kind, id).await?
        {
            return Err(ApiError::version(kind, id, version, Presence::Deleted));
        }
        return Err(ApiError::unavailable());
    };
    visible(access, kind, &record)?;
    if expected != record.version {
        return Err(ApiError::version(
            kind,
            id,
            record.version,
            Presence::Present,
        ));
    }
    Ok(record)
}

pub(super) async fn available(
    db: &mut PgConnection,
    access: &Access,
    kind: Kind,
    id: &str,
) -> Result<()> {
    if repository::record(db, access.owner, kind, id)
        .await?
        .is_some()
        || repository::retired(db, access.owner, kind, id)
            .await?
            .is_some()
    {
        return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
    }
    Ok(())
}

pub(super) async fn validate(
    db: &mut PgConnection,
    access: &Access,
    kind: Kind,
    id: &str,
    value: &Value,
) -> Result<()> {
    let valid = match kind {
        Kind::Group => workspace::validate_group(value),
        Kind::List => workspace::validate_list(value),
        Kind::Task => workspace::validate_task(value),
    };
    if !valid || value["id"] != id {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_record",
        ));
    }
    if serde_json::to_vec(value)
        .expect("serializable record")
        .len()
        > protocol::RECORD_LIMIT
    {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "record_too_large",
        ));
    }
    let parent = match kind {
        Kind::Group => None,
        Kind::List => value["groupId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(|id| (Kind::Group, id)),
        Kind::Task => value["listId"]
            .as_str()
            .filter(|id| *id != "inbox")
            .map(|id| (Kind::List, id)),
    };
    if access
        .list_id
        .as_ref()
        .is_some_and(|list| kind != Kind::Task || value["listId"] != *list)
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden"));
    }
    if let Some((kind, id)) = parent
        && repository::record(db, access.owner, kind, id)
            .await?
            .is_none()
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_reference",
        ));
    }
    Ok(())
}

fn patch(kind: Kind, before: &Value, fields: Map<String, Value>) -> Result<Value> {
    let allowed: &[&str] = match kind {
        Kind::Group => &["name"],
        Kind::List => &["name", "groupId", "sort"],
        Kind::Task => &[
            "title",
            "listId",
            "due",
            "selectedDate",
            "repeat",
            "priority",
            "notes",
            "steps",
            "reminder",
            "reminderDelivered",
            "reminderDismissed",
            "completedAt",
            "anchorDay",
        ],
    };
    if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(ApiError::invalid());
    }
    if kind == Kind::Task
        && fields
            .get("completedAt")
            .is_some_and(|time| *time != before["completedAt"])
    {
        let completing = !fields["completedAt"].is_null();
        let repeating = before["repeat"]
            .as_str()
            .is_some_and(|rule| !rule.is_empty());
        if fields.contains_key("repeat")
            || !before["successorId"].is_null()
            || (completing && repeating)
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_recurrence",
            ));
        }
    }
    let mut result = before.clone();
    for (key, mut value) in fields {
        if key == "steps"
            && let Some(steps) = value.as_array_mut()
        {
            let old: std::collections::HashMap<_, _> = before["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|step| Some((step["id"].as_str()?, step.as_object()?)))
                .collect();
            for step in steps {
                let previous = step["id"].as_str().and_then(|id| old.get(id));
                if let Some(fields) = step.as_object_mut() {
                    if fields
                        .keys()
                        .any(|name| !["id", "title", "done"].contains(&name.as_str()))
                    {
                        return Err(ApiError::invalid());
                    }
                    if let Some(previous) = previous {
                        for (name, value) in *previous {
                            fields.entry(name.clone()).or_insert_with(|| value.clone());
                        }
                    }
                }
            }
        }
        if value.is_null()
            && result.get(&key).is_none()
            && ["completedAt", "reminder", "anchorDay"].contains(&key.as_str())
        {
            continue;
        }
        result[&key] = value;
    }
    Ok(result)
}

pub(super) async fn insertion(
    db: &mut PgConnection,
    access: &Access,
    kind: Kind,
    anchor: &Anchor,
) -> Result<i64> {
    let table = kind.table();
    let base = if let Anchor::After(id) = anchor {
        if !workspace::valid_id(id) {
            return Err(ApiError::invalid());
        }
        let record = repository::record(db, access.owner, kind, id)
            .await?
            .ok_or_else(ApiError::structural)?;
        visible(access, kind, &record).map_err(|_| ApiError::structural())?;
        Some(record.position)
    } else {
        None
    };
    let bound = match anchor {
        Anchor::End if access.list_id.is_some() => {
            telemetry::client(
                "db.order.last",
                sqlx::query_scalar(
                    "SELECT max(position) FROM workspace_tasks WHERE owner_id=$1 AND list_id=$2",
                )
                .bind(access.owner)
                .bind(&access.list_id)
                .fetch_one(&mut *db),
            )
            .await?
        }
        Anchor::Beginning if access.list_id.is_some() => {
            let first: Option<i64> = telemetry::client(
                "db.order.first",
                sqlx::query_scalar(
                    "SELECT min(position) FROM workspace_tasks WHERE owner_id=$1 AND list_id=$2",
                )
                .bind(access.owner)
                .bind(&access.list_id)
                .fetch_one(&mut *db),
            )
            .await?;
            if let Some(first) = first {
                let previous: Option<i64> = telemetry::client("db.order.previous", sqlx::query_scalar(
                    "SELECT max(position) FROM workspace_tasks WHERE owner_id=$1 AND position<$2",
                )
                .bind(access.owner)
                .bind(first)
                .fetch_one(&mut *db))
                .await?;
                return reserve(db, access.owner, kind, previous, Some(first)).await;
            }
            None
        }
        _ => base,
    };
    if let Some(bound) = bound {
        let sql = format!("SELECT min(position) FROM {table} WHERE owner_id=$1 AND position>$2");
        let next = telemetry::client(
            "db.order.next",
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(access.owner)
                .bind(bound)
                .fetch_one(&mut *db),
        )
        .await?;
        return reserve(db, access.owner, kind, Some(bound), next).await;
    }
    let aggregate = if matches!(anchor, Anchor::Beginning) {
        "min"
    } else {
        "max"
    };
    let sql = format!("SELECT {aggregate}(position) FROM {table} WHERE owner_id=$1");
    let edge = telemetry::client(
        "db.order.edge",
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(access.owner)
            .fetch_one(&mut *db),
    )
    .await?;
    if matches!(anchor, Anchor::Beginning) {
        reserve(db, access.owner, kind, None, edge).await
    } else {
        reserve(db, access.owner, kind, edge, None).await
    }
}

fn between(left: Option<i64>, right: Option<i64>) -> Result<i64> {
    match (left, right) {
        (None, None) => Some(1024),
        (Some(left), None) => left.checked_add(1024).or_else(|| left.checked_add(1)),
        (None, Some(right)) => right.checked_sub(1024).or_else(|| right.checked_sub(1)),
        (Some(left), Some(right)) => {
            let difference = i128::from(right) - i128::from(left);
            (difference > 1).then(|| (i128::from(left) + difference / 2) as i64)
        }
    }
    .ok_or_else(ApiError::structural)
}

async fn reserve(
    db: &mut PgConnection,
    owner: i64,
    kind: Kind,
    left: Option<i64>,
    right: Option<i64>,
) -> Result<i64> {
    if let Ok(position) = between(left, right) {
        return Ok(position);
    }
    // Use adjacent slots first. Expand the window only when it still has no spare position.
    // At the high integer boundary apply the same operation in the reverse direction.
    let forward = right.is_some();
    let edge = right.or(left).expect("an exhausted gap has a bound");
    let fixed = if forward {
        left.map(i128::from).unwrap_or(i128::from(i64::MIN) - 1)
    } else {
        -i128::from(i64::MAX) - 1
    };
    let upper_bound = if forward {
        i128::from(i64::MAX) + 1
    } else {
        -i128::from(i64::MIN) + 1
    };
    let (operator, order) = if forward {
        (">=", "ASC")
    } else {
        ("<=", "DESC")
    };
    let sql = format!(
        "SELECT id,version,position,value FROM {} WHERE owner_id=$1 AND position{operator}$2
        ORDER BY position {order} LIMIT $3",
        kind.table()
    );
    let mut capacity = 32_i64;
    loop {
        let mut records: Vec<Record> = telemetry::fetch(
            "db.order.window",
            sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(owner)
                .bind(edge)
                .bind(capacity + 1)
                .fetch_all(&mut *db),
        )
        .await?;
        let upper = if records.len() as i64 > capacity {
            let next = records.pop().expect("next slot").position;
            if forward {
                i128::from(next)
            } else {
                -i128::from(next)
            }
        } else {
            upper_bound
        };
        let spacing = ((upper - fixed) / (records.len() as i128 + 2)).min(1024);
        if spacing > 0 {
            let version: i64 = telemetry::client(
                "db.order.revision",
                sqlx::query_scalar("SELECT revision+1 FROM account_workspaces WHERE account_id=$1")
                    .bind(owner)
                    .fetch_one(&mut *db),
            )
            .await?;
            let position = |offset: i128| {
                let coordinate = fixed + offset * spacing;
                // Spacing leaves every position strictly inside the window.
                i64::try_from(if forward { coordinate } else { -coordinate })
                    .expect("position within insertion bounds")
            };
            telemetry::bulk("sync.rebalance", records.len(), async {
                for (index, record) in records.into_iter().enumerate() {
                    let slot = position(index as i128 + 2);
                    if record.position != slot {
                        repository::persist(
                            db,
                            owner,
                            kind,
                            &record.id,
                            version,
                            Some(&record),
                            Some((&record.value, slot)),
                        )
                        .await?;
                    }
                }
                Ok::<_, ApiError>(())
            })
            .await?;
            return Ok(position(1));
        }
        capacity = capacity.checked_mul(2).ok_or_else(ApiError::structural)?;
    }
}

pub(super) fn affected(kind: Kind, id: &str, version: i64, presence: Presence) -> Value {
    json!({"kind":kind,"id":id,"version":version.to_string(),"deleted":presence == Presence::Deleted})
}

pub(super) fn acknowledgment(
    mutation: Uuid,
    through: i64,
    affected: Vec<Value>,
    tag: Option<i64>,
    status: StatusCode,
) -> Effect {
    let count = affected.len();
    let mut response = json!({"mutationId":mutation,"committedThrough":through.to_string(),
        "affected":affected.into_iter().take(32).collect::<Vec<_>>()});
    if count > 32 {
        response["affectedCount"] = json!(count);
        response["moreAffected"] = json!(true);
    }
    Effect {
        changed: count,
        response,
        tag: tag.map(protocol::etag),
        status,
        staging_upload: None,
    }
}

async fn apply_item(
    db: &mut PgConnection,
    access: &Access,
    kind: Kind,
    id: &str,
    action: ItemAction,
    mutation: Uuid,
) -> Result<Effect> {
    let status = if matches!(&action, ItemAction::Create(_)) {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    let (before, after) = match action {
        ItemAction::Create(input) => {
            if kind == Kind::Task && !input.value["successorId"].is_null() {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_recurrence",
                ));
            }
            telemetry::internal(
                "sync.validate",
                validate(db, access, kind, id, &input.value),
            )
            .await?;
            telemetry::internal("sync.check_available", available(db, access, kind, id)).await?;
            let position = insertion(db, access, kind, &input.after_id).await?;
            (None, Some((input.value, position)))
        }
        ItemAction::Patch(fields, expected) => {
            let before = telemetry::internal(
                "sync.check_item",
                checked_record(db, access, kind, id, expected),
            )
            .await?;
            telemetry::action(super::activity::edit(kind, &fields, &before.value));
            let value = telemetry::internal("sync.validate", async {
                let value = patch(kind, &before.value, fields)?;
                validate(db, access, kind, id, &value).await?;
                Ok::<_, ApiError>(value)
            })
            .await?;
            if value == before.value {
                let mut unchanged = acknowledgment(
                    mutation,
                    access.through,
                    vec![affected(kind, id, before.version, Presence::Present)],
                    Some(before.version),
                    status,
                );
                unchanged.changed = 0;
                return Ok(unchanged);
            }
            let position = before.position;
            (Some(before), Some((value, position)))
        }
        ItemAction::Delete(expected) => (
            Some(
                telemetry::internal(
                    "sync.check_item",
                    checked_record(db, access, kind, id, expected),
                )
                .await?,
            ),
            None,
        ),
    };
    let version = repository::bump_head(db, access.owner).await?;
    telemetry::internal(
        "sync.persist",
        repository::persist(
            db,
            access.owner,
            kind,
            id,
            version,
            before.as_ref(),
            after.as_ref().map(|(value, position)| (value, *position)),
        ),
    )
    .await?;
    Ok(acknowledgment(
        mutation,
        version,
        vec![affected(kind, id, version, Presence::from(after.is_none()))],
        Some(version),
        status,
    ))
}

#[cfg(test)]
mod tests;
