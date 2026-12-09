use super::*;
use axum::{
    Form, Json, Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    routing::{get, post},
};
use openidconnect::{
    Audience, EmptyAdditionalClaims, PrivateSigningKey, StandardClaims, SubjectIdentifier,
    core::{CoreIdToken, CoreIdTokenClaims, CoreRsaPrivateSigningKey},
};
use rsa::{
    RsaPrivateKey,
    pkcs1::{EncodeRsaPrivateKey, LineEnding},
    rand_core::OsRng,
};
use sqlx::PgPool;
use std::{collections::HashMap, sync::Arc};
use tower::ServiceExt;

fn provider(name: &'static str, tenant: Option<&str>) -> OidcResult<Provider> {
    Provider::configured(
        name,
        "https://youdo.example",
        Some("client".into()),
        Some("secret".into()),
        tenant.map(str::to_owned),
    )
    .and_then(|p| p.ok_or("expected provider"))
}

#[test]
fn config_requires_complete_credentials_and_limits_authorities() {
    assert!(
        Provider::configured("google", "", None, None, None)
            .unwrap()
            .is_none()
    );
    assert!(Provider::configured("google", "", None, Some("s".into()), None).is_err());
    assert!(provider("unknown", None).is_err());
    assert!(provider("microsoft", Some("bad")).is_err());
    for name in ["apple", "google", "microsoft"] {
        assert!(provider(name, None).is_ok());
    }
    assert!(
        !provider("microsoft", Some("9188040d-6c67-4c5b-b112-36a304b66dad"))
            .unwrap()
            .tenant_template
    );
    assert!(microsoft_keys(&json!({}), "issuer").is_err());
    for token in ["", "a.%.c", "a.e30.c"] {
        assert!(microsoft_issuer(token, "common").is_err());
    }
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn login_binds_the_provider_response_to_the_browser_and_creates_a_session(pool: PgPool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let pem = RsaPrivateKey::new(&mut OsRng, 2048)
        .unwrap()
        .to_pkcs1_pem(LineEnding::LF)
        .unwrap();
    let signing_key = Arc::new(CoreRsaPrivateSigningKey::from_pem(&pem, None).unwrap());
    let mut jwks = json!({"keys":[signing_key.as_verification_key()]});
    jwks["keys"][0]["issuer"] = json!(MS_TEMPLATE);
    let metadata = json!({
        "issuer":issuer, "authorization_endpoint":format!("{issuer}/authorize"),
        "token_endpoint":format!("{issuer}/token"), "jwks_uri":format!("{issuer}/keys"),
        "response_types_supported":["code"], "subject_types_supported":["public"],
        "id_token_signing_alg_values_supported":["RS256"]
    });
    let nonce = Arc::new(Mutex::new(String::new()));
    let expected_nonce = nonce.clone();
    let token_issuer = issuer.clone();
    let tokens = post(
        move |Form(fields): Form<HashMap<String, String>>| async move {
            let subject = if fields["code"] == "empty-subject" {
                ""
            } else {
                "subject"
            };
            assert_eq!(fields["client_id"], "client");
            assert_eq!(fields["client_secret"], "secret");
            if fields["redirect_uri"].ends_with("/apple/callback") {
                assert!(!fields.contains_key("code_verifier"));
            } else {
                assert!(fields["code_verifier"].len() >= 43);
            }
            let now = chrono::DateTime::from(std::time::SystemTime::now());
            let claims = CoreIdTokenClaims::new(
                IssuerUrl::new(token_issuer).unwrap(),
                vec![Audience::new("client".into())],
                now + chrono::Duration::minutes(5),
                now,
                StandardClaims::new(SubjectIdentifier::new(subject.into())),
                EmptyAdditionalClaims {},
            )
            .set_nonce(Some(Nonce::new(expected_nonce.lock().await.clone())));
            let token = CoreIdToken::new(
                claims,
                signing_key.as_ref(),
                CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
                None,
                None,
            )
            .unwrap();
            Json(json!({"access_token":"test","token_type":"Bearer","id_token":token.to_string()}))
        },
    );
    let mut common_metadata = metadata.clone();
    common_metadata["issuer"] = json!(MS_TEMPLATE);
    let mock = Router::new()
        .route(
            "/common/.well-known/openid-configuration",
            get(async move || Json(common_metadata)),
        )
        .route(
            "/.well-known/openid-configuration",
            get(async move || Json(metadata)),
        )
        .route("/keys", get(async move || Json(jwks)))
        .route("/token", tokens);
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let mut google = provider("google", None).unwrap();
    google.issuer = issuer.clone();
    let mut apple = provider("apple", None).unwrap();
    apple.issuer = issuer.clone();
    let mut microsoft =
        provider("microsoft", Some("9188040d-6c67-4c5b-b112-36a304b66dad")).unwrap();
    microsoft.issuer = issuer.clone();
    let mut common = provider("microsoft", None).unwrap();
    common.issuer = issuer.clone();
    assert_eq!(
        common.metadata().await.err(),
        Some("unexpected Microsoft discovery issuer")
    );
    common.issuer = format!("{issuer}/common");
    assert_eq!(
        common
            .verify("test-code".into(), String::new(), Some("a".repeat(43)))
            .await
            .err(),
        Some("invalid tenant ID")
    );
    assert_eq!(
        microsoft
            .verify("empty-subject".into(), String::new(), Some("a".repeat(43)))
            .await
            .err(),
        Some("ID token has an empty subject")
    );
    let mut offline = provider("google", None).unwrap();
    offline.name = "offline";
    offline.issuer = format!("{issuer}/missing");
    let auth = crate::auth::Auth {
        pool: pool.clone(),
        origin: "https://youdo.example".into(),
        development_login: false,
        legacy_key: None,
        providers: Arc::new(vec![google, apple, microsoft, offline]),
    };
    let app = crate::app_router(auth, ".");
    let get = async |url: &str, cookie: &str| {
        app.clone()
            .oneshot(
                Request::builder()
                    .uri(url)
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    };
    let start = get("/auth/google/start", "").await;
    let cookie = start.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let redirect =
        reqwest::Url::parse(start.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let params: HashMap<_, _> = redirect.query_pairs().collect();
    assert_eq!(params["code_challenge_method"], "S256");
    *nonce.lock().await = params["nonce"].to_string();
    let callback = format!(
        "/auth/google/callback?code=test-code&state={}",
        params["state"]
    );
    let stale = get("/auth/google/callback?state=stale", cookie).await;
    assert_eq!(stale.headers()[header::LOCATION], "/?auth=failed");
    assert!(!stale.headers().contains_key(header::SET_COOKIE));
    let complete = get(&callback, cookie).await;
    assert_eq!(complete.headers()[header::LOCATION], "/?auth=complete");
    let session = complete
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("__Host-youdo-session="))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let info: Value = serde_json::from_slice(
        &to_bytes(get("/api/session", session).await.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(info["account"]["provider"], "google");
    assert_eq!(
        get(&callback, cookie).await.headers()[header::LOCATION],
        "/?auth=failed"
    );
    let apple = get("/auth/apple/start", "").await;
    assert!(
        apple.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .contains("response_mode=form_post")
    );
    assert!(
        apple.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("SameSite=None")
    );
    assert_eq!(
        get("/auth/apple/callback", "").await.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    let form = async |path: &str, state: &str, cookie: &str| {
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header(header::COOKIE, cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("code=test-code&state={state}")))
                    .unwrap(),
            )
            .await
            .unwrap()
    };
    assert_eq!(
        form("/auth/google/callback", "unused", "").await.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    let redirect =
        reqwest::Url::parse(apple.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let params: HashMap<_, _> = redirect.query_pairs().collect();
    *nonce.lock().await = params["nonce"].to_string();
    let cookie = apple.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert_eq!(
        form("/auth/apple/callback", &params["state"], cookie)
            .await
            .headers()[header::LOCATION],
        "/?auth=complete"
    );
    let ms = get("/auth/microsoft/start", "").await;
    let redirect = reqwest::Url::parse(ms.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let params: HashMap<_, _> = redirect.query_pairs().collect();
    let cookie = ms.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    // A correctly signed response for another login still has the wrong nonce.
    assert_eq!(
        get(
            &format!(
                "/auth/microsoft/callback?code=test-code&state={}",
                params["state"]
            ),
            cookie
        )
        .await
        .headers()[header::LOCATION],
        "/?auth=failed"
    );
    assert_eq!(
        get("/auth/offline/start", "").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    sqlx::query("INSERT INTO login_attempts (state_hash,provider,nonce,expires_at)
        SELECT convert_to(i::text,'UTF8'),'google','n',now()+interval '1 minute' FROM generate_series(1,2000) i")
        .execute(&pool).await.unwrap();
    assert_eq!(
        get("/auth/google/start", "").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    server.abort();
}
