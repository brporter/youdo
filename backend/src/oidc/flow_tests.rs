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
        "https://youdo.example/brporter",
        Some("client".into()),
        Some(Credentials::Static(
            ClientSecret::new("secret".into()),
            Some(ClientSecret::new("secret".into())),
        )),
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
    assert!(
        Provider::configured(
            "google",
            "",
            None,
            Some(Credentials::Static(ClientSecret::new("s".into()), None)),
            None
        )
        .is_err()
    );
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

fn signed_apple() -> Provider {
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};

    let key = EcdsaKeyPair::generate_pkcs8(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &ring::rand::SystemRandom::new(),
    )
    .unwrap();
    let path = std::env::temp_dir().join(format!("apple-flow-{}.p8", std::process::id()));
    std::fs::File::create_new(&path).unwrap();
    std::fs::write(
        &path,
        pem_rfc7468::encode_string("PRIVATE KEY", pem_rfc7468::LineEnding::LF, key.as_ref())
            .unwrap(),
    )
    .unwrap();
    let provider = Provider::from_settings("apple", "https://youdo.example", |name| {
        Some(
            match name {
                "CLIENT_ID" => "web",
                "IOS_CLIENT_ID" => "ios",
                "TEAM_ID" => "TESTTEAM01",
                "KEY_ID" => "TESTKEY001",
                "PRIVATE_KEY_PATH" => path.to_str().unwrap(),
                _ => "legacy",
            }
            .into(),
        )
    })
    .unwrap()
    .unwrap();
    std::fs::remove_file(path).unwrap();
    provider
}

fn check_credentials(fields: &HashMap<String, String>, id: &str) {
    assert_eq!(fields["client_id"], id);
    if id == "client" {
        assert_eq!(fields["client_secret"], "secret");
        return;
    }

    let claims = fields["client_secret"].split('.').nth(1).unwrap();
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).unwrap()).unwrap();
    assert_eq!(claims["sub"], id);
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
    let native_key = signing_key.clone();
    let tokens = post(
        move |Form(fields): Form<HashMap<String, String>>| async move {
            let subject = if fields["code"] == "empty-subject" {
                ""
            } else if fields["code"] == "other-user" {
                "other"
            } else {
                "subject"
            };
            let id = match fields["code"].as_str() {
                "web" => "web",
                "ios" => "ios",
                _ => "client",
            };
            check_credentials(&fields, id);
            if !fields.contains_key("redirect_uri")
                || fields["redirect_uri"].ends_with("/apple/callback")
            {
                assert!(!fields.contains_key("code_verifier"));
            } else {
                assert!(fields["code_verifier"].len() >= 43);
            }
            let now = chrono::DateTime::from(std::time::SystemTime::now());
            let claims = CoreIdTokenClaims::new(
                IssuerUrl::new(token_issuer).unwrap(),
                vec![Audience::new(id.into())],
                now + chrono::Duration::minutes(5),
                now,
                StandardClaims::new(SubjectIdentifier::new(subject.into()))
                    .set_email(Some(openidconnect::EndUserEmail::new(
                        "signed@example.org".into(),
                    )))
                    .set_email_verified(Some(true)),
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
            let mut response =
                json!({"access_token":"test","token_type":"Bearer","id_token":token.to_string()});
            if id != "client" {
                response["refresh_token"] = json!(id);
            }
            if fields["code"] == "with-refresh" {
                response["refresh_token"] = json!("fresh");
            }
            Json(response)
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
        .route("/token", tokens)
        .route(
            "/revoke",
            post(async |Form(fields): Form<HashMap<String, String>>| {
                if matches!(fields["token"].as_str(), "ios" | "web") {
                    check_credentials(&fields, &fields["token"]);
                    return StatusCode::OK;
                }
                check_credentials(&fields, "client");
                match fields["token_type_hint"].as_str() {
                    "refresh_token" => {
                        assert_eq!(fields["token"], "fresh");
                        StatusCode::OK
                    }
                    "access_token" => {
                        assert_eq!(fields["token"], "test");
                        StatusCode::BAD_REQUEST
                    }
                    _ => panic!("unexpected token type"),
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let mut signed = signed_apple();
    signed.issuer = issuer.clone();
    signed.apple_revocation_url = format!("{issuer}/revoke");
    let web = signed
        .verify("web".into(), String::new(), None, true)
        .await
        .unwrap();
    let app = signed
        .verify_app("ios".into(), String::new())
        .await
        .unwrap();
    for identity in [web, app] {
        assert!(signed.revoke_apple_token(identity.revocation_token).await);
    }
    assert!(!signed.revoke_apple_token(None).await);

    let mut google = provider("google", None).unwrap();
    google.issuer = issuer.clone();
    let mut apple = provider("apple", None).unwrap();
    apple.issuer = issuer.clone();
    apple.apple_revocation_url = format!("{issuer}/revoke");
    for (code, revoked) in [("with-refresh", true), ("test-code", false)] {
        let identity = apple
            .verify(code.into(), String::new(), None, true)
            .await
            .unwrap();
        assert_eq!(
            apple.revoke_apple_token(identity.revocation_token).await,
            revoked
        );
    }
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
            .verify(
                "test-code".into(),
                String::new(),
                Some("a".repeat(43)),
                false
            )
            .await
            .err(),
        Some("invalid tenant ID")
    );
    assert_eq!(
        microsoft
            .verify(
                "empty-subject".into(),
                String::new(),
                Some("a".repeat(43)),
                false
            )
            .await
            .err(),
        Some("ID token has an empty subject")
    );
    apple.ios_id = Some(ClientId::new("client".into()));
    google.ios_id = Some(ClientId::new("another".into()));
    for provider in [&google, &microsoft] {
        assert!(
            provider
                .verify_app("bad".into(), String::new())
                .await
                .is_err()
        );
    }
    let now = chrono::DateTime::from(std::time::SystemTime::now());
    let native_claims = CoreIdTokenClaims::new(
        IssuerUrl::new(issuer.clone()).unwrap(),
        vec![Audience::new("client".into())],
        now + chrono::Duration::minutes(5),
        now,
        StandardClaims::new(SubjectIdentifier::new("app-user".into())),
        EmptyAdditionalClaims {},
    )
    .set_nonce(Some(Nonce::new("fresh".into())));
    let sign = |claims| {
        CoreIdToken::new(
            claims,
            native_key.as_ref(),
            CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
            None,
            None,
        )
        .unwrap()
        .to_string()
    };
    let token = sign(native_claims.clone());
    assert!(
        microsoft
            .verify_app(token.clone(), "fresh".into())
            .await
            .is_ok()
    );
    assert!(google.verify_app(token, "fresh".into()).await.is_err());
    let presented = sign(native_claims.set_authorized_party(google.ios_id.clone()));
    assert!(google.verify_app(presented, "fresh".into()).await.is_ok());
    *google.metadata.lock().await = None;
    let mut offline = provider("google", None).unwrap();
    offline.name = "offline";
    offline.issuer = format!("{issuer}/missing");
    let auth = crate::auth::Auth {
        pool: pool.clone(),
        origin: "https://youdo.example".into(),
        base_path: "/brporter".into(),
        development_login: false,
        legacy_key: None,
        providers: Arc::new(vec![google, apple, microsoft, offline]),
    };
    let (app, trace) = crate::telemetry::trace_app(auth);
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
    assert_eq!(
        params["redirect_uri"],
        "https://youdo.example/brporter/auth/google/callback"
    );
    *nonce.lock().await = params["nonce"].to_string();
    let callback = format!(
        "/auth/google/callback?code=test-code&state={}",
        params["state"]
    );
    let stale = get("/auth/google/callback?state=stale", cookie).await;
    assert_eq!(stale.headers()[header::LOCATION], "/brporter/?auth=failed");
    assert!(!stale.headers().contains_key(header::SET_COOKIE));
    let complete = get(&callback, cookie).await;
    assert_eq!(
        complete.headers()[header::LOCATION],
        "/brporter/?auth=complete"
    );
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
        "/brporter/?auth=failed"
    );
    let google_account = info["account"]["id"].as_str().unwrap();
    let api = async |path: &str, payload: Value| {
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, session)
                    .header(header::ORIGIN, "https://youdo.example")
                    .header("x-youdo-account", google_account)
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    };
    let body_json = async |response: axum::response::Response| -> Value {
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap()
    };
    let ticket = body_json(api("/api/v1/sign-ins/microsoft", json!({})).await).await;
    let link = format!("/auth/link/{}", ticket["id"].as_str().unwrap());
    let mut attempt = get(&link, "").await;
    assert_eq!(get(&link, "").await.status(), StatusCode::NOT_FOUND);
    for method in ["google", "microsoft"] {
        let url =
            reqwest::Url::parse(attempt.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        let fields: HashMap<_, _> = url.query_pairs().collect();
        *nonce.lock().await = fields["nonce"].to_string();
        let cookie = attempt.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        attempt = get(
            &format!(
                "/auth/{method}/callback?code=test-code&state={}",
                fields["state"]
            ),
            cookie,
        )
        .await;
    }
    assert_eq!(
        attempt.headers()[header::LOCATION],
        "https://youdo.example/brporter/auth/link/complete"
    );
    assert_eq!(
        get("/auth/link/complete", "").await.status(),
        StatusCode::OK
    );
    let pending = body_json(api("/api/v1/sign-ins", ticket).await).await;
    assert_eq!(pending["target"], "microsoft");

    let endpoint = "/api/v1/ios/apple/challenge";
    assert_eq!(
        api(endpoint, json!({"challenge":"invalid"})).await.status(),
        StatusCode::BAD_REQUEST
    );
    let secret = crate::auth::new_session().unwrap();
    let attempt = body_json(
        api(
            endpoint,
            json!({"challenge":URL_SAFE_NO_PAD.encode(crate::auth::digest(&secret))}),
        )
        .await,
    )
    .await;
    *nonce.lock().await = attempt["nonce"].as_str().unwrap().to_owned();
    let proof = json!({"proof":"test-code","verifier":secret,"nonce":attempt["nonce"]});
    let login = "/api/v1/ios/apple/login";
    assert_eq!(
        body_json(api(login, proof.clone()).await).await["account"]["provider"],
        "apple"
    );
    assert_eq!(api(login, proof).await.status(), StatusCode::UNAUTHORIZED);
    let create_deletion = |session: &str, account: &str| {
        app.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/account-deletions")
                .header(header::COOKIE, session)
                .header(header::ORIGIN, "https://youdo.example")
                .header("x-youdo-account", account)
                .body(Body::empty())
                .unwrap(),
        )
    };
    assert_eq!(
        create_deletion(session, google_account)
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let ms_login = get("/auth/microsoft/start", "").await;
    let ms_url =
        reqwest::Url::parse(ms_login.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let ms_params: HashMap<_, _> = ms_url.query_pairs().collect();
    *nonce.lock().await = ms_params["nonce"].to_string();
    let ms_cookie = ms_login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let ms_complete = get(
        &format!(
            "/auth/microsoft/callback?code=test-code&state={}",
            ms_params["state"]
        ),
        ms_cookie,
    )
    .await;
    let session = ms_complete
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
    let response = create_deletion(session, info["account"]["id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let receipt: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let id = receipt["id"].as_str().unwrap();
    let deletion_failure = "https://youdo.example/brporter/auth/delete/complete?error=auth_failed";
    let wrong = get(&format!("/auth/delete/{id}"), "").await;
    let url = reqwest::Url::parse(wrong.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let params: HashMap<_, _> = url.query_pairs().collect();
    *nonce.lock().await = params["nonce"].to_string();
    let cookie = wrong.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let rejected = get(
        &format!(
            "/auth/microsoft/callback?code=other-user&state={}",
            params["state"]
        ),
        cookie,
    )
    .await;
    assert_eq!(rejected.headers()[header::LOCATION], deletion_failure);

    let deletion = get(&format!("/auth/delete/{id}"), "").await;
    let browser = deletion.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let reauth =
        reqwest::Url::parse(deletion.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let reauth: HashMap<_, _> = reauth.query_pairs().collect();
    *nonce.lock().await = reauth["nonce"].to_string();
    let verify = get(
        &format!(
            "/auth/microsoft/callback?code=test-code&state={}",
            reauth["state"]
        ),
        browser,
    )
    .await;
    assert_eq!(
        verify.headers()[header::LOCATION],
        "https://youdo.example/brporter/auth/delete/complete"
    );
    let status = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/account-deletions/{id}"))
                .header("x-youdo-deletion-claim", receipt["claim"].as_str().unwrap())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status: Value =
        serde_json::from_slice(&to_bytes(status.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(status["completed"], true);
    let sign_in: Value = serde_json::from_slice(
        &to_bytes(get("/api/session", session).await.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(sign_in["account"].is_null());

    assert_eq!(
        get("/auth/delete/complete", "").await.status(),
        StatusCode::OK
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
        "/brporter/?auth=complete"
    );
    let removed_legacy_cache = sqlx::query_scalar::<_, i64>(
        "DELETE FROM account_workspaces WHERE account_id IN
        (SELECT id FROM accounts WHERE provider='apple') RETURNING account_id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let token = URL_SAFE_NO_PAD.encode([9; 32]);
    sqlx::query("INSERT INTO sessions(token_hash,account_id,expires_at) VALUES ($1,$2,now()+interval '1 minute')")
        .bind(crate::auth::digest(&token).as_slice()).bind(removed_legacy_cache).execute(&pool).await.unwrap();
    let result = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/workspace")
                .header(header::COOKIE, format!("__Host-youdo-session={token}"))
                .header("x-youdo-account", removed_legacy_cache.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::NOT_FOUND);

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
        "/brporter/?auth=failed"
    );
    let verifier = URL_SAFE_NO_PAD.encode([1; 32]);
    let challenge = URL_SAFE_NO_PAD.encode(crate::auth::digest(&verifier));
    let native_state = URL_SAFE_NO_PAD.encode([2; 32]);
    assert_eq!(
        get("/auth/native/microsoft?challenge=bad&state=bad", "")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(
            &format!("/auth/native/google?challenge={challenge}&state={native_state}"),
            ""
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    let native_path = format!("/auth/native/microsoft?challenge={challenge}&state={native_state}");
    for outcome in ["error=access_denied", "code=test-code"] {
        let attempt = get(&native_path, "").await;
        let url =
            reqwest::Url::parse(attempt.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        let params: HashMap<_, _> = url.query_pairs().collect();
        let cookie = attempt.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        // The second response has a stale nonce, so token verification fails.
        let path = format!(
            "/auth/microsoft/callback?{outcome}&state={}",
            params["state"]
        );
        let result = get(&path, cookie).await;
        assert_eq!(
            result.headers()[header::LOCATION],
            format!(
                "https://youdo.example/brporter/auth/native/complete?error=auth_failed&state={native_state}"
            )
        );
        assert_eq!(
            get(&path, cookie).await.headers()[header::LOCATION],
            "/brporter/?auth=failed"
        );
    }
    let native = get(
        &format!("/auth/native/microsoft?challenge={challenge}&state={native_state}"),
        "",
    )
    .await;
    let url = reqwest::Url::parse(native.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let params: HashMap<_, _> = url.query_pairs().collect();
    *nonce.lock().await = params["nonce"].to_string();
    let cookie = native.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let handoff = get(
        &format!(
            "/auth/microsoft/callback?code=test-code&state={}",
            params["state"]
        ),
        cookie,
    )
    .await;
    let url = reqwest::Url::parse(handoff.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let params: HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(url.path(), "/brporter/auth/native/complete");
    assert_eq!(params["state"], native_state);
    let exchange = |router: Router, code: &str| {
        router.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/native-session")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"code":code,"verifier":verifier}).to_string(),
                ))
                .unwrap(),
        )
    };
    assert_eq!(
        exchange(app.clone(), "invalid").await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let exchanged = exchange(app.clone(), &params["code"]).await.unwrap();
    assert_eq!(exchanged.status(), StatusCode::OK);
    assert_eq!(
        exchange(app.clone(), &params["code"])
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let credential: Value =
        serde_json::from_slice(&to_bytes(exchanged.into_body(), 4096).await.unwrap()).unwrap();
    let token = credential["token"].as_str().unwrap();
    let account_id = credential["account"]["id"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    let native_request = |method: &str, path: &str, authorization: &str| {
        app.clone().oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::AUTHORIZATION, authorization)
                .header("x-youdo-account", account_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
    };
    assert_eq!(
        native_request("GET", "/api/workspace", "Basic invalid")
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        native_request("GET", "/api/workspace", &format!("Bearer {token}"))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        native_request(
            "DELETE",
            "/api/v1/native-session",
            &format!("Bearer {token}")
        )
        .await
        .unwrap()
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        native_request("GET", "/api/workspace", &format!("Bearer {token}"))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let mixed_credentials = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/workspace")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::COOKIE, session)
                .header("x-youdo-account", account_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mixed_credentials.status(), StatusCode::FORBIDDEN);
    let forbidden = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/native-session")
                .header(header::ORIGIN, "https://youdo.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let receipt = crate::auth::digest(b"unused");
    let receipt_id = URL_SAFE_NO_PAD.encode(receipt);
    sqlx::query("INSERT INTO account_deletions(id,account_id,claim_hash,expires_at) VALUES ($1,$2,$3,now()+interval '1 minute')")
        .bind(&receipt_id).bind(account_id).bind(receipt.as_slice()).execute(&pool).await.unwrap();
    let reauth = get(&format!("/auth/delete/{receipt_id}"), "").await;
    let url = reqwest::Url::parse(reauth.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    assert!(
        url.query_pairs()
            .any(|(key, value)| key == "prompt" && value == "login")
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
    trace(
        "GET /auth/{provider}/start",
        &["oidc.metadata_lock", "oidc.discovery", "oidc.keys"],
    );
    trace(
        "POST /api/v1/account-deletions",
        &["db.deletion.create", "db.commit"],
    );
    trace(
        "GET /api/v1/account-deletions/{id}",
        &["db.deletion.lookup"],
    );
    trace(
        "POST /api/v1/native-session",
        &["db.native.consume_code", "db.native.create_session"],
    );
    server.abort();
}
