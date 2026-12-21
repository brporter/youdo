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
    sqlx::query("INSERT INTO account_workspaces(account_id,revision,document,generation) VALUES($1,$2,$3,$4::uuid)")
        .bind(account).bind(revision).bind(document).bind(GEN).execute(pool).await.unwrap();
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
    crate::app_router(test_auth(pool, None), ".", crate::SiteOptions::default())
}

fn test_auth(pool: PgPool, legacy_key: Option<[u8; 32]>) -> Auth {
    Auth {
        pool,
        origin: "https://youdo.example".into(),
        base_path: String::new(),
        development_login: false,
        legacy_key,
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
fn parses_strong_versions_and_rejects_duplicate_json_keys() {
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
async fn completion_replay_and_missed_changes(pool: PgPool) {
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
    let (app, trace) = telemetry::trace_app(test_auth(pool.clone(), None));
    assert_eq!(
        request(&app, actor, "GET", "/api/v2/snapshot", "", "", "")
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    operate(&pool, "maintenance").await.unwrap();
    operate(&pool, "dry-run").await.unwrap();
    operate(&pool, "convert").await.unwrap();
    operate(&pool, "verify").await.unwrap();
    operate(&pool, "rows").await.unwrap();
    sqlx::query("UPDATE workspace_tasks SET version=42 WHERE owner_id=$1 AND id='t7'")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();

    let caps = request(&app, actor, "GET", "/api/v2/capabilities", "", "", "").await;
    assert_eq!(caps.0, StatusCode::OK);
    trace("GET /api/v2/capabilities", &["db.acquire", "db.sync.mode"]);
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
    assert_eq!(
        request(&app, actor, "GET", "/api/workspace", "", "", "")
            .await
            .0,
        StatusCode::OK
    );
    let stale =
        json!({"baseRevision":107,"workspace":{"groups":[],"lists":[],"tasks":[]}}).to_string();
    assert_eq!(
        request(&app, actor, "PUT", "/api/workspace", "", "", &stale)
            .await
            .0,
        StatusCode::CONFLICT
    );
    operate(&pool, "maintenance").await.unwrap();
    assert!(operate(&pool, "documents").await.is_err());
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn share_projection_order_and_revocation(pool: PgPool) {
    let mut original = task("A3", "work");
    original["successorId"] = json!("private");
    let mut done = task("A-done", "work");
    done["completedAt"] = json!(1);
    let owner = seed(&pool, &json!({
        "groups":[],
        "lists":[{"id":"work","name":"Work","sort":"manual","groupId":""},{"id":"home","name":"Home","sort":"manual","groupId":""}],
        "tasks":[task("A1","work"),task("private","home"),task("A2","work"),done,original]
    }), 9).await;
    let recipient = seed(&pool, &json!({"tasks":[],"lists":[],"groups":[]}), 0).await;
    session(&pool, recipient).await;
    let grant: i64 = sqlx::query_scalar(
        "INSERT INTO list_shares(owner_id,list_id,email,recipient_id,expires_at)
        VALUES($1,'work','recipient@example.invalid',$2,now()+interval '1 day') RETURNING id",
    )
    .bind(owner)
    .bind(recipient)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (router, trace) = telemetry::trace_app(test_auth(pool.clone(), None));
    operate(&pool, "maintenance").await.unwrap();
    operate(&pool, "convert").await.unwrap();
    operate(&pool, "rows").await.unwrap();
    let grant_path = format!("/api/v2/shares/{grant}");
    let snapshot = request(
        &router,
        recipient,
        "GET",
        &format!("{grant_path}/snapshot"),
        "",
        "",
        "",
    )
    .await;
    assert_eq!(snapshot.0, StatusCode::OK);
    let before = json_body(&snapshot.2);
    assert_eq!(before["changes"].as_array().unwrap().len(), 4);
    assert!(before["changes"][3]["value"]["successorId"].is_null());
    let catalog = request(&router, recipient, "GET", "/api/v2/shares", "", "", "").await;
    assert_eq!(json_body(&catalog.2)[0]["name"], "Work");
    let command = json!({"type":"moveBefore","kind":"task","id":"A3","beforeId":"A1",
        "expectedVersion":"9","orderVersion":"9","listId":"work","section":"open"});
    let moved = request(
        &router,
        recipient,
        "POST",
        &format!("{grant_path}/commands"),
        KEY,
        "",
        &command.to_string(),
    )
    .await;
    assert_eq!(
        moved.0,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&moved.2)
    );
    let actual: Vec<String> =
        sqlx::query_scalar("SELECT id FROM workspace_tasks WHERE owner_id=$1 ORDER BY position")
            .bind(owner)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(actual, ["A3", "private", "A1", "A-done", "A2"]);
    let route = format!(
        "{grant_path}/changes?cursor={}",
        before["cursor"].as_str().unwrap()
    );
    let changes = request(&router, recipient, "GET", &route, "", "", "").await;
    assert_eq!(changes.0, StatusCode::OK);
    assert_eq!(
        json_body(&changes.2)["changes"].as_array().unwrap().len(),
        3
    );
    assert_eq!(
        request(
            &router,
            recipient,
            "GET",
            &format!("{grant_path}/tasks/private"),
            "",
            "",
            ""
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&router, recipient, "GET", "/api/v2/shares", "", "", "")
            .await
            .1[header::ETAG],
        catalog.1[header::ETAG]
    );

    sqlx::query("INSERT INTO sessions VALUES($1,$2,now()+interval '1 hour')")
        .bind(auth::digest(TOKEN).as_slice())
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    let revoke = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/shares/{grant}"))
                .header("cookie", format!("__Host-youdo-session={TOKEN}"))
                .header("origin", "https://youdo.example")
                .header("x-youdo-account", owner.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    trace(
        "POST /api/v2/shares/{share}/commands",
        &["sync.reorder", "sync.persist"],
    );
    trace(
        "GET /api/v2/shares/{share}/snapshot",
        &["db.share.access", "db.sync.snapshot_batch"],
    );
    trace("DELETE /api/shares/{id}", &["db.share.revoke"]);
    assert_eq!(revoke.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        request(
            &router,
            recipient,
            "POST",
            &format!("{grant_path}/commands"),
            KEY,
            "",
            &command.to_string()
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&router, recipient, "GET", &route, "", "", "")
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn staged_import_is_atomic_and_legacy_edits_become_deltas(pool: PgPool) {
    let owner = seed(&pool, &json!({
        "lists":[{"id":"work","name":"Work","sort":"manual","groupId":""}],"tasks":[],"groups":[]
    }), 0).await;
    session(&pool, owner).await;
    let (router, trace) = telemetry::trace_app(test_auth(pool.clone(), None));
    operate(&pool, "maintenance").await.unwrap();
    operate(&pool, "convert").await.unwrap();
    operate(&pool, "rows").await.unwrap();
    let snapshot = request(&router, owner, "GET", "/api/v2/snapshot", "", "", "").await;
    let route = format!(
        "/api/v2/changes?cursor={}",
        json_body(&snapshot.2)["cursor"].as_str().unwrap()
    );
    let document = json!({"tasks":[task("t7", "work")],"groups":[],"lists":[]}).to_string();
    let digest: String = auth::digest(&document)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let manifest = json!({"operation":"mergeBackup","transferId":KEY,"expectedHead":"0","bytes":document.len(),
        "parts":[{"index":0,"bytes":document.len(),"sha256":digest}],"counts":{"groups":0,"lists":0,"tasks":1}});
    let upload = request(
        &router,
        owner,
        "POST",
        "/api/v2/uploads",
        KEY,
        "",
        &manifest.to_string(),
    )
    .await;
    assert_eq!(upload.0, StatusCode::CREATED);
    let upload = json_body(&upload.2);
    let id = upload["uploadId"].as_str().unwrap();
    let part = format!("/api/v2/uploads/{id}/parts/0");
    let commit = format!("/api/v2/uploads/{id}/commit");
    let commit_key = "11111111-1111-4111-8111-111111111111";
    assert_eq!(
        request(&router, owner, "POST", &commit, commit_key, "", "{}")
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(&router, owner, "GET", "/api/v2/tasks/t7", "", "", "")
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let part_key = "22222222-2222-4222-8222-222222222222";
    for input in ["{}", &document, &document] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(&part)
                    .header("authorization", format!("Bearer {TOKEN}"))
                    .header("x-youdo-account", owner.to_string())
                    .header("content-type", "application/octet-stream")
                    .header("x-youdo-generation", GEN)
                    .header("idempotency-key", part_key)
                    .body(Body::from(input.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            if input == document {
                StatusCode::OK
            } else {
                StatusCode::CONFLICT
            }
        );
    }
    let committed = request(&router, owner, "POST", &commit, commit_key, "", "{}").await;
    assert_eq!(committed.0, StatusCode::OK);
    trace("POST /api/v2/uploads", &["db.upload.create"]);
    trace(
        "PUT /api/v2/uploads/{upload}/parts/{index}",
        &["upload.digest", "db.upload.store_part"],
    );
    trace(
        "POST /api/v2/uploads/{upload}/commit",
        &["upload.merge", "sync.replace", "workspace.diff"],
    );
    assert_replay(
        committed,
        request(&router, owner, "POST", &commit, commit_key, "", "{}").await,
    );
    let legacy = request(&router, owner, "GET", "/api/workspace", "", "", "").await;
    let mut workspace = json_body(&legacy.2)["workspace"].clone();
    workspace["tasks"][0]["title"] = json!("Updated in v1");
    let saved = request(
        &router,
        owner,
        "PUT",
        "/api/workspace",
        "",
        "",
        &json!({"baseRevision":1,"workspace":workspace}).to_string(),
    )
    .await;
    assert_eq!(saved.0, StatusCode::OK);
    let delta = request(&router, owner, "GET", &route, "", "", "").await;
    assert_eq!(delta.0, StatusCode::OK);
    let document = json_body(&delta.2);
    assert_eq!(document["through"], "2");
    assert_eq!(document["changes"][0]["value"]["title"], "Updated in v1");
}

#[test]
fn recurring_calendar_clamps_months_and_shifts_reminders_across_dst() {
    let mut original = task("t7", "work");
    original["repeat"] = json!("monthly");
    original["due"] = json!("2024-01-31");
    original["reminder"] = json!(1706700600000_i64);
    let next = super::recurrence::successor(&original, "t8", 1706700600000, "America/Chicago")
        .unwrap()
        .unwrap();
    assert_eq!(next["due"], "2024-02-29");
    assert_eq!(next["anchorDay"], 31);
    original["repeat"] = json!("daily");
    original["due"] = json!("2024-03-09");
    let before = chrono::DateTime::parse_from_rfc3339("2024-03-09T02:30:00-06:00")
        .unwrap()
        .timestamp_millis();
    original["reminder"] = json!(before);
    let next = super::recurrence::successor(&original, "t8", before, "America/Chicago")
        .unwrap()
        .unwrap();
    let after = chrono::DateTime::parse_from_rfc3339("2024-03-10T03:30:00-05:00")
        .unwrap()
        .timestamp_millis();
    assert_eq!(next["reminder"], after);
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn concurrent_item_versions_recurrence_and_cursor_retention(pool: PgPool) {
    let mut recurring = task("r1", "inbox");
    recurring["repeat"] = json!("monthly");
    recurring["due"] = json!("2024-01-31");
    let owner = seed(
        &pool,
        &json!({"groups":[],"lists":[],"tasks":[task("t1","inbox"),task("t2","inbox"),recurring]}),
        3,
    )
    .await;
    session(&pool, owner).await;
    let (router, trace) = telemetry::trace_app(test_auth(pool.clone(), None));
    operate(&pool, "maintenance").await.unwrap();
    operate(&pool, "convert").await.unwrap();
    operate(&pool, "rows").await.unwrap();
    operate(&pool, "maintenance").await.unwrap();
    operate(&pool, "documents").await.unwrap();
    assert_eq!(
        request(&router, owner, "GET", "/api/workspace", "", "", "")
            .await
            .0,
        StatusCode::OK
    );
    operate(&pool, "maintenance").await.unwrap();
    // The pre-write rollback rotates generations. Reset to a fixed test generation for wire assertions.
    sqlx::query("UPDATE account_workspaces SET generation=$1::uuid WHERE account_id=$2")
        .bind(GEN)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    operate(&pool, "convert").await.unwrap();
    operate(&pool, "rows").await.unwrap();
    let first = request(&router, owner, "GET", "/api/v2/snapshot", "", "", "").await;
    let route = format!(
        "/api/v2/changes?cursor={}",
        json_body(&first.2)["cursor"].as_str().unwrap()
    );
    let key2 = "20000000-0000-4000-8000-000000000001";
    let (left, right) = tokio::join!(
        request(
            &router,
            owner,
            "PATCH",
            "/api/v2/tasks/t1",
            KEY,
            "\"3\"",
            r#"{"title":"One"}"#
        ),
        request(
            &router,
            owner,
            "PATCH",
            "/api/v2/tasks/t2",
            key2,
            "\"3\"",
            r#"{"notes":"Two"}"#
        ),
    );
    assert_eq!([left.0, right.0], [StatusCode::OK; 2]);
    let mut versions = [
        json_body(&left.2)["committedThrough"].clone(),
        json_body(&right.2)["committedThrough"].clone(),
    ];
    versions.sort_by_key(|value| value.as_str().unwrap().parse::<i64>().unwrap());
    assert_eq!(versions, [json!("4"), json!("5")]);
    let command = json!({"type":"completeRecurring","taskId":"r1","expectedVersion":"3",
        "completedAt":1706700600000_i64,"timeZone":"America/Chicago","successorId":"r2"});
    let complete_key = "20000000-0000-4000-8000-000000000002";
    let completed = request(
        &router,
        owner,
        "POST",
        "/api/v2/commands",
        complete_key,
        "",
        &command.to_string(),
    )
    .await;
    assert_eq!(completed.0, StatusCode::OK);
    trace(
        "POST /api/v2/commands",
        &[
            "http.read_body",
            "sync.parse",
            "sync.recurrence",
            "sync.persist",
        ],
    );
    let reopened = json!({"type":"reopenRecurring","taskId":"r1","expectedVersion":"6",
        "successorId":"r2","expectedSuccessorVersion":"6"});
    let reopen_key = "20000000-0000-4000-8000-000000000003";
    assert_eq!(
        request(
            &router,
            owner,
            "POST",
            "/api/v2/commands",
            reopen_key,
            "",
            &reopened.to_string()
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            &router,
            owner,
            "POST",
            "/api/v2/commands",
            reopen_key,
            "",
            &reopened.to_string()
        )
        .await
        .0,
        StatusCode::OK
    );
    sqlx::query("UPDATE workspace_changes SET changed_at=now()-interval '91 days' WHERE owner_id=$1 AND id='r2'")
        .bind(owner).execute(&pool).await.unwrap();

    // A floor beyond the workspace revision fails the update and rolls back the deletion.
    let old_revision: i64 = sqlx::query_scalar("UPDATE workspace_changes SET revision=revision+1000 WHERE owner_id=$1 AND id='r2' RETURNING revision-1000")
        .bind(owner).fetch_one(&pool).await.unwrap();
    assert!(super::cleanup::run(&pool).await.is_err());
    sqlx::query("UPDATE workspace_changes SET revision=$2 WHERE owner_id=$1 AND id='r2'")
        .bind(owner)
        .bind(old_revision)
        .execute(&pool)
        .await
        .unwrap();

    super::cleanup::run(&pool).await.unwrap();
    let expired = request(&router, owner, "GET", &route, "", "", "").await;
    assert_eq!(expired.0, StatusCode::GONE);
    assert_eq!(json_body(&expired.2)["error"]["code"], "cursor_expired");
    let retired = request(
        &router,
        owner,
        "PUT",
        "/api/v2/tasks/r2",
        "20000000-0000-4000-8000-000000000004",
        "*",
        &json!({"value":task("r2","inbox")}).to_string(),
    )
    .await;
    assert_eq!(retired.0, StatusCode::CONFLICT);
    let restore = json!({"type":"restoreTask","deletedVersion":"7","value":task("r2","inbox"),"afterId":"r1"});
    assert_eq!(
        request(
            &router,
            owner,
            "POST",
            "/api/v2/commands",
            "20000000-0000-4000-8000-000000000005",
            "",
            &restore.to_string()
        )
        .await
        .0,
        StatusCode::OK
    );
}

struct Client {
    app: Router,
    actor: i64,
}

impl Client {
    async fn rows(pool: &PgPool, document: Value, revision: i64) -> Self {
        let actor = seed(pool, &document, revision).await;
        session(pool, actor).await;
        operate(pool, "maintenance").await.unwrap();
        operate(pool, "convert").await.unwrap();
        operate(pool, "rows").await.unwrap();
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

fn group(id: &str) -> Value {
    json!({"id":id,"name":id})
}
fn list(id: &str, group_id: &str) -> Value {
    json!({"id":id,"name":id,"groupId":group_id,"sort":"manual"})
}
fn doc(groups: Vec<Value>, lists: Vec<Value>, tasks: Vec<Value>) -> Value {
    json!({"groups":groups,"lists":lists,"tasks":tasks})
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn item_create_validates_references_and_reserves_dense_positions(pool: PgPool) {
    let mut first = task("first", "inbox");
    first["steps"] = json!([{"id":"s1","title":"Original","done":false,"extension":7}]);
    let client = Client::rows(
        &pool,
        doc(
            vec![group("g1")],
            vec![list("l1", "g1")],
            vec![first, task("next", "inbox")],
        ),
        5,
    )
    .await;
    client.get("/api/v2/changes", 400).await;
    client
        .send(
            "POST",
            "/api/v2/commands",
            "",
            &json!({"type":"unknown"}),
            400,
        )
        .await;
    client
        .send(
            "PUT",
            "/api/v2/tasks/new",
            "*",
            &json!({"unexpected":"field"}),
            400,
        )
        .await;
    let invalid_uuid = client
        .custom(
            "PATCH",
            "/api/v2/tasks/first",
            &[
                ("content-type", "application/json"),
                ("idempotency-key", "no-uuid"),
                ("x-youdo-generation", GEN),
                ("if-match", "\"5\""),
            ],
            "{}",
        )
        .await;
    assert_eq!(invalid_uuid.status(), StatusCode::BAD_REQUEST);
    client
        .send(
            "PATCH",
            "/api/v2/tasks/first",
            "\"5\"",
            &json!({"steps":[1]}),
            422,
        )
        .await;
    let headers = [
        ("idempotency-key", KEY),
        ("x-youdo-generation", GEN),
        ("if-match", "\"5\""),
    ];
    assert_eq!(
        client
            .custom("PATCH", "/api/v2/tasks/first", &headers, "{}")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let response = client
        .custom(
            "PATCH",
            "/api/v2/tasks/first",
            &[
                ("content-type", "application/json"),
                ("idempotency-key", KEY),
                ("x-youdo-generation", GEN),
                ("if-match", "\"5\""),
            ],
            "x".repeat(WORKSPACE_LIMIT + 1),
        )
        .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    for (method, url, pre, body, status) in [
        ("GET", "/api/v2/tasks/invalid%20id", "", Value::Null, 400),
        (
            "PATCH",
            "/api/v2/tasks/invalid%20id",
            "\"5\"",
            json!({}),
            400,
        ),
        ("PATCH", "/api/v2/tasks/first", "", json!({}), 428),
        ("PATCH", "/api/v2/tasks/first", "\"5\"", json!([]), 400),
        (
            "PATCH",
            "/api/v2/tasks/first",
            "\"5\"",
            json!({"successorId":"next"}),
            400,
        ),
        (
            "PATCH",
            "/api/v2/tasks/first",
            "\"5\"",
            json!({"steps":[{"id":"s1","secret":7}]}),
            400,
        ),
        (
            "PATCH",
            "/api/v2/tasks/first",
            "\"5\"",
            json!({"title":""}),
            422,
        ),
        (
            "PATCH",
            "/api/v2/tasks/first",
            "\"5\"",
            json!({"listId":"missing"}),
            422,
        ),
        ("PATCH", "/api/v2/tasks/first", "\"4\"", json!({}), 412),
        ("PATCH", "/api/v2/tasks/missing", "\"5\"", json!({}), 404),
        ("DELETE", "/api/v2/tasks/first", "\"5\"", json!({}), 400),
        (
            "PUT",
            "/api/v2/tasks/new",
            "\"5\"",
            json!({"value":task("new","inbox")}),
            400,
        ),
        (
            "PUT",
            "/api/v2/tasks/new",
            "*",
            json!({"value":{"id":"new","successorId":"next"}}),
            422,
        ),
        (
            "PUT",
            "/api/v2/tasks/new",
            "*",
            json!({"value":task("new","inbox"),"afterId":"not there"}),
            400,
        ),
        (
            "PUT",
            "/api/v2/tasks/new",
            "*",
            json!({"value":task("new","inbox"),"afterId":"missing"}),
            409,
        ),
        (
            "PUT",
            "/api/v2/tasks/new",
            "*",
            json!({"value":task("new","inbox")}),
            201,
        ),
        (
            "PUT",
            "/api/v2/tasks/front",
            "*",
            json!({"value":task("front","inbox"),"afterId":null}),
            201,
        ),
        (
            "PATCH",
            "/api/v2/lists/l1",
            "\"5\"",
            json!({"name":"Renamed"}),
            200,
        ),
        (
            "PUT",
            "/api/v2/lists/l2",
            "*",
            json!({"value":list("l2","g1")}),
            201,
        ),
        (
            "PATCH",
            "/api/v2/tasks/first",
            "\"5\"",
            json!({"anchorDay":null}),
            200,
        ),
        (
            "PATCH",
            "/api/v2/tasks/first",
            "\"5\"",
            json!({"steps":[
                {"id":"s1","title":"Changed","done":true},
                {"id":"s2","title":"New","done":false}
            ]}),
            200,
        ),
    ] {
        client.send(method, url, pre, &body, status).await;
    }
    let first = client
        .get("/api/v2/tasks/first", StatusCode::OK.as_u16())
        .await;
    assert_eq!(first["value"]["steps"][0]["extension"], 7);
    assert_eq!(
        first["value"]["steps"][1],
        json!({"id":"s2","title":"New","done":false})
    );
    // The adjacent positions leave no midpoint. The writer shifts a bounded window.
    sqlx::query("UPDATE workspace_tasks SET position=CASE id WHEN 'first' THEN 100 WHEN 'next' THEN 101 ELSE position END WHERE owner_id=$1")
        .bind(client.actor).execute(&pool).await.unwrap();
    client
        .send(
            "PUT",
            "/api/v2/tasks/between",
            "*",
            &json!({"value":task("between","inbox"),"afterId":"first"}),
            201,
        )
        .await;
    let middle = client.get("/api/v2/tasks/between", 200).await["position"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    assert!(middle > 100);
    let next = client.get("/api/v2/tasks/next", 200).await["position"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    assert!(middle < next);

    sqlx::query(
        "UPDATE workspace_tasks SET position=9223372036854775807 WHERE owner_id=$1 AND id='next'",
    )
    .bind(client.actor)
    .execute(&pool)
    .await
    .unwrap();
    client
        .send(
            "PUT",
            "/api/v2/tasks/last",
            "*",
            &json!({"value":task("last","inbox")}),
            201,
        )
        .await;
    let version = format!("\"{}\"", client.version("tasks", "first").await);
    client
        .send("DELETE", "/api/v2/tasks/first", &version, &Value::Null, 200)
        .await;
    client
        .send("PATCH", "/api/v2/tasks/first", &version, &json!({}), 412)
        .await;

    for (key, generation, status) in [
        (KEY, "11111111-1111-4111-8111-111111111111", 410),
        ("18cdb7dc614848aaadB135a22f2f6e50", GEN, 400),
    ] {
        let response = client
            .custom(
                "PATCH",
                "/api/v2/groups/g1",
                &[
                    ("content-type", "application/json"),
                    ("idempotency-key", key),
                    ("x-youdo-generation", generation),
                    ("if-match", "\"5\""),
                ],
                "{}",
            )
            .await;
        assert_eq!(response.status().as_u16(), status);
    }
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn structural_commands_move_or_delete_records_and_reject_stale_intents(pool: PgPool) {
    let mut late = task("late", "inbox");
    late["due"] = json!("9999-12-31");
    late["repeat"] = json!("daily");
    let mut recurring = task("old", "inbox");
    recurring["repeat"] = json!("daily");
    recurring["due"] = json!("2026-01-01");
    recurring["completedAt"] = json!(1);
    recurring["successorId"] = json!("done");
    let mut done = task("done", "inbox");
    done["completedAt"] = json!(2);
    let mut dangling = recurring.clone();
    dangling["id"] = json!("dangling");
    dangling["successorId"] = json!("missing");
    let client = Client::rows(
        &pool,
        doc(
            vec![group("g1"), group("g2")],
            vec![list("l1", "g1"), list("l2", "g1"), list("l3", "g2")],
            vec![
                task("move", "l1"),
                task("delete", "l2"),
                late,
                recurring,
                done,
                dangling,
            ],
        ),
        3,
    )
    .await;

    for (id, version, goal, order, kind, section, group_id, list_id, status) in [
        (
            "g1",
            "3",
            Some("missing"),
            "3",
            "group",
            "all",
            None,
            None,
            409,
        ),
        ("g1", "3", Some("g1"), "3", "group", "all", None, None, 200),
        ("g2", "3", None, "3", "group", "all", None, None, 200),
        ("g1", "3", None, "2", "group", "all", None, None, 409),
        ("g1", "3", None, "3", "group", "all", Some(""), None, 409),
        (
            "l1",
            "3",
            Some("l2"),
            "3",
            "list",
            "all",
            Some("g2"),
            None,
            409,
        ),
        (
            "l2",
            "3",
            Some("l1"),
            "3",
            "list",
            "all",
            Some("g1"),
            None,
            200,
        ),
        (
            "done",
            "3",
            None,
            "3",
            "task",
            "done",
            None,
            Some("inbox"),
            409,
        ),
    ] {
        client.command(json!({"type":"moveBefore","id":id,"expectedVersion":version,"kind":kind,
            "section":section,"orderVersion":order,"groupId":group_id,"listId":list_id,"beforeId":goal}),status).await;
    }

    let remove_group = |id: &str, order: &str| json!({"type":"removeGroup","groupId":id,"expectedVersion":"3","memberOrderVersion":order});
    client.command(remove_group("invalid id", "3"), 400).await;
    client.command(remove_group("g2", "3"), 200).await;
    assert_eq!(
        client.get("/api/v2/lists/l3", 200).await["value"]["groupId"],
        ""
    );
    let remove_list =
        |id: &str, version: &str, content: &str, disposition: &str, destination: Option<&str>| {
            json!({"type":"removeList","listId":id,"expectedVersion":version,
        "expectedContentVersion":content,"disposition":disposition,"destinationId":destination})
        };
    let l1 = client.get("/api/v2/lists/l1", 200).await;
    let l1v = l1["version"].as_str().unwrap();
    client
        .command(remove_list("l1", l1v, "0", "delete", None), 409)
        .await;
    client
        .command(remove_list("l1", l1v, l1v, "move", Some("missing")), 409)
        .await;
    client
        .command(remove_list("l1", l1v, l1v, "move", None), 400)
        .await;
    client
        .command(remove_list("l1", l1v, l1v, "move", Some("l3")), 200)
        .await;
    assert_eq!(
        client.get("/api/v2/tasks/move", 200).await["value"]["listId"],
        "l3"
    );
    let l2v = client.version("lists", "l2").await;
    let deleted = client
        .command(remove_list("l2", &l2v, &l2v, "delete", None), 200)
        .await;
    let mut restore = task("delete", "inbox");
    restore["successorId"] = json!("missing");
    client.command(json!({"type":"restoreTask","value":restore,"deletedVersion":deleted["committedThrough"]}),409).await;
    client
        .command(
            json!({"type":"restoreTask","value":task("invalid id","inbox"),"deletedVersion":"1"}),
            400,
        )
        .await;
    client
        .command(
            json!({"type":"restoreTask","value":task("delete","inbox"),"deletedVersion":"1"}),
            409,
        )
        .await;
    let complete = |successor: &str| json!({"type":"completeRecurring","taskId":"late","expectedVersion":"3","completedAt":1,"timeZone":"UTC","successorId":successor});
    client.command(complete("bad id"), 400).await;
    let mut invalid_zone = complete("future");
    invalid_zone["timeZone"] = json!("invalid");
    client.command(invalid_zone, 422).await;
    assert_eq!(
        client.command(complete("future"), 200).await["affected"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let reopen = |task: &str, successor: &str, v: &str| {
        json!({"type":"reopenRecurring","taskId":task,"expectedVersion":"3",
        "successorId":successor,"expectedSuccessorVersion":v})
    };
    client.command(reopen("old", "wrong", "3"), 409).await;
    client
        .command(reopen("dangling", "missing", "3"), 409)
        .await;
    client.command(reopen("old", "done", "1"), 412).await;
    client.command(reopen("old", "done", "3"), 409).await;
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn legacy_claim_and_shared_edits_use_the_normalized_records(pool: PgPool) {
    let owner = seed(&pool, &doc(Vec::new(), Vec::new(), Vec::new()), 0).await;
    let recipient = seed(&pool, &doc(Vec::new(), Vec::new(), Vec::new()), 0).await;
    session(&pool, owner).await;
    let claimed = doc(
        vec![group("team")],
        vec![list("work", "team"), list("private", "")],
        vec![task("shared", "work"), task("hidden", "private")],
    );
    sqlx::query("UPDATE workspace SET document=$1")
        .bind(&claimed)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sessions VALUES($1,$2,now()+interval '1 hour'),($3,$4,now()+interval '1 hour')")
        .bind(auth::digest(TOKEN).as_slice()).bind(owner)
        .bind(auth::digest("A".repeat(43)).as_slice()).bind(recipient).execute(&pool).await.unwrap();

    let (router, trace) =
        telemetry::trace_app(test_auth(pool.clone(), Some(auth::digest("claim key"))));
    operate(&pool, "maintenance").await.unwrap();
    let client = Client {
        app: router.clone(),
        actor: owner,
    };
    assert_eq!(
        client.get("/api/v2/capabilities", 200).await["itemSync"],
        false
    );
    assert_eq!(
        client.get("/api/v2/snapshot", 503).await["error"]["code"],
        "temporarily_unavailable"
    );
    client.get("/api/workspace", 503).await;
    operate(&pool, "convert").await.unwrap();
    operate(&pool, "rows").await.unwrap();
    let browser = |actor, token: &str, method, path: &str, body: Value| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("x-youdo-account", actor)
            .header("cookie", format!("__Host-youdo-session={token}"))
            .header("origin", "https://youdo.example")
            .header("content-type", "application/json");
        router
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
    };
    client
        .send("POST", "/api/v2/claim", "", &json!({"key":"wrong"}), 403)
        .await;
    client
        .send("POST", "/api/v2/claim", "", &json!({"key":7}), 400)
        .await;
    let missing_key = Client {
        app: app(pool.clone()),
        actor: owner,
    };
    missing_key
        .send(
            "POST",
            "/api/v2/claim",
            "",
            &json!({"key":"claim key"}),
            404,
        )
        .await;
    let response = browser(
        owner,
        TOKEN,
        "POST",
        "/api/workspace/claim",
        json!({"key":"claim key"}),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let original = json_body(&to_bytes(response.into_body(), 100_000).await.unwrap());
    assert_eq!(original["workspace"], claimed);
    assert_eq!(original["revision"], 1);
    client
        .send(
            "POST",
            "/api/v2/claim",
            "",
            &json!({"key":"claim key"}),
            409,
        )
        .await;

    let grant: i64 = sqlx::query_scalar(
        "INSERT INTO list_shares(owner_id,list_id,email,recipient_id,expires_at)
        VALUES($1,'work','friend@example.invalid',$2,now()+interval '1 day') RETURNING id",
    )
    .bind(owner)
    .bind(recipient)
    .fetch_one(&pool)
    .await
    .unwrap();
    let path = format!("/api/shares/{grant}");
    let collaborator = "A".repeat(43);
    assert_eq!(
        browser(recipient, &collaborator, "GET", &path, Value::Null)
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let catalog = browser(recipient, &collaborator, "GET", "/api/shares", Value::Null)
        .await
        .unwrap();
    assert_eq!(
        json_body(&to_bytes(catalog.into_body(), 4096).await.unwrap())[0]["id"],
        grant.to_string()
    );
    let edit = browser(
        recipient,
        &collaborator,
        "PUT",
        &path,
        json!({"revision":1,"tasks":[]}),
    )
    .await
    .unwrap();
    assert_eq!(edit.status(), StatusCode::OK);
    trace(
        "POST /api/workspace/claim",
        &["workspace.claim", "workspace.validate", "sync.replace"],
    );
    trace("GET /api/shares", &["share.catalog", "db.share.catalog"]);
    trace(
        "PUT /api/shares/{id}",
        &["share.reconcile", "share.project", "http.serialize_json"],
    );
    assert_eq!(
        client.get("/api/workspace", 200).await["workspace"]["tasks"],
        json!([task("hidden", "private")])
    );
    assert_eq!(
        browser(
            recipient,
            &collaborator,
            "PUT",
            &path,
            json!({"revision":2,"tasks":[task("shared","work")]})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE workspace SET claimed_by=NULL")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO native_sessions VALUES($1,$2,now()+interval '1 hour')")
        .bind(auth::digest("A".repeat(43)).as_slice())
        .bind(recipient)
        .execute(&pool)
        .await
        .unwrap();
    let v2 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v2/claim")
                .header("authorization", format!("Bearer {collaborator}"))
                .header("x-youdo-account", recipient)
                .header("idempotency-key", KEY)
                .header("x-youdo-generation", GEN)
                .body(Body::from(r#"{"key":"claim key"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v2.status(), StatusCode::OK);
    assert_eq!(
        json_body(&to_bytes(v2.into_body(), 4096).await.unwrap())["committedThrough"],
        "1"
    );

    let rec = Client {
        app: router,
        actor: owner,
    };
    let tag = rec
        .custom("GET", "/api/v2/shares", &[], Body::empty())
        .await
        .headers()["etag"]
        .clone();
    assert_eq!(
        rec.custom(
            "GET",
            "/api/v2/shares",
            &[("if-none-match", tag.to_str().unwrap())],
            Body::empty()
        )
        .await
        .status(),
        StatusCode::NOT_MODIFIED
    );
    assert_eq!(
        rec.custom(
            "GET",
            "/api/v2/snapshot",
            &[("origin", "https://youdo.example")],
            Body::empty()
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn upload_lifecycle_limits_restores_and_conflicting_commands(pool: PgPool) {
    let client = Client::rows(
        &pool,
        doc(
            Vec::new(),
            Vec::new(),
            vec![task("existing", "inbox"), task("removed", "inbox")],
        ),
        4,
    )
    .await;
    let mut upload_count = 0;
    async fn stage(
        client: &Client,
        count: &mut i32,
        operation: &str,
        head: &str,
        payload: Value,
        counts: [i32; 3],
        start_status: u16,
    ) -> (String, String, Value) {
        *count += 1;
        let payload = payload.to_string();
        let digest: String = auth::digest(&payload)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let manifest = json!({"operation":operation,"transferId":KEY,"expectedHead":head,"bytes":payload.len(),
            "parts":[{"index":0,"bytes":payload.len(),"sha256":digest}],
            "counts":{"groups":counts[0],"lists":counts[1],"tasks":counts[2]}});
        let key = format!("50000000-0000-4000-8000-{:012}", *count);
        let started = client
            .custom(
                "POST",
                "/api/v2/uploads",
                &[("idempotency-key", &key), ("x-youdo-generation", GEN)],
                manifest.to_string(),
            )
            .await;
        assert_eq!(started.status().as_u16(), start_status);
        if start_status != 201 {
            return (String::new(), key, manifest);
        }
        let upload = json_body(&to_bytes(started.into_body(), 4096).await.unwrap())["uploadId"]
            .as_str()
            .unwrap()
            .to_owned();
        let part = format!("/api/v2/uploads/{upload}/parts/0");
        let response = client
            .custom(
                "PUT",
                &part,
                &[
                    ("content-type", "application/octet-stream"),
                    ("idempotency-key", &read::uuid().unwrap().to_string()),
                    ("x-youdo-generation", GEN),
                ],
                payload,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        (upload, key, manifest)
    }
    client.send("POST","/api/v2/uploads","",&json!({"operation":"mergeBackup","transferId":KEY,"expectedHead":"4","bytes":0,"parts":[],"counts":{"groups":0,"lists":0,"tasks":0}}),400).await;
    let (id, key, manifest) = stage(
        &client,
        &mut upload_count,
        "mergeGuest",
        "4",
        doc(Vec::new(), Vec::new(), vec![task("existing", "inbox")]),
        [0, 0, 1],
        201,
    )
    .await;
    let path = format!("/api/v2/uploads/{id}/commit");
    client
        .send("POST", &path, "", &json!({"bad":true}), 400)
        .await;
    assert_eq!(
        client.send("POST", &path, "", &json!({}), 200).await["affected"],
        json!([])
    );

    let (_, _, _) = stage(
        &client,
        &mut upload_count,
        "mergeGuest",
        "3",
        doc(Vec::new(), Vec::new(), Vec::new()),
        [0, 0, 0],
        409,
    )
    .await;
    let (id, _, _) = stage(
        &client,
        &mut upload_count,
        "mergeBackup",
        "4",
        doc(Vec::new(), Vec::new(), vec![task("existing", "inbox")]),
        [0, 0, 0],
        201,
    )
    .await;
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            400,
        )
        .await;
    let (id,_,_)=stage(&client,&mut upload_count,"ownerCommand","4",json!({"type":"moveBefore","kind":"task","id":"existing",
        "beforeId":null,"expectedVersion":"4","orderVersion":"4","listId":"inbox","section":"open"}),[1,0,0],201).await;
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            400,
        )
        .await;
    let (id, _, _) = stage(
        &client,
        &mut upload_count,
        "ownerCommand",
        "4",
        json!({"type":"moveBefore","kind":"group","id":"missing",
        "beforeId":null,"expectedVersion":"4","orderVersion":"4","section":"all"}),
        [0, 0, 0],
        201,
    )
    .await;
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            404,
        )
        .await;
    let (id, _, _) = stage(
        &client,
        &mut upload_count,
        "mergeGuest",
        "4",
        doc(vec![group("g1")], vec![list("l1", "g1")], vec![]),
        [1, 1, 0],
        201,
    )
    .await;
    stage(
        &client,
        &mut upload_count,
        "mergeGuest",
        "4",
        doc(Vec::new(), Vec::new(), Vec::new()),
        [0, 0, 0],
        429,
    )
    .await;
    assert_eq!(
        client
            .send(
                "POST",
                &format!("/api/v2/uploads/{id}/commit"),
                "",
                &json!({}),
                200
            )
            .await["committedThrough"],
        "5"
    );
    let previous = client
        .custom(
            "POST",
            "/api/v2/uploads",
            &[("idempotency-key", &key), ("x-youdo-generation", GEN)],
            manifest.to_string(),
        )
        .await;
    assert_eq!(previous.status(), StatusCode::CONFLICT);
    // A retry at the new head should reclaim uploads that can never commit.
    stage(
        &client,
        &mut upload_count,
        "mergeBackup",
        "5",
        doc(Vec::new(), Vec::new(), Vec::new()),
        [0, 0, 0],
        201,
    )
    .await;
    let active: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_uploads")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(active, 1);
    client
        .send(
            "DELETE",
            "/api/v2/tasks/removed",
            "\"4\"",
            &Value::Null,
            200,
        )
        .await;
    let selection = json!({"records":[{"kind":"task","value":task("removed","inbox"),"deletedVersion":"6","afterId":"existing"},
        {"kind":"task","value":task("existing","inbox"),"expectedVersion":"4"}]});
    let (id, _, _) = stage(
        &client,
        &mut upload_count,
        "restoreSelection",
        "6",
        selection,
        [0, 0, 2],
        201,
    )
    .await;
    assert_eq!(
        client
            .send(
                "POST",
                &format!("/api/v2/uploads/{id}/commit"),
                "",
                &json!({}),
                200
            )
            .await["committedThrough"],
        "7"
    );

    let (id, key, manifest) = stage(
        &client,
        &mut upload_count,
        "mergeBackup",
        "7",
        doc(Vec::new(), Vec::new(), Vec::new()),
        [0, 0, 0],
        201,
    )
    .await;
    sqlx::query("UPDATE sync_uploads SET expires_at=now()-interval '1 minute' WHERE id=$1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let replay = client
        .custom(
            "POST",
            "/api/v2/uploads",
            &[("idempotency-key", &key), ("x-youdo-generation", GEN)],
            manifest.to_string(),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::GONE);
    let part = format!("/api/v2/uploads/{id}/parts/0");
    client.send("PUT", &part, "", &json!({}), 400).await;
    assert_eq!(
        client
            .custom(
                "PUT",
                &part,
                &[("content-type", "application/octet-stream")],
                "x".repeat(1_048_577)
            )
            .await
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            410,
        )
        .await;
    super::cleanup::run(&pool).await.unwrap();

    client
        .send("POST", "/api/v2/uploads", "", &json!({}), 400)
        .await;
    let (id, _, _) = stage(
        &client,
        &mut upload_count,
        "ownerCommand",
        "7",
        json!({"type":"unknown"}),
        [0, 0, 0],
        201,
    )
    .await;
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            400,
        )
        .await;
    let (id, _, _) = stage(
        &client,
        &mut upload_count,
        "restoreSelection",
        "7",
        json!({"records":"invalid"}),
        [0, 0, 0],
        201,
    )
    .await;
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            400,
        )
        .await;
    let (id, _, _) = stage(
        &client,
        &mut upload_count,
        "mergeBackup",
        "7",
        doc(vec![json!({"id":"invalid-group"})], vec![], vec![]),
        [1, 0, 0],
        201,
    )
    .await;
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            422,
        )
        .await;
    sqlx::query("DELETE FROM sync_uploads")
        .execute(&pool)
        .await
        .unwrap();
    // Rejected commits preserve their staged parts for recovery. Remove each
    // rejected fixture afterward so the next case can start within the upload quota.
    let mut conflicting = task("existing", "inbox");
    conflicting["title"] = json!("Competing backup title");
    let (id, _, _) = stage(
        &client,
        &mut upload_count,
        "mergeBackup",
        "7",
        doc(vec![], vec![], vec![conflicting]),
        [0, 0, 1],
        201,
    )
    .await;
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            409,
        )
        .await;

    let existing_version = client.version("tasks", "existing").await;
    let duplicate =
        json!({"kind":"task","value":task("existing","inbox"),"expectedVersion":existing_version});
    let mut invalid_link = task("existing", "inbox");
    invalid_link["successorId"] = json!("not-present");
    for (records, counts, status) in [
        (vec![duplicate.clone(), duplicate.clone()], [0, 0, 1], 400),
        (vec![duplicate.clone(), duplicate.clone()], [0, 0, 2], 400),
        (
            vec![json!({"kind":"task","value":task("ghost","inbox"),"deletedVersion":"6"})],
            [0, 0, 1],
            409,
        ),
        (
            vec![json!({"kind":"task","value":task("existing","inbox")})],
            [0, 0, 1],
            409,
        ),
        (
            vec![json!({"kind":"task","value":invalid_link,"expectedVersion":existing_version})],
            [0, 0, 1],
            409,
        ),
    ] {
        let (id, _, _) = stage(
            &client,
            &mut upload_count,
            "restoreSelection",
            "7",
            json!({"records":records}),
            counts,
            201,
        )
        .await;
        client
            .send(
                "POST",
                &format!("/api/v2/uploads/{id}/commit"),
                "",
                &json!({}),
                status,
            )
            .await;
        sqlx::query("DELETE FROM sync_uploads WHERE id=$1::uuid")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    let (id, _, _) = stage(
        &client,
        &mut upload_count,
        "mergeBackup",
        "7",
        doc(vec![], vec![], vec![]),
        [0, 0, 0],
        201,
    )
    .await;
    sqlx::query("UPDATE sync_upload_parts SET data=$2 WHERE upload_id=$1::uuid")
        .bind(&id)
        .bind(b"corrupt-distinct-bytes".as_slice())
        .execute(&pool)
        .await
        .unwrap();
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            409,
        )
        .await;
    client
        .send(
            "PATCH",
            "/api/v2/tasks/existing",
            &format!("\"{existing_version}\""),
            &json!({"title":"Advanced while staged"}),
            200,
        )
        .await;
    client
        .send(
            "POST",
            &format!("/api/v2/uploads/{id}/commit"),
            "",
            &json!({}),
            409,
        )
        .await;
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn scoped_anchors_and_hidden_dependencies_update_the_projection(pool: PgPool) {
    let mut first = task("first", "work");
    first["successorId"] = json!("next");
    let mut dated = list("dated", "");
    dated["sort"] = json!("date");
    let owner = Client::rows(
        &pool,
        doc(
            vec![],
            vec![
                list("work", ""),
                list("empty", ""),
                list("private", ""),
                dated,
            ],
            vec![first, task("next", "private"), task("later", "dated")],
        ),
        3,
    )
    .await;
    // Historical inbox-equivalent data and cross-list successor references are legal.
    let owner_id = owner.actor;
    let recipient = seed(&pool, &doc(vec![], vec![], vec![]), 0).await;
    sqlx::query("UPDATE account_workspaces SET storage_version=2 WHERE account_id=$1")
        .bind(recipient)
        .execute(&pool)
        .await
        .unwrap();
    let mut grants = Vec::new();
    for list in ["work", "empty", "dated"] {
        grants.push(
            sqlx::query_scalar::<_, i64>(
                "INSERT INTO list_shares(owner_id,list_id,email,recipient_id,expires_at)
        VALUES($1,$2,'friend@example.invalid',$3,now()+interval '1 day') RETURNING id",
            )
            .bind(owner_id)
            .bind(list)
            .bind(recipient)
            .fetch_one(&pool)
            .await
            .unwrap(),
        );
    }
    let move_next = |version: &str, list: &str| (format!("\"{version}\""), json!({"listId":list}));
    let (tag, body) = move_next("3", "work");
    owner
        .send("PATCH", "/api/v2/tasks/next", &tag, &body, 200)
        .await;
    let (tag, body) = move_next("4", "private");
    owner
        .send("PATCH", "/api/v2/tasks/next", &tag, &body, 200)
        .await;
    assert_eq!(owner.version("tasks", "first").await, "5");
    sqlx::query("UPDATE native_sessions SET account_id=$1")
        .bind(recipient)
        .execute(&pool)
        .await
        .unwrap();
    let client = Client {
        app: owner.app,
        actor: recipient,
    };
    let work = format!("/api/v2/shares/{}", grants[0]);
    let empty = format!("/api/v2/shares/{}", grants[1]);
    let dated = format!("/api/v2/shares/{}", grants[2]);
    assert!(
        client.get(&format!("{work}/tasks/first"), 200).await["value"]["successorId"].is_null()
    );
    client.send("POST",&format!("{work}/commands"),"",&json!({"type":"removeGroup","groupId":"g1","expectedVersion":"1","memberOrderVersion":"1"}),403).await;
    client
        .send(
            "POST",
            &format!("{dated}/commands"),
            "",
            &json!({"type":"moveBefore","kind":"task","id":"later","beforeId":null,
        "expectedVersion":"3","orderVersion":"3","listId":"dated","section":"open"}),
            409,
        )
        .await;
    for (scope, id, list, anchor) in [
        (&work, "append", "work", None),
        (&work, "front", "work", Some(Value::Null)),
        (&empty, "initial", "empty", Some(Value::Null)),
    ] {
        let mut record = json!({"value":task(id,list)});
        if let Some(anchor) = anchor {
            record["afterId"] = anchor;
        }
        client
            .send("PUT", &format!("{scope}/tasks/{id}"), "*", &record, 201)
            .await;
    }
    client.get(&format!("{work}/tasks/append"), 200).await;
    client
        .send(
            "PUT",
            &format!("{work}/tasks/unseen"),
            "*",
            &json!({"value":task("unseen","work"),"afterId":"next"}),
            409,
        )
        .await;
    client
        .send(
            "PUT",
            &format!("{work}/tasks/unseen"),
            "*",
            &json!({"value":task("unseen","private")}),
            403,
        )
        .await;
    let attempt = write::WriteRequest {
        actor: recipient,
        share: Some(grants[0]),
        method: Method::PUT,
        headers: &HeaderMap::new(),
        body: &[],
    };
    assert_eq!(
        attempt
            .item(&pool, Kind::List, "unseen")
            .await
            .unwrap_err()
            .status,
        StatusCode::NOT_FOUND
    );
}

#[test]
fn recurrence_handles_weekends_anchor_dates_and_invalid_state() {
    let mut value = task("repeat", "inbox");
    value["steps"] = json!([{"id":"check","title":"Check","done":true}]);
    value["anchorDay"] = json!(15);
    value["due"] = json!("2026-01-15");
    value["repeat"] = json!("monthly");
    let finish = chrono::DateTime::parse_from_rfc3339("2026-02-01T12:00:00Z")
        .unwrap()
        .timestamp_millis();
    let next = recurrence::successor(&value, "next", finish, "UTC")
        .unwrap()
        .unwrap();
    assert_eq!(next["due"], "2026-02-15");
    assert_eq!(next["steps"][0]["done"], false);
    value["due"] = json!("2026-01-30");
    value["repeat"] = json!("weekdays");
    assert_eq!(
        recurrence::successor(&value, "next", finish - 2 * 86_400_000, "UTC")
            .unwrap()
            .unwrap()["due"],
        "2026-02-02"
    );
    value["repeat"] = json!("weekly");
    assert_eq!(
        recurrence::successor(&value, "next", finish, "UTC")
            .unwrap()
            .unwrap()["due"],
        "2026-02-06"
    );
    value["repeat"] = json!("unknown");
    assert!(
        recurrence::successor(&value, "next", finish, "UTC")
            .unwrap()
            .is_none()
    );
    assert!(recurrence::successor(&value, "next", finish, "Unknown/Timezone").is_err());
    value["due"] = json!("impossible-date");
    assert!(recurrence::successor(&value, "next", finish, "UTC").is_err());
    value["completedAt"] = json!(finish);
    assert_eq!(
        recurrence::successor(&value, "next", finish, "UTC")
            .unwrap_err()
            .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn body_stream_and_database_failures_have_distinct_responses(pool: PgPool) {
    use axum::body::Bytes;
    use std::{
        io,
        pin::Pin,
        task::{Context, Poll},
    };
    struct BrokenBody;
    impl http_body::Body for BrokenBody {
        type Data = Bytes;
        type Error = io::Error;
        fn poll_frame(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<io::Result<http_body::Frame<Bytes>>>> {
            Poll::Ready(Some(Err(io::Error::other("synthetic interrupted request"))))
        }
    }

    let client = Client::rows(&pool, doc(vec![], vec![], vec![]), 0).await;
    let response = client
        .custom("POST", "/api/v2/commands", &[], Body::new(BrokenBody))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let error = sqlx::query("SELECT deliberately_missing FROM accounts")
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        ApiError::from(error).status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    pool.close().await;
    assert_eq!(
        client.get("/api/v2/snapshot", 503).await["error"]["code"],
        "temporarily_unavailable"
    );
    // The first interval tick is immediate and a closed pool fails without network I/O.
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), cleanup_loop(pool))
            .await
            .is_err()
    );
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn write_checks_size_recurrence_and_order_at_the_edge_of_dense_windows(pool: PgPool) {
    let mut recurring = task("r1", "inbox");
    recurring["repeat"] = json!("daily");
    recurring["due"] = json!("2026-01-01");
    let tasks = (0..68)
        .map(|i| task(&format!("t{i:03}"), "inbox"))
        .chain([recurring])
        .collect();
    let client = Client::rows(&pool, doc(vec![], vec![], tasks), 3).await;
    client
        .send(
            "PATCH",
            "/api/v2/tasks/r1",
            "\"3\"",
            &json!({"completedAt":1}),
            422,
        )
        .await;
    // A request under the transport limit can still make the resulting record too large.
    let large = "x".repeat(900_000);
    client
        .send(
            "PATCH",
            "/api/v2/tasks/t000",
            "\"3\"",
            &json!({"notes":large}),
            200,
        )
        .await;
    let response = client
        .send(
            "PATCH",
            "/api/v2/tasks/t000",
            "\"4\"",
            &json!({"title":large}),
            413,
        )
        .await;
    assert_eq!(response["error"]["code"], "record_too_large");

    sqlx::query("UPDATE workspace_tasks SET position=substring(id FROM 2)::bigint WHERE owner_id=$1 AND id LIKE 't%'")
        .bind(client.actor).execute(&pool).await.unwrap();
    client
        .send(
            "PUT",
            "/api/v2/tasks/forward",
            "*",
            &json!({"value":task("forward","inbox"),"afterId":"t000"}),
            201,
        )
        .await;

    sqlx::query(
        "UPDATE workspace_tasks SET position=9223372036854775807-substring(id FROM 2)::bigint
        WHERE owner_id=$1 AND id LIKE 't%'",
    )
    .bind(client.actor)
    .execute(&pool)
    .await
    .unwrap();
    client
        .send(
            "PUT",
            "/api/v2/tasks/reverse",
            "*",
            &json!({"value":task("reverse","inbox")}),
            201,
        )
        .await;

    // A row at its new slot does not need a new version even when its neighbor moves.
    // Use a separate collection so the fixture is independent of the previous renumberings.
    for (id, pos) in [("a", 100), ("b", 101), ("c", 3172)] {
        sqlx::query("INSERT INTO workspace_groups(owner_id,id,version,position,value) VALUES($1,$2,3,$3,$4)")
            .bind(client.actor).bind(id).bind(pos).bind(group(id)).execute(&pool).await.unwrap();
    }
    client
        .send(
            "PUT",
            "/api/v2/groups/insert",
            "*",
            &json!({"value":group("insert"),"afterId":"a"}),
            201,
        )
        .await;
    assert_eq!(client.version("groups", "c").await, "3");
    let snapshot = client.get("/api/workspace", 200).await;
    let mut workspace = snapshot["workspace"].clone();
    workspace["groups"].as_array_mut().unwrap().reverse();
    client
        .send(
            "PUT",
            "/api/workspace",
            "",
            &json!({"baseRevision":snapshot["revision"],"workspace":workspace}),
            200,
        )
        .await;
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn live_wakeup(pool: PgPool) {
    let actor = seed(&pool, &json!({}), 1).await;
    session(&pool, actor).await;
    let router = app(pool.clone());
    let poll = request(&router, actor, "GET", "/api/v2/wait", "", "", "");
    // Repeat until subscribed so a slow database startup cannot lose the only edit.
    let changes = async {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            sqlx::query("UPDATE account_workspaces SET revision=revision+1 WHERE account_id=$1")
                .bind(actor)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    let response = tokio::select! {
        response = poll => response,
        _ = changes => unreachable!(),
        _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("long poll missed changes"),
    };
    assert_eq!(response.0, StatusCode::OK);
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn live_socket(pool: PgPool) {
    use futures_util::StreamExt;
    use tokio_tungstenite::{connect_async, tungstenite::client::IntoClientRequest};
    let actor = seed(&pool, &json!({}), 1).await;
    let other = seed(&pool, &json!({"lists":[{"id":"work"}],"tasks":[]}), 1).await;
    sqlx::query(
        "INSERT INTO list_shares(owner_id,list_id,email,recipient_id,expires_at)
        VALUES($1,'work','recipient@example.invalid',$2,now()+interval '1 day')",
    )
    .bind(other)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    session(&pool, actor).await;
    sqlx::query("INSERT INTO sessions VALUES($1,$2,now()+interval '1 hour')")
        .bind(auth::digest(TOKEN).as_slice())
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/api/v2/live", listener.local_addr().unwrap());
    let router = app(pool.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let browser = |origin: &'static str, id: i64| {
        let mut req = url.as_str().into_client_request().unwrap();
        let headers = req.headers_mut();
        headers.insert(
            header::COOKIE,
            format!("__Host-youdo-session={TOKEN}").parse().unwrap(),
        );
        headers.insert(header::ORIGIN, origin.parse().unwrap());
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            format!("youdo.{id}").parse().unwrap(),
        );
        req
    };
    let origin = "https://youdo.example";
    assert!(
        connect_async(browser("https://invalid.example", actor))
            .await
            .is_err()
    );
    assert!(connect_async(browser(origin, other)).await.is_err());
    let (mut web, _) = connect_async(browser(origin, actor)).await.unwrap();
    let mut native = url.into_client_request().unwrap();
    native.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {TOKEN}").parse().unwrap(),
    );
    native.headers_mut().insert("x-youdo-account", actor.into());
    let (mut phone, _) = connect_async(native).await.unwrap();

    for socket in [&mut web, &mut phone] {
        assert_eq!(
            socket.next().await.unwrap().unwrap().to_text().unwrap(),
            "ready"
        );
    }

    let update = "UPDATE account_workspaces SET revision=revision+1 WHERE account_id=$1";
    let edit = "UPDATE account_workspaces SET document=jsonb_set(document,'{tasks}',$1),revision=revision+1 WHERE account_id=$2";
    sqlx::query(edit)
        .bind(json!([task("private", "home")]))
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(update)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), web.next())
            .await
            .is_err()
    );
    sqlx::query(edit)
        .bind(json!([task("shared", "work")]))
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    for socket in [&mut web, &mut phone] {
        let event = tokio::time::timeout(std::time::Duration::from_secs(3), socket.next())
            .await
            .unwrap();
        assert_eq!(event.unwrap().unwrap().to_text().unwrap(), "changed");
        socket.close(None).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), socket.next())
            .await
            .expect("server did not close the socket");
    }
    server.abort();
}
