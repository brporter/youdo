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
        pool: pool.clone(),
        providers: Arc::new(vec![]),
        legacy_key: Some(digest("transfer-key")),
    };
    let original = auth
        .session("google", "issuer", "first", None)
        .await
        .unwrap();
    let token = auth
        .session("google", "issuer", "first", Some(&original))
        .await
        .unwrap();
    let other = auth
        .session("google", "issuer", "second", None)
        .await
        .unwrap();
    let app = crate::app_router(auth, ".");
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
