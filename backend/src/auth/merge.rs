use super::*;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::{HashMap, HashSet};

type Mapping = HashMap<String, String>;

fn remap(items: &mut [Value], field: &str, ids: &Mapping) {
    for item in items {
        if let Some(new) = item[field].as_str().and_then(|key| ids.get(key)) {
            item[field] = json!(new);
        }
    }
}

// Exact copies can share an ID only if their parent and access also match.
// Keep recurrence chains intact when either copy has a successor.
fn collisions(
    left: &[Value],
    right: &mut Vec<Value>,
    shared: &HashSet<&str>,
) -> ResultStatus<Mapping> {
    let taken: HashMap<_, _> = left
        .iter()
        .map(|item| (item["id"].as_str().unwrap(), item))
        .collect();
    right.retain(|item| {
        let key = item["id"].as_str().unwrap();
        shared.contains(key) || !item["successorId"].is_null() || taken.get(key) != Some(&item)
    });
    let mut ids = Mapping::new();
    for key in right.iter().filter_map(|item| item["id"].as_str()) {
        if taken.contains_key(key) {
            ids.insert(key.to_owned(), new_session()?);
        }
    }
    Ok(ids)
}

// A shared list with the same ID may have different readers. Keep both trees.
fn combine(left: &mut Value, mut right: Value, shared: &HashSet<&str>) -> ResultStatus<Mapping> {
    if !crate::workspace::validate(left) || !crate::workspace::validate(&right) {
        return Err(StatusCode::CONFLICT);
    }
    let private = HashSet::new();
    let mut lists = Mapping::new();
    for kind in ["groups", "lists", "tasks"] {
        let dest = left[kind].as_array_mut().ok_or(StatusCode::CONFLICT)?;
        let items = right[kind].as_array_mut().ok_or(StatusCode::CONFLICT)?;
        let ids = collisions(dest, items, if kind == "lists" { shared } else { &private })?;
        remap(items, "id", &ids);
        if kind == "tasks" {
            remap(items, "successorId", &ids);
        }
        dest.append(items);
        if kind == "groups" {
            remap(
                right["lists"].as_array_mut().ok_or(StatusCode::CONFLICT)?,
                "groupId",
                &ids,
            );
        } else if kind == "lists" {
            remap(
                right["tasks"].as_array_mut().ok_or(StatusCode::CONFLICT)?,
                "listId",
                &ids,
            );
            lists = ids;
        }
    }
    if serde_json::to_vec(left).unwrap().len() > crate::WORKSPACE_LIMIT {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }

    Ok(lists)
}

async fn document(db: &mut PgConnection, id: i64) -> ResultStatus<Value> {
    if crate::sync::legacy_mode(db, true).await? {
        return crate::sync::assemble(db, id).await;
    }
    sqlx::query_scalar("SELECT document FROM account_workspaces WHERE account_id=$1")
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(unavailable)
}

pub(super) async fn review(
    db: &mut PgConnection,
    keep: i64,
    source: Option<i64>,
    version: Option<&str>,
) -> ResultStatus<Value> {
    let mut ids = vec![keep];
    ids.extend(source);
    let snapshot: Value = sqlx::query_scalar::<_, Option<Value>>("SELECT link_snapshot($1)")
        .bind(&ids)
        .fetch_one(&mut *db)
        .await
        .map_err(unavailable)?
        .ok_or(StatusCode::CONFLICT)?;
    let hash = URL_SAFE_NO_PAD.encode(digest(snapshot.to_string()));
    let mut workspaces = Vec::new();
    for id in ids {
        let doc = document(db, id).await?;
        let count = |key: &str| doc[key].as_array().map_or(0, Vec::len);
        let shares = snapshot["shares"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["owner_id"] == id || s["recipient_id"] == id)
            .count();
        workspaces.push(json!({"lists":count("lists"),"tasks":count("tasks"),"shares":shares}));
    }
    let methods: Vec<_> = snapshot["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item[1])
        .collect();
    let preview = json!({"version":hash,"workspaces":workspaces,"methods":methods});
    let Some(expected) = version else {
        return Ok(preview);
    };
    if hash != expected {
        return Err(StatusCode::CONFLICT);
    }
    let Some(source) = source else {
        return Ok(preview);
    };
    let mut left = document(db, keep).await?;
    let shared = snapshot["shares"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["list_id"].as_str())
        .collect();
    let lists = combine(&mut left, document(db, source).await?, &shared)?;
    if crate::sync::legacy_mode(db, true).await? {
        crate::sync::replace(db, keep, &left, false).await?;
    } else {
        sqlx::query(
            "UPDATE account_workspaces SET document=$2,revision=revision+1 WHERE account_id=$1",
        )
        .bind(keep)
        .bind(left)
        .execute(&mut *db)
        .await
        .map_err(unavailable)?;
    }
    sqlx::query("SELECT finish_account_merge($1,$2,$3)")
        .bind(keep)
        .bind(source)
        .bind(json!(lists))
        .execute(db)
        .await
        .map_err(unavailable)?;
    Ok(preview)
}

#[cfg(test)]
mod tests;
