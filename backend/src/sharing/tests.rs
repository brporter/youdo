use super::*;
use axum::routing::post;

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn share_and_revoke(pool: PgPool) {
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

    sqlx::query("INSERT INTO account_workspaces(account_id) VALUES($1)")
        .bind(owner.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        r#"INSERT INTO workspace_lists(owner_id,id,version,position,value,content_version)
        VALUES($1,'work',1,1024,'{"id":"work","name":"Work","sort":"manual","groupId":""}',1)"#,
    )
    .bind(owner.id)
    .execute(&pool)
    .await
    .unwrap();

    let (send, mut mailbox) = tokio::sync::mpsc::channel(4);
    let delivery_pool = pool.clone();
    let mail = Router::new()
        .route(
            "/emails",
            post(move |Json(body): Json<Value>| {
                let send = send.clone();
                let pool = delivery_pool.clone();
                async move {
                    let published: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT FROM list_shares WHERE expires_at > now())",
                    )
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                    assert!(published, "delivery preceded commit");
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
        json!(
            sync::normalized_catalog(&mut pool.acquire().await.unwrap(), who.id)
                .await
                .unwrap()
        )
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
    assert_eq!(
        revoke(State(s.clone()), Extension(member.clone()), Path(grant)).await,
        Err(StatusCode::NOT_FOUND)
    );
    revoke(State(s.clone()), Extension(owner.clone()), Path(grant))
        .await
        .unwrap();
    assert_eq!(
        send(&s, &owner, "a@example.com").await,
        Ok(StatusCode::CREATED)
    );
    sqlx::query("DELETE FROM workspace_lists WHERE owner_id=$1")
        .bind(owner.id)
        .execute(&pool)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM list_shares")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    server.abort();
}
