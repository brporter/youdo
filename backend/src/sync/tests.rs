use super::*;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use std::sync::Arc;
use tower::ServiceExt;

const TOKEN: &str = "UVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVE";
const GEN: &str = "0619fc95-e7dc-4353-b69d-8ffdf2e1a77a";
const KEY: &str = "18cdb7dc-6148-48aa-adb1-35a22f2f6e50";

async fn seed(pool: &PgPool, document: &Value, revision: i64) -> i64 {
    let account: i64 = sqlx::query_scalar("INSERT INTO accounts(provider,issuer,subject) VALUES('google','sync-test',gen_random_uuid()::text) RETURNING id")
        .fetch_one(pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO account_workspaces(account_id,revision,floor_revision,generation) VALUES($1,$2,$2,$3::uuid)")
        .bind(account).bind(revision).bind(GEN).execute(&mut *tx).await.unwrap();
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
            .bind(account)
            .bind(revision)
            .bind(&document[kind.collection()])
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO workspace_changes(owner_id,kind,id,revision,deleted)
                SELECT $1,$2,value->>'id',$3,false FROM jsonb_array_elements($4)",
        )
        .bind(account)
        .bind(kind.name())
        .bind(revision)
        .bind(&document[kind.collection()])
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO list_changes(owner_id,list_id,task_id,revision,removed)
            SELECT owner_id,list_id,id,$2,false FROM workspace_tasks WHERE owner_id=$1 AND list_id IS NOT NULL")
            .bind(account).bind(revision).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO order_scopes(owner_id,kind,scope_id,section,version)
            SELECT $1,kind,scope,section,$2 FROM (
                SELECT 'group' AS kind,'' AS scope,'all' AS section FROM workspace_groups WHERE owner_id=$1
                UNION SELECT 'list',COALESCE(group_id,''),'all' FROM workspace_lists WHERE owner_id=$1
                UNION SELECT 'task',COALESCE(list_id,'inbox'),CASE WHEN completed THEN 'done' ELSE 'open' END
                    FROM workspace_tasks WHERE owner_id=$1
            ) scopes").bind(account).bind(revision).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    account
}

fn assert_replay(
    mut original: (StatusCode, HeaderMap, Vec<u8>),
    mut replay: (StatusCode, HeaderMap, Vec<u8>),
) {
    let first = original.1.remove("x-request-id").unwrap();
    let second = replay.1.remove("x-request-id").unwrap();
    assert_ne!(first, second);
    assert_eq!(original, replay);
}

async fn session(pool: &PgPool, account: i64) {
    sqlx::query("INSERT INTO native_sessions VALUES($1,$2,now()+interval '1 hour')")
        .bind(auth::digest(TOKEN).as_slice())
        .bind(account)
        .execute(pool)
        .await
        .unwrap();
}

fn task(id: &str, list: &str) -> Value {
    json!({"id":id,"title":"Buy coffee","listId":list,"due":"","selectedDate":"",
        "repeat":"","priority":false,"notes":"","steps":[],"reminder":null,"reminderDelivered":false,"completedAt":null})
}

fn app(pool: PgPool) -> Router {
    crate::app_router(test_auth(pool), ".", crate::SiteOptions::default())
}

fn test_auth(pool: PgPool) -> Auth {
    Auth {
        pool,
        origin: "https://youdo.example".into(),
        base_path: String::new(),
        development_login: false,
        providers: Arc::new(Vec::new()),
    }
}

async fn request(
    app: &Router,
    actor: i64,
    method: &str,
    path: &str,
    key: &str,
    version: &str,
    body: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("x-youdo-account", actor.to_string())
        .header("content-type", "application/json");
    if !key.is_empty() {
        req = req
            .header("idempotency-key", key)
            .header("x-youdo-generation", GEN);
    }
    if !version.is_empty() {
        req = req.header(
            if method == "PUT" {
                "if-none-match"
            } else {
                "if-match"
            },
            version,
        );
    }
    let response = app
        .clone()
        .oneshot(req.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    (
        parts.status,
        parts.headers,
        to_bytes(body, 4_000_000).await.unwrap().to_vec(),
    )
}

fn json_body(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[test]
fn strict_versions_and_json() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/sync-v2/completion.json"
    ))
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::IF_MATCH,
        fixture["precondition"].as_str().unwrap().parse().unwrap(),
    );
    assert_eq!(protocol::if_match(&headers).unwrap(), 42);
    for bad in fixture["rejectedPreconditions"].as_array().unwrap() {
        headers.insert(header::IF_MATCH, bad.as_str().unwrap().parse().unwrap());
        assert_eq!(
            protocol::if_match(&headers).unwrap_err().status,
            StatusCode::BAD_REQUEST
        );
    }
    headers.append(header::IF_MATCH, "\"42\"".parse().unwrap());
    assert!(protocol::if_match(&headers).is_err());
    for invalid in [
        br#"{"completedAt":null,"completedAt":1}"#.as_slice(),
        br#"{"steps":[{"id":"x","id":"y"}]}"#,
    ] {
        assert!(protocol::parse(invalid).is_err());
    }
    assert_eq!(
        protocol::parse(br#"{"completedAt":null}"#).unwrap(),
        fixture["reopen"]
    );
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn replay_and_missed_changes(pool: PgPool) {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/sync-v2/completion.json"
    ))
    .unwrap();
    let mut tasks: Vec<_> = (0..10_000)
        .map(|i| task(&format!("t{i}"), &format!("l{}", i / 100)))
        .collect();
    tasks[7]["extension"] = json!({"keep":true});
    let doc = json!({"groups":[{"id":"g2","name":"Old"}],"lists":
        (0..100).map(|i| json!({"id":format!("l{i}"),"name":format!("List {i}"),"sort":"manual","groupId":""})).collect::<Vec<_>>(),
        "tasks":tasks});
    let actor = seed(&pool, &doc, 105).await;
    session(&pool, actor).await;
    let (app, trace) = telemetry::trace_app(test_auth(pool.clone()));
    sqlx::query("UPDATE workspace_tasks SET version=42 WHERE owner_id=$1 AND id='t7'")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();

    let first = request(&app, actor, "GET", "/api/v2/snapshot", "", "", "").await;
    assert_eq!(
        first.0,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&first.2)
    );
    let mut page = json_body(&first.2);
    let read_id = page["readId"].clone();
    let first_token = page["nextPage"].as_str().unwrap().to_owned();
    assert_eq!(
        request(&app, actor, "GET", "/api/v2/pages/short", "", "", "")
            .await
            .0,
        StatusCode::GONE
    );

    let mut count = page["changes"].as_array().unwrap().len();
    let mut index = 0;
    while let Some(token) = page["nextPage"].as_str() {
        assert!(page["cursor"].is_null());
        let route = format!("/api/v2/pages/{token}");
        let next = request(&app, actor, "GET", &route, "", "", "").await;
        assert_eq!(next.0, StatusCode::OK);
        if index == 0 {
            assert_eq!(
                next.2,
                request(&app, actor, "GET", &route, "", "", "").await.2
            );
        }
        page = json_body(&next.2);
        index += 1;
        assert_eq!(page["readId"], read_id);
        assert_eq!(page["pageIndex"], index);
        count += page["changes"].as_array().unwrap().len();
    }
    sqlx::query("UPDATE sync_reads SET generation=gen_random_uuid() WHERE id=$1::uuid")
        .bind(read_id.as_str().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let expired = format!("/api/v2/pages/{first_token}");
    assert_eq!(
        request(&app, actor, "GET", &expired, "", "", "").await.0,
        StatusCode::GONE
    );
    for _ in 0..3 {
        sqlx::query(
            "INSERT INTO sync_reads(id,actor_id,owner_id,generation,boundary)
            VALUES(gen_random_uuid(),$1,$1,$2::uuid,105)",
        )
        .bind(actor)
        .bind(GEN)
        .execute(&pool)
        .await
        .unwrap();
    }
    assert_eq!(
        request(&app, actor, "GET", "/api/v2/snapshot", "", "", "")
            .await
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(count, 10101);
    let route = format!(
        "/api/v2/changes?cursor={}",
        page["cursor"].as_str().unwrap()
    );
    let (status, _, empty) = request(&app, actor, "GET", &route, "", "", "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(empty.len() < 1024);
    assert_eq!(json_body(&empty)["changes"], json!([]));

    let deletion = "11111111-1111-4111-8111-111111111111";
    assert_eq!(
        request(
            &app,
            actor,
            "DELETE",
            "/api/v2/tasks/t4",
            deletion,
            "\"105\"",
            ""
        )
        .await
        .0,
        StatusCode::OK
    );
    let rename = "22222222-2222-4222-8222-222222222222";
    assert_eq!(
        request(
            &app,
            actor,
            "PATCH",
            "/api/v2/groups/g2",
            rename,
            "\"105\"",
            r#"{"name":"Errands"}"#
        )
        .await
        .0,
        StatusCode::OK
    );
    let body = fixture["patch"].to_string();
    let completed = request(
        &app,
        actor,
        "PATCH",
        "/api/v2/tasks/t7",
        KEY,
        "\"42\"",
        &body,
    )
    .await;
    assert_eq!(completed.0, StatusCode::OK);
    assert_eq!(completed.1[header::ETAG], "\"108\"");
    assert_eq!(completed.1[header::CACHE_CONTROL], "no-store");
    assert!(body.len() < 100 && completed.2.len() < 1024);
    assert_eq!(json_body(&completed.2), fixture["acknowledgment"]);
    let replay = request(
        &app,
        actor,
        "PATCH",
        "/api/v2/tasks/t7",
        KEY,
        "\"42\"",
        &body,
    )
    .await;
    assert_replay(completed, replay);
    assert_eq!(
        request(
            &app,
            actor,
            "PATCH",
            "/api/v2/tasks/t7",
            KEY,
            "\"42\"",
            r#"{"completedAt":1}"#
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let delta = request(&app, actor, "GET", &route, "", "", "").await;
    assert_eq!(delta.0, StatusCode::OK);
    assert!(delta.2.len() < 4096);
    let delta = json_body(&delta.2);
    assert_eq!(delta["through"], "108");
    assert_eq!(delta["changes"].as_array().unwrap().len(), 3);
    assert_eq!(
        delta["changes"][0],
        json!({"kind":"task","id":"t4","deleted":true,"version":"106"})
    );
    assert_eq!(delta["changes"][1]["value"]["name"], "Errands");
    assert_eq!(
        delta["changes"][2]["value"]["extension"],
        json!({"keep":true})
    );
    let writes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workspace_tasks WHERE owner_id=$1 AND version=108",
    )
    .bind(actor)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(writes, 1);
    trace(
        "GET /api/v2/snapshot",
        &[
            "db.sync.snapshot_batch",
            "sync.assemble_page",
            "sync.serialize_page",
        ],
    );
    trace("GET /api/v2/pages/{token}", &["db.sync.page"]);
    trace("GET /api/v2/changes", &["db.sync.workspace_delta"]);
    trace(
        "PATCH /api/v2/tasks/{id}",
        &[
            "db.item.read",
            "db.item.upsert",
            "db.workspace.index_change",
            "db.list.index_change",
        ],
    );
    assert!(operate(&pool, "documents").await.is_err());
}

fn group(id: &str) -> Value {
    json!({"id":id,"name":id})
}
fn list(id: &str, group_id: &str) -> Value {
    json!({"id":id,"name":id,"groupId":group_id,"sort":"manual"})
}
fn doc(groups: Vec<Value>, lists: Vec<Value>, tasks: Vec<Value>) -> Value {
    json!({"groups":groups,"lists":lists,"tasks":tasks})
}

struct Client {
    app: Router,
    actor: i64,
}

impl Client {
    async fn rows(pool: &PgPool, document: Value, revision: i64) -> Self {
        let actor = seed(pool, &document, revision).await;
        session(pool, actor).await;
        Self {
            app: app(pool.clone()),
            actor,
        }
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        precondition: &str,
        body: &Value,
        status: u16,
    ) -> Value {
        let key = read::uuid().unwrap().to_string();
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let (actual, _, payload) = request(
            &self.app,
            self.actor,
            method,
            path,
            &key,
            precondition,
            &body,
        )
        .await;
        assert_eq!(
            actual.as_u16(),
            status,
            "{method} {path} {body}: {}",
            String::from_utf8_lossy(&payload)
        );
        serde_json::from_slice(&payload).unwrap_or(Value::Null)
    }

    async fn command(&self, body: Value, status: u16) -> Value {
        self.send("POST", "/api/v2/commands", "", &body, status)
            .await
    }

    async fn get(&self, path: &str, status: u16) -> Value {
        self.send("GET", path, "", &Value::Null, status).await
    }

    async fn version(&self, kind: &str, id: &str) -> String {
        self.get(&format!("/api/v2/{kind}/{id}"), 200).await["version"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn custom(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: impl Into<Body>,
    ) -> Response {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("x-youdo-account", self.actor.to_string());
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        self.app
            .clone()
            .oneshot(req.body(body.into()).unwrap())
            .await
            .unwrap()
    }
}

mod commands_test;
mod concurrency;
mod dates;
mod imports;
mod maintenance;
mod notifications;
mod sharing;
