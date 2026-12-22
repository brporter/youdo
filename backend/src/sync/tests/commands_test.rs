use super::*;

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn validate_dense_insert(pool: PgPool) {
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
async fn structural_commands(pool: PgPool) {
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
