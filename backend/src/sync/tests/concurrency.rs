use super::*;

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn concurrent_edits_and_cursors(pool: PgPool) {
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
    let (router, trace) = telemetry::trace_app(test_auth(pool.clone()));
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

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn dense_write_limits(pool: PgPool) {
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
}
