use super::*;

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn catalog_and_maintenance(pool: PgPool) {
    let owner = seed(&pool, &doc(Vec::new(), Vec::new(), Vec::new()), 0).await;
    session(&pool, owner).await;
    let router = app(pool.clone());
    operate(&pool, "maintenance").await.unwrap();
    let client = Client {
        app: router.clone(),
        actor: owner,
    };
    assert_eq!(
        client.get("/api/v2/snapshot", 503).await["error"]["code"],
        "temporarily_unavailable"
    );
    operate(&pool, "resume").await.unwrap();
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
async fn body_and_database_failures(pool: PgPool) {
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
#[ignore = "requires disposable PostgreSQL"]
async fn drain_expired_reads(pool: PgPool) {
    let actor = seed(&pool, &doc(vec![], vec![], vec![]), 1).await;
    sqlx::query(
        "INSERT INTO sync_reads(id,actor_id,owner_id,generation,boundary,expires_at)
        SELECT gen_random_uuid(),$1,$1,gen_random_uuid(),0,now() FROM generate_series(1,41)",
    )
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    cleanup::run(&pool).await.unwrap();
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_reads")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
}
