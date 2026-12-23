use super::*;

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn import_produces_deltas(pool: PgPool) {
    let owner = seed(&pool, &json!({
        "lists":[{"id":"work","name":"Work","sort":"manual","groupId":""}],"tasks":[],"groups":[]
    }), 0).await;
    session(&pool, owner).await;
    let (router, trace) = telemetry::trace_app(test_auth(pool.clone()));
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
    let delta = request(&router, owner, "GET", &route, "", "", "").await;
    assert_eq!(delta.0, StatusCode::OK);
    let document = json_body(&delta.2);
    assert_eq!(document["through"], "1");
    assert_eq!(document["changes"][0]["value"]["title"], "Buy coffee");
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn upload_limits_and_conflicts(pool: PgPool) {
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
