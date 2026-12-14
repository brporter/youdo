use super::*;
use axum::routing::post;

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn invitation_collaboration_and_revocation(pool: PgPool) {
    let create_account = async |subject: &str| {
        let id = sqlx::query_scalar(
            "INSERT INTO accounts(provider,issuer,subject) VALUES ('test','test',$1) RETURNING id",
        )
        .bind(subject)
        .fetch_one(&pool)
        .await
        .unwrap();
        Account {
            id,
            provider: "test".into(),
        }
    };
    let owner = create_account("owner").await;
    let member = create_account("recipient").await;
    let outsider = create_account("stranger").await;
    let task = |id: &str, list: &str| json!({"id":id,"title":id,"listId":list,"due":"","selectedDate":"","repeat":"","priority":false,"reminderDelivered":false,"notes":"","steps":[]});
    let private = task("private", "inbox");
    let mut series = task("series", "work");
    series["successorId"] = json!("private");
    series["completedAt"] = json!(100);
    let doc = json!({"lists":[{"id":"work","name":"Work","groupId":"","sort":"manual"}],"groups":[],"tasks":[series,private]});
    sqlx::query("INSERT INTO account_workspaces(account_id,document) VALUES($1,$2)")
        .bind(owner.id)
        .bind(&doc)
        .execute(&pool)
        .await
        .unwrap();

    let (send, mut mailbox) = tokio::sync::mpsc::channel(4);
    let mail = Router::new()
        .route(
            "/emails",
            post(move |Json(body): Json<Value>| {
                let send = send.clone();
                async move {
                    send.send(body).await.unwrap();
                    Json(json!({"data":{"succeeded":1,"failed":0}}))
                }
            }),
        )
        .route("/fail", post(|| async { StatusCode::BAD_REQUEST }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, mail).await.unwrap() });
    let s = Sharing {
        pool: pool.clone(),
        public_base: "https://youdo.example/brporter".into(),
        mailer: Some({
            let mut mailer = Mailer::configured(
                "smtp2go",
                Some("info@getyoudo.com".into()),
                Some("test".into()),
                None,
            )
            .unwrap();
            mailer.endpoint = format!("{host}/emails");
            mailer
        }),
    };
    let send = async |state: &Sharing, who: &Account, email: &str| {
        invite(
            State(state.clone()),
            Extension(who.clone()),
            Json(Invitation {
                list_id: "work".into(),
                email: email.into(),
            }),
        )
        .await
    };
    assert_eq!(
        send(&s, &owner, "bad").await,
        Err(StatusCode::UNPROCESSABLE_ENTITY)
    );
    assert_eq!(
        send(
            &Sharing {
                mailer: None,
                ..s.clone()
            },
            &owner,
            "a@example.com"
        )
        .await,
        Err(StatusCode::SERVICE_UNAVAILABLE)
    );
    assert_eq!(
        send(&s, &outsider, "a@example.com").await,
        Err(StatusCode::NOT_FOUND)
    );
    let failing = Sharing {
        mailer: Some({
            let mut mailer = s.mailer.clone().unwrap();
            mailer.endpoint = format!("{host}/fail");
            mailer
        }),
        ..s.clone()
    };
    let counts = telemetry::mail_counts(Box::pin(async {
        assert_eq!(
            send(&failing, &owner, "a@example.com").await,
            Err(StatusCode::BAD_GATEWAY)
        );
        assert_eq!(
            send(&s, &owner, " A@example.com ").await,
            Ok(StatusCode::CREATED)
        );
        assert_eq!(
            send(&s, &owner, "a@example.com").await,
            Err(StatusCode::CONFLICT)
        );

        sqlx::query("UPDATE list_shares SET expires_at=now() WHERE owner_id=$1")
            .bind(owner.id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            send(&failing, &owner, "a@example.com").await,
            Err(StatusCode::BAD_GATEWAY)
        );
        assert_eq!(
            send(&s, &owner, "a@example.com").await,
            Ok(StatusCode::CREATED)
        );
        assert_eq!(
            send(&s, &owner, "a@example.com").await,
            Err(StatusCode::CONFLICT)
        );
    }))
    .await;
    for kind in ["initial", "resend", "success", "failure"] {
        assert_eq!(counts[&("smtp2go".into(), kind.into())], 2);
    }
    for outcome in ["success", "failure"] {
        assert_eq!(counts[&("resend".into(), outcome.into())], 0);
    }

    let original = mailbox.recv().await.unwrap();
    let email = mailbox.recv().await.unwrap();
    assert_ne!(original["text_body"], email["text_body"]);
    assert_eq!(email["to"], json!(["a@example.com"]));
    let token = email["text_body"]
        .as_str()
        .unwrap()
        .split("#invite=")
        .nth(1)
        .unwrap();
    let list = async |who: &Account| {
        catalog(State(s.clone()), Extension(who.clone()))
            .await
            .unwrap()
            .0
    };
    assert_eq!(list(&member).await, json!([]));
    let claim = async |who: &Account| {
        accept(
            State(s.clone()),
            Extension(who.clone()),
            Json(Redemption {
                token: token.into(),
            }),
        )
        .await
    };
    assert_eq!(claim(&owner).await.unwrap_err(), StatusCode::NOT_FOUND);
    let grant = claim(&member).await.unwrap().0["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(claim(&outsider).await.unwrap_err(), StatusCode::NOT_FOUND);
    assert_eq!(list(&member).await[0]["owned"], false);
    assert_eq!(list(&owner).await[0]["pending"], false);
    let get =
        async |who: &Account| read(State(s.clone()), Extension(who.clone()), Path(grant)).await;
    assert_eq!(get(&outsider).await.unwrap_err(), StatusCode::NOT_FOUND);
    let snapshot = get(&member).await.unwrap().0;
    assert_eq!(snapshot["tasks"].as_array().unwrap().len(), 1);
    let visible = snapshot["tasks"][0].clone();
    assert!(visible["successorId"].is_null());
    let put = async |revision, tasks| {
        save(
            State(s.clone()),
            Extension(member.clone()),
            Path(grant),
            Json(TaskUpdate { revision, tasks }),
        )
        .await
    };
    assert_eq!(
        put(0, vec![private.clone()]).await.unwrap_err(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        put(0, vec![task("private", "work")]).await.unwrap_err(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut reopened = visible.clone();
    reopened["completedAt"] = Value::Null;
    assert_eq!(
        put(0, vec![reopened]).await.unwrap_err(),
        StatusCode::CONFLICT
    );
    let mut huge = task("large", "work");
    huge["notes"] = json!("x".repeat(WORKSPACE_LIMIT));
    assert_eq!(
        put(0, vec![huge]).await.unwrap_err(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let updated = put(0, vec![visible, task("added", "work")])
        .await
        .unwrap()
        .0;
    assert_eq!(updated["tasks"][1]["id"], "added");
    assert_eq!(put(0, vec![]).await.unwrap_err(), StatusCode::CONFLICT);
    let saved = sqlx::query_scalar::<_, Value>(
        "SELECT document FROM account_workspaces WHERE account_id=$1",
    )
    .bind(owner.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(saved["tasks"][0], series);
    assert_eq!(saved["tasks"][1], private);
    assert!(put(1, vec![]).await.is_ok());
    assert_eq!(
        revoke(State(s.clone()), Extension(member.clone()), Path(grant)).await,
        Err(StatusCode::NOT_FOUND)
    );
    revoke(State(s.clone()), Extension(owner.clone()), Path(grant))
        .await
        .unwrap();
    assert_eq!(get(&member).await.unwrap_err(), StatusCode::NOT_FOUND);
    assert_eq!(
        send(&s, &owner, "a@example.com").await,
        Ok(StatusCode::CREATED)
    );
    sqlx::query("UPDATE account_workspaces SET document=jsonb_set(document,'{lists}','[]') WHERE account_id=$1")
        .bind(owner.id).execute(&pool).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM list_shares")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    sqlx::query("UPDATE account_workspaces SET document=$2 WHERE account_id=$1")
        .bind(owner.id)
        .bind(&doc)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO account_workspaces(account_id) VALUES($1),($2)")
        .bind(member.id)
        .bind(outsider.id)
        .execute(&pool)
        .await
        .unwrap();
    for command in ["maintenance", "convert", "rows"] {
        crate::sync::operate(&pool, command).await.unwrap();
    }
    assert_eq!(
        send(&s, &owner, "row@example.com").await,
        Ok(StatusCode::CREATED)
    );
    assert_eq!(list(&owner).await[0]["name"], "Work");
    server.abort();
}
