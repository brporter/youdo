use super::*;
use axum::{body::Body, http::Method};
use tower::ServiceExt;

#[tokio::test]
async fn public_site_and_private_api_have_separate_access_controls() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused:unused@127.0.0.1/unused")
        .unwrap();
    let app = app_router(
        auth::Auth {
            pool,
            origin: "https://youdo.example".into(),
            base_path: String::new(),
            development_login: false,
            providers: Arc::new(Vec::new()),
        },
        concat!(env!("CARGO_MANIFEST_DIR"), "/.."),
        crate::SiteOptions::default(),
    );
    for path in ["/", "/index.html", "/health"] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
    }
    let logout = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/logout")
                .header(header::ORIGIN, "https://youdo.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::NO_CONTENT);
    let unknown = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/missing")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    for method in [Method::GET, Method::PUT] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri("/api/v2/tasks/test")
                    .header(header::AUTHORIZATION, "Bearer wrong-key")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
    }
}

#[tokio::test]
async fn unavailable_database_fails_closed() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap();
    pool.close().await;
    assert_eq!(
        ready(State(pool.clone())).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn response_request_ids() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://localhost/unused")
        .unwrap();
    let app = app_router(
        auth::Auth {
            pool,
            origin: "https://getyoudo.com".into(),
            base_path: String::new(),

            development_login: false,
            providers: Arc::new(vec![]),
        },
        ".",
        crate::SiteOptions::default(),
    );
    let mut ids = std::collections::HashSet::new();
    for (method, path, status) in [
        ("GET", "/health", 200),
        ("POST", "/health", 405),
        ("HEAD", "/health", 200),
        ("GET", "/api/v2/snapshot", 401),
        ("GET", "/api/unknown", 404),
        ("GET", "/auth/unknown", 404),
        ("GET", "/admin/telemetry/", 404),
        ("GET", "/admin/telemetry/api/user", 404),
        ("GET", "/internal/dashboard-auth", 404),
        ("GET", "/missing-static-file", 404),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("x-request-id", "spoofed")
                    .header(
                        "traceparent",
                        "00-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbb-01",
                    )
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        let id = response.headers()["x-request-id"].to_str().unwrap();
        assert_eq!(id.len(), 32);
        assert!(
            id.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert!(ids.insert(id.to_owned()));
    }
}

#[tokio::test]
async fn listener_stops_after_shutdown_signal() {
    let app = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(serve_listener(app, Router::new(), stopped));
    stop.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn only_item_sync(pool: PgPool) {
    let mode: String = sqlx::query_scalar("SELECT mode FROM sync_deployment")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(mode, "rows");
    let app = app_router(
        auth::Auth {
            pool,
            origin: "https://youdo.example".into(),
            base_path: String::new(),
            development_login: false,
            providers: Arc::new(Vec::new()),
        },
        ".",
        SiteOptions::default(),
    );
    for (method, path) in [
        (Method::GET, "/api/workspace"),
        (Method::PUT, "/api/workspace"),
        (Method::POST, "/api/workspace/claim"),
        (Method::POST, "/api/v2/claim"),
        (Method::GET, "/api/v2/capabilities"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn upgrade_preserves_items(pool: PgPool) {
    // Exercise the upgrade from the previous schema, including failed attempts.
    let migrations = sqlx::migrate!();
    for migration in migrations.iter().take_while(|m| m.version < 10) {
        sqlx::raw_sql(migration.sql.clone())
            .execute(&pool)
            .await
            .unwrap();
    }
    let upgrade = async || {
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(include_str!("../migrations/0010_item_sync_only.sql"))
            .execute(&mut *tx)
            .await?;
        tx.commit().await
    };
    sqlx::query(r#"UPDATE workspace SET document='{"groups":[{"id":"g","name":"Home"}],"lists":[],"tasks":[]}'"#)
        .execute(&pool).await.unwrap();
    assert!(upgrade().await.unwrap_err().to_string().contains("Claim"));
    sqlx::raw_sql("INSERT INTO accounts(provider,issuer,subject) VALUES ('google','test','owner');
        INSERT INTO account_workspaces(account_id,revision,document) SELECT 1,1,document FROM workspace;
        UPDATE workspace SET claimed_by=1").execute(&pool).await.unwrap();
    assert!(upgrade().await.unwrap_err().to_string().contains("Convert"));
    sqlx::raw_sql(
        "INSERT INTO workspace_groups(owner_id,id,version,position,value)
        SELECT 1,'g',1,1024,document->'groups'->0 FROM account_workspaces;
        UPDATE account_workspaces SET storage_version=2;
        UPDATE sync_deployment SET mode='rows'",
    )
    .execute(&pool)
    .await
    .unwrap();
    upgrade().await.unwrap();
    let data = sync::assemble(&mut pool.acquire().await.unwrap(), 1)
        .await
        .unwrap();
    assert_eq!(data["groups"][0]["name"], "Home");
}
