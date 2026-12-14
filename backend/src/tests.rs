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
