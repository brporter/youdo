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
            legacy_key: None,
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
                    .uri("/api/workspace")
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
    let account = auth::Account {
        id: 1,
        provider: "google".into(),
    };
    assert_eq!(
        read_workspace(State(pool), Extension(account))
            .await
            .unwrap_err(),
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
            legacy_key: None,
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
        ("GET", "/api/workspace", 401),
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
async fn both_listeners_stop_after_shutdown_signal() {
    use tokio::net::TcpListener;
    let app = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = gate.local_addr().unwrap();
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap();
    let auth = auth::Auth {
        pool,
        origin: "https://youdo.example".into(),
        base_path: String::new(),
        development_login: false,
        legacy_key: None,
        providers: Arc::default(),
    };
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(serve(
        app,
        Router::new(),
        (
            Some(gate),
            auth.clone(),
            false,
            telemetry::Telemetry::default(),
        ),
        stopped,
    ));
    let response = reqwest::get(format!("http://{addr}/internal/dashboard-auth"))
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
    stop.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let app = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_, stopped) = tokio::sync::watch::channel(true);
    serve(
        app,
        Router::new(),
        (None, auth, false, telemetry::Telemetry::default()),
        stopped,
    )
    .await
    .unwrap();
}
