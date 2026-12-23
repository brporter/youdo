use super::*;

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn shared_order_and_revocation(pool: PgPool) {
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
    let (router, trace) = telemetry::trace_app(test_auth(pool.clone()));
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
async fn scoped_projection(pool: PgPool) {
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
