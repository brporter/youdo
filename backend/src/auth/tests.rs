use super::*;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::{Value, json};
use tower::ServiceExt;

#[test]
fn session_credentials_and_cookie_attributes() {
    let token = new_session().unwrap();
    assert_eq!(URL_SAFE_NO_PAD.decode(&token).unwrap().len(), 32);
    assert_ne!(new_session().unwrap(), token);
    let session = cookie(SESSION, token, SameSite::Lax, 604800);
    assert_eq!(session.secure(), Some(true));
    assert_eq!(session.http_only(), Some(true));
    assert_eq!(session.domain(), None);
    assert_eq!(session.path(), Some("/"));
    assert_eq!(session.same_site(), Some(SameSite::Lax));
    assert_eq!(remove(SESSION).max_age().unwrap().whole_seconds(), 0);
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn account_lifecycle_and_atomic_workspace_updates(pool: PgPool) {
    let auth = Auth {
        origin: "https://youdo.example".into(),
        base_path: String::new(),
        pool: pool.clone(),
        providers: Arc::new(vec![]),
        development_login: false,
        legacy_key: Some(digest("transfer-key")),
    };
    let original = auth
        .session("google", "issuer", "first", None, None)
        .await
        .unwrap();
    let token = auth
        .session("google", "issuer", "first", Some(&original), None)
        .await
        .unwrap();
    let other = auth
        .session("google", "issuer", "second", None, None)
        .await
        .unwrap();
    let (app, trace) = crate::telemetry::trace_app(auth);
    let request =
        async |method: &str, path: &str, token: &str, account: &str, origin: &str, body: Value| {
            app.clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header(header::COOKIE, format!("{SESSION}={token}"))
                        .header(header::ORIGIN, origin)
                        .header("x-youdo-account", account)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap()
        };
    let json_body = async |response: Response| -> Value {
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap()
    };
    let origin = "https://youdo.example";
    let account =
        json_body(request("GET", "/api/session", &token, "", origin, Value::Null).await).await;
    let id = account["account"]["id"].as_str().unwrap();
    assert_eq!(account["account"]["provider"], "google");
    let read =
        async |token: &str| request("GET", "/api/workspace", token, id, origin, Value::Null).await;
    trace(
        "GET /api/session",
        &["auth.session", "db.acquire", "db.session.lookup"],
    );
    assert_eq!(read(&original).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(read(&other).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(json_body(read(&token).await).await["revision"], 0);
    assert_eq!(
        request("GET", "/ready", "", "", "", Value::Null)
            .await
            .status(),
        StatusCode::OK
    );

    let claim = async |key: &str| {
        request(
            "POST",
            "/api/workspace/claim",
            &token,
            id,
            origin,
            json!({"key":key}),
        )
        .await
    };
    assert_eq!(claim("wrong").await.status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE workspace SET document = '{}'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        claim("transfer-key").await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let workspace = json!({"groups":[{"id":"g","name":"Group"}],"lists":[],"tasks":[]});
    sqlx::query("UPDATE workspace SET document = $1")
        .bind(&workspace)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        json_body(claim("transfer-key").await).await["workspace"],
        workspace
    );
    assert_eq!(claim("transfer-key").await.status(), StatusCode::CONFLICT);

    let update = json!({"baseRevision":1,"workspace":workspace});
    let put = async |origin: &str, body: Value| {
        request("PUT", "/api/workspace", &token, id, origin, body).await
    };
    assert_eq!(
        put("", update.clone()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        put(origin, json!({"baseRevision":-1,"workspace":workspace}))
            .await
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        json_body(put(origin, update.clone()).await).await["revision"],
        2
    );
    trace("GET /ready", &["db.acquire", "db.ready"]);
    trace(
        "PUT /api/workspace",
        &[
            "http.decode_json",
            "workspace.validate",
            "http.serialize_json",
        ],
    );
    assert_eq!(put(origin, update).await.status(), StatusCode::CONFLICT);
    assert_eq!(
        request("POST", "/auth/logout", &other, id, origin, Value::Null)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request("POST", "/auth/logout", &token, id, origin, Value::Null)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(read(&token).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        request("POST", "/auth/logout", "", "", origin, Value::Null)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
}

#[cfg(debug_assertions)]
#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn development_sign_in_requires_opt_in_and_same_origin(pool: PgPool) {
    let origin = "http://127.0.0.1:5173";
    let mut auth = Auth {
        pool,
        origin: origin.into(),
        base_path: String::new(),
        development_login: false,
        legacy_key: None,
        providers: Arc::new(vec![]),
    };
    let request = |origin| {
        Request::post("/auth/development")
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        crate::app_router(auth.clone(), ".", crate::SiteOptions::default())
            .oneshot(request(origin))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    auth.development_login = true;
    assert_eq!(
        crate::app_router(auth.clone(), ".", crate::SiteOptions::default())
            .oneshot(request("https://other.example"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let response = crate::app_router(auth.clone(), ".", crate::SiteOptions::default())
        .oneshot(request(origin))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/?auth=complete");
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let request = || {
        Request::get("/api/session")
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap()
    };
    let response = crate::app_router(auth.clone(), ".", crate::SiteOptions::default())
        .oneshot(request())
        .await
        .unwrap();
    let session: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(session["account"]["provider"], "development");
    assert_eq!(session["developmentLogin"], true);
    auth.development_login = false;
    let response = crate::app_router(auth, ".", crate::SiteOptions::default())
        .oneshot(request())
        .await
        .unwrap();
    let session: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(session["account"], Value::Null);
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn signup_total_tracks_commits_and_preserves_roles(pool: PgPool) {
    async fn total(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT total FROM telemetry_signup_total WHERE singleton")
            .fetch_one(pool)
            .await
            .unwrap()
    }
    async fn sign_in(pool: &PgPool, provider: &str, subject: &str) -> i64 {
        let mut tx = pool.begin().await.unwrap();
        let id = Auth::ensure_account(&mut tx, provider, "fixture", subject)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        id
    }
    assert_eq!(total(&pool).await, 0);
    let (one, two) = tokio::join!(
        sign_in(&pool, "google", "same"),
        sign_in(&pool, "google", "same")
    );
    assert_eq!(one, two);
    assert_eq!(total(&pool).await, 1);
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT admin FROM accounts WHERE id=$1")
            .bind(one)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE accounts SET admin=true WHERE id=$1")
        .bind(one)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(sign_in(&pool, "google", "same").await, one);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT admin FROM accounts WHERE id=$1")
            .bind(one)
            .fetch_one(&pool)
            .await
            .unwrap()
    );

    let mut rolled_back = pool.begin().await.unwrap();
    Auth::ensure_account(&mut rolled_back, "apple", "fixture", "rollback")
        .await
        .unwrap();
    rolled_back.rollback().await.unwrap();
    assert_eq!(total(&pool).await, 1);
    sqlx::query("DELETE FROM accounts WHERE id=$1")
        .bind(one)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(total(&pool).await, 1);
    assert_ne!(sign_in(&pool, "google", "same").await, one);
    sign_in(&pool, "development", "developer").await;
    assert_eq!(total(&pool).await, 2);
}

#[test]
fn google_supports_native_login() {
    let attempt = native::Initiate {
        challenge: new_session().unwrap(),
        state: new_session().unwrap(),
    };
    assert_eq!(attempt.validate("google"), Ok(()));
    assert!(attempt.validate("development").is_err());
}
