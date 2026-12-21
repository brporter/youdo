use super::*;
use axum::Extension;

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn deletion_checks_reauthenticated_identity_and_leaves_a_receipt(pool: PgPool) {
    sqlx::query("INSERT INTO accounts(provider,issuer,subject) VALUES ('microsoft','issuer','owner'),('apple','issuer','other')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO account_workspaces(account_id) VALUES (1),(2)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE workspace SET claimed_by=1 WHERE singleton")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sessions(token_hash,account_id,expires_at) VALUES ($1,1,now()+interval '1 day')")
        .bind(digest("session").as_slice()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO native_sessions(token_hash,account_id,expires_at) VALUES ($1,1,now()+interval '1 day')")
        .bind(digest("native").as_slice()).execute(&pool).await.unwrap();
    let auth = Auth {
        pool: pool.clone(),
        providers: Arc::new(vec![
            Provider::test_provider("microsoft"),
            Provider::test_provider("apple"),
        ]),
        origin: "https://youdo.test".into(),
        base_path: String::new(),
        development_login: false,
        legacy_key: None,
    };
    let owner = Account {
        id: 1,
        provider: "microsoft".into(),
    };
    let receipt = prepare(State(auth.clone()), Extension(owner))
        .await
        .unwrap()
        .0;
    for _ in 0..2 {
        let _ = prepare(
            State(auth.clone()),
            Extension(Account {
                id: 1,
                provider: "microsoft".into(),
            }),
        )
        .await
        .unwrap();
    }
    assert!(matches!(
        prepare(
            State(auth.clone()),
            Extension(Account {
                id: 1,
                provider: "microsoft".into()
            })
        )
        .await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    ));
    let receipt_headers = |claim: &str| {
        HeaderMap::from_iter([(
            header::HeaderName::from_static("x-youdo-deletion-claim"),
            claim.parse().unwrap(),
        )])
    };
    assert!(
        !status(
            State(auth.clone()),
            Path(receipt.id.clone()),
            receipt_headers(&receipt.claim)
        )
        .await
        .unwrap()
        .completed
    );
    assert!(matches!(
        status(
            State(auth.clone()),
            Path(receipt.id.clone()),
            receipt_headers(&"A".repeat(43))
        )
        .await,
        Err(StatusCode::NOT_FOUND)
    ));
    let identity = |subject: &str| VerifiedIdentity {
        issuer: "issuer".into(),
        subject: subject.into(),
        email: None,
        verified: false,
        revocation_token: None,
    };
    assert_eq!(
        apply(
            &auth,
            &receipt.id,
            auth.provider("microsoft").unwrap(),
            identity("other")
        )
        .await,
        Err(StatusCode::UNAUTHORIZED)
    );
    assert_eq!(
        apply(
            &auth,
            &receipt.id,
            auth.provider("microsoft").unwrap(),
            identity("owner")
        )
        .await,
        Ok(())
    );
    assert!(
        status(
            State(auth.clone()),
            Path(receipt.id.clone()),
            receipt_headers(&receipt.claim)
        )
        .await
        .unwrap()
        .completed
    );
    assert_eq!(
        apply(
            &auth,
            &receipt.id,
            auth.provider("microsoft").unwrap(),
            identity("owner")
        )
        .await,
        Err(StatusCode::UNAUTHORIZED)
    );
    let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM accounts),
        (SELECT count(*) FROM account_workspaces), (SELECT count(*) FROM workspace),
        (SELECT count(*) FROM sessions), (SELECT count(*) FROM native_sessions)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (1, 1, 0, 0, 0));

    let apple = Account {
        id: 2,
        provider: "apple".into(),
    };
    let apple_receipt = prepare(State(auth.clone()), Extension(apple))
        .await
        .unwrap()
        .0;
    apply(
        &auth,
        &apple_receipt.id,
        auth.provider("apple").unwrap(),
        identity("other"),
    )
    .await
    .unwrap();
    let complete = status(
        State(auth),
        Path(apple_receipt.id),
        receipt_headers(&apple_receipt.claim),
    )
    .await
    .unwrap()
    .0;
    assert!(complete.completed);
    assert_eq!(complete.apple_revoked, Some(false));
}

#[test]
fn google_supports_deletion() {
    assert_eq!(require_supported_provider("google"), Ok(()));
    assert!(require_supported_provider("development").is_err());
}
