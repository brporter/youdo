use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::timeout,
};

fn server() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_youdo-server"));
    // Separate test configuration from any credentials configured on the developer's machine.
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("YOUDO_") || key.to_string_lossy().starts_with("OTEL_")
        {
            command.env_remove(key);
        }
    }
    command.env_remove("DATABASE_URL").kill_on_drop(true);
    command
}

#[tokio::test]
async fn apple_key_startup() {
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};

    let key = EcdsaKeyPair::generate_pkcs8(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &ring::rand::SystemRandom::new(),
    )
    .unwrap();
    let path = std::env::temp_dir().join(format!("apple-server-{}.p8", std::process::id()));
    let mut command = server();
    command
        .env("YOUDO_APPLE_TEAM_ID", "TESTTEAM01")
        .env("YOUDO_APPLE_KEY_ID", "TESTKEY001")
        .env("YOUDO_APPLE_CLIENT_ID", "web")
        .env("YOUDO_APPLE_IOS_CLIENT_ID", "ios")
        .env("YOUDO_APPLE_PRIVATE_KEY_PATH", &path);
    let duplicate = command
        .env("YOUDO_APPLE_IOS_CLIENT_ID", "web")
        .output()
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("must differ"));
    let missing = command
        .env("YOUDO_APPLE_IOS_CLIENT_ID", "com.getyoudo.ios")
        .output()
        .await
        .unwrap();
    assert!(
        String::from_utf8_lossy(&missing.stderr)
            .contains("cannot read YOUDO_APPLE_PRIVATE_KEY_PATH")
    );

    std::fs::File::create_new(&path).unwrap();
    std::fs::write(
        &path,
        pem_rfc7468::encode_string("PRIVATE KEY", pem_rfc7468::LineEnding::LF, key.as_ref())
            .unwrap(),
    )
    .unwrap();
    let configured = command.output().await.unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(String::from_utf8_lossy(&configured.stderr).contains("NotPresent"));
}

#[tokio::test]
async fn rejects_invalid_config_before_opening_a_database() {
    let apple = server()
        .env("YOUDO_APPLE_CLIENT_ID", "web")
        .env("YOUDO_APPLE_CLIENT_SECRET", "jwt")
        .env("YOUDO_APPLE_IOS_CLIENT_ID", "app")
        .env("YOUDO_APPLE_IOS_CLIENT_SECRET", "native-jwt")
        .output()
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&apple.stderr).contains("NotPresent"));
    for missing in [
        "TEAM_ID",
        "KEY_ID",
        "PRIVATE_KEY_PATH",
        "CLIENT_ID",
        "IOS_CLIENT_ID",
    ] {
        let mut command = server();
        for (name, value) in [
            ("TEAM_ID", "TESTTEAM01"),
            ("KEY_ID", "TESTKEY001"),
            ("PRIVATE_KEY_PATH", "/missing.p8"),
            ("CLIENT_ID", "web"),
            ("IOS_CLIENT_ID", "app"),
        ] {
            if name != missing {
                command.env(format!("YOUDO_APPLE_{name}"), value);
            }
        }

        // Legacy credentials must never mask incomplete signing settings.
        let result = command
            .env("YOUDO_APPLE_CLIENT_SECRET", "legacy")
            .output()
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(&format!("YOUDO_APPLE_{missing}"))
        );
    }

    let missing_db = server().output().await.unwrap();
    assert!(!missing_db.status.success());
    assert!(String::from_utf8_lossy(&missing_db.stderr).contains("NotPresent"));
    for (key, value, expected) in [
        ("YOUDO_ACCESS_KEY", "short", "hexadecimal key"),
        ("YOUDO_BASE_URL", "http://localhost", "HTTPS origin"),
        ("YOUDO_BASE_URL", "https://example.org/", "HTTPS origin"),
        (
            "YOUDO_BASE_PATH",
            "/brporter/../ralph",
            "one lowercase developer path",
        ),
        ("YOUDO_GOOGLE_CLIENT_ID", "test", "both a client ID"),
    ] {
        let result = server().env(key, value).output().await.unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(expected));
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn development_sign_in_rejects_a_public_bind_or_origin() {
    for (bind, origin) in [
        ("0.0.0.0:8080", "http://127.0.0.1:5173"),
        ("127.0.0.1:8080", "https://example.org"),
    ] {
        let output = server()
            .env("YOUDO_DEV_LOGIN", "1")
            .env("YOUDO_BIND", bind)
            .env("YOUDO_BASE_URL", origin)
            .output()
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stderr).contains("requires a loopback bind"));
    }
}

#[cfg(unix)]
#[sqlx::test(migrations = false)]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn service_migrates_serves_and_shuts_down(pool: sqlx::PgPool) {
    use sqlx::ConnectOptions;
    let mut child = server()
        .env("YOUDO_BIND", "127.0.0.1:0")
        .env("YOUDO_GOOGLE_CLIENT_ID", "test")
        .env("YOUDO_GOOGLE_CLIENT_SECRET", "test")
        .env("YOUDO_IOS_APP_ID", "TESTTEAM01.com.getyoudo.ios")
        .env("YOUDO_ACCESS_KEY", "a".repeat(64))
        .env("YOUDO_SYNC_METRICS", "1")
        .env(
            "DATABASE_URL",
            pool.connect_options().to_url_lossy().as_str(),
        )
        .env("YOUDO_WEB_ROOT", concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap()).lines();
    let line = timeout(Duration::from_secs(15), stderr.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let addr = line
        .strip_prefix("YouDo listening on ")
        .expect("startup should report listener address");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    for path in ["/", "/health", "/ready", "/api/session"] {
        let response = client
            .get(format!("http://{addr}{path}"))
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["x-frame-options"], "DENY");
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
    }
    let association = client
        .get(format!(
            "http://{addr}/.well-known/apple-app-site-association"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(association.status(), reqwest::StatusCode::OK);
    assert_eq!(association.headers()["content-type"], "application/json");
    assert_eq!(
        association.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"webcredentials":{"apps":["TESTTEAM01.com.getyoudo.ios"]}})
    );
    for (verb, path) in [
        (reqwest::Method::GET, "/api/workspace"),
        (reqwest::Method::GET, "/api/shares"),
        (reqwest::Method::GET, "/api/v2/snapshot"),
        (reqwest::Method::GET, "/api/v2/shares/31/snapshot"),
        (reqwest::Method::OPTIONS, "/api/v2/tasks/t1"),
    ] {
        let response = client
            .request(verb, format!("http://{addr}{path}"))
            .send()
            .await
            .unwrap();
        assert!(response.status().is_client_error());
    }
    let signal = Command::new("kill")
        .arg("-TERM")
        .arg(child.id().unwrap().to_string())
        .status()
        .await
        .unwrap();
    assert!(signal.success());
    assert!(
        timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    let mut routes = Vec::new();
    while let Some(line) = stderr.next_line().await.unwrap() {
        if let Ok(event) = serde_json::from_str::<serde_json::Value>(&line) {
            assert_eq!(event["event"], "sync_requests");
            assert_eq!(event["count"], 1);
            routes.push(event["route"].as_str().unwrap().to_owned());
        }
    }
    assert!(routes.contains(&"/api/v2/shares/{share}/snapshot".to_owned()));
    assert!(routes.contains(&"/api/workspace".to_owned()));
    assert!(!routes.iter().any(|route| route.contains("/31/")));
}

#[cfg(unix)]
#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn startup_trims_tombstones(pool: sqlx::PgPool) {
    use sqlx::ConnectOptions;

    sqlx::raw_sql(
        "UPDATE sync_deployment SET mode='rows';
         INSERT INTO accounts(provider,issuer,subject) VALUES ('google','test','owner');
         INSERT INTO account_workspaces(account_id,revision,storage_version)
             SELECT id,2,2 FROM accounts;
         INSERT INTO workspace_changes(owner_id,kind,id,revision,deleted,changed_at)
             SELECT id,'task','old',1,true,now()-interval '91 days' FROM accounts
             UNION ALL SELECT id,'task','recent',2,true,now() FROM accounts;",
    )
    .execute(&pool)
    .await
    .unwrap();

    let mut child = server()
        .env("YOUDO_BIND", "127.0.0.1:0")
        .env(
            "DATABASE_URL",
            pool.connect_options().to_url_lossy().as_str(),
        )
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stderr = BufReader::new(child.stderr.take().unwrap()).lines();
    let line = timeout(Duration::from_secs(15), stderr.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let addr = line.strip_prefix("YouDo listening on ").unwrap();
    reqwest::get(format!("http://{addr}/health"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    timeout(Duration::from_secs(15), async {
        loop {
            let floor: i64 = sqlx::query_scalar("SELECT floor_revision FROM account_workspaces")
                .fetch_one(&pool)
                .await
                .unwrap();
            if floor == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("startup should trim expired tombstones");
    let retained: Vec<String> = sqlx::query_scalar("SELECT id FROM workspace_changes ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(retained, ["recent"]);

    assert!(
        Command::new("kill")
            .args(["-TERM", &child.id().unwrap().to_string()])
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[cfg(unix)]
#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn native_exchange_scopes_credentials_and_consumes_the_bound_code(pool: sqlx::PgPool) {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use reqwest::StatusCode;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use sqlx::ConnectOptions;

    sqlx::query(
        "INSERT INTO accounts (provider, issuer, subject) VALUES ('microsoft','test','test'),('microsoft','test','other')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO account_workspaces (account_id) VALUES (1),(2)")
        .execute(&pool)
        .await
        .unwrap();
    let verifier = URL_SAFE_NO_PAD.encode([1_u8; 32]);
    let other = URL_SAFE_NO_PAD.encode([2_u8; 32]);
    let code = URL_SAFE_NO_PAD.encode([3_u8; 32]);
    let hash = Sha256::digest(code.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    sqlx::query("INSERT INTO native_login_codes (code_hash,account_id,challenge,expires_at) VALUES ($1,1,$2,now()+interval '1 minute')")
        .bind(hash.as_slice()).bind(challenge).execute(&pool).await.unwrap();
    let mut child = server()
        .env("YOUDO_BIND", "127.0.0.1:0")
        .env(
            "DATABASE_URL",
            pool.connect_options().to_url_lossy().as_str(),
        )
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap()).lines();
    let line = timeout(Duration::from_secs(15), stderr.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let origin = format!(
        "http://{}",
        line.strip_prefix("YouDo listening on ").unwrap()
    );
    let client = reqwest::Client::new();
    assert_eq!(
        client
            .get(format!("{origin}/api/workspace"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let exchange = |candidate: &str| {
        client
            .post(format!("{origin}/api/v1/native-session"))
            .json(&json!({"code": code, "verifier": candidate}))
            .send()
    };
    assert_eq!(
        exchange(&other).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        exchange("invalid").await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let credential: Value = exchange(&verifier)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        exchange(&verifier).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let token = credential["token"].as_str().unwrap();
    let workspace = || {
        client
            .get(format!("{origin}/api/workspace"))
            .bearer_auth(token)
            .header("x-youdo-account", "1")
    };
    assert_eq!(workspace().send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        workspace()
            .header("origin", "https://getyoudo.com")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .get(format!("{origin}/api/workspace"))
            .bearer_auth(token)
            .header("x-youdo-account", "2")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let update =
        json!({"tasks": [], "lists": [], "groups": [{"id": "groceries", "name": "Groceries"}]});
    let native_save = || {
        client
            .put(format!("{origin}/api/workspace"))
            .bearer_auth(token)
            .header("x-youdo-account", "1")
            .json(&json!({"baseRevision": 0, "workspace": update}))
    };
    let saved: Value = native_save()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved, json!({"revision": 1, "workspace": update}));
    assert_eq!(
        native_save().send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let browser_token = URL_SAFE_NO_PAD.encode([4_u8; 32]);
    let token_hash = Sha256::digest(browser_token.as_bytes());
    sqlx::query("INSERT INTO sessions(token_hash,account_id,expires_at) VALUES ($1,1,now()+interval '1 minute')")
        .bind(token_hash.as_slice())
        .execute(&pool)
        .await
        .unwrap();
    let browser_request = |method| {
        client
            .request(method, format!("{origin}/api/workspace"))
            .header("cookie", format!("__Host-youdo-session={browser_token}"))
            .header("x-youdo-account", "1")
    };
    let from_browser: Value = browser_request(reqwest::Method::GET)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(from_browser, saved);
    let browser_update =
        json!({"tasks": [], "lists": [], "groups": [{"id": "groceries", "name": "Shopping"}]});
    let response = browser_request(reqwest::Method::PUT)
        .header("origin", "https://getyoudo.com")
        .json(&json!({"baseRevision": 1, "workspace": browser_update}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let from_native: Value = workspace().send().await.unwrap().json().await.unwrap();
    assert_eq!(
        from_native,
        json!({"revision": 2, "workspace": browser_update})
    );
    assert_eq!(
        client
            .delete(format!("{origin}/api/v1/native-session"))
            .bearer_auth(token)
            .header("origin", "https://getyoudo.com")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .delete(format!("{origin}/api/v1/native-session"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        workspace().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(
        Command::new("kill")
            .arg("-TERM")
            .arg(child.id().unwrap().to_string())
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn sync_cli_accepts_a_single_operation(pool: sqlx::PgPool) {
    use sqlx::ConnectOptions;
    let database = pool.connect_options().to_url_lossy();
    let bad = server()
        .env("DATABASE_URL", database.as_str())
        .args(["sync", "maintenance", "unexpected"])
        .output()
        .await
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("sync <operation>"));
    let good = server()
        .env("DATABASE_URL", database.as_str())
        .args(["sync", "maintenance"])
        .output()
        .await
        .unwrap();
    assert!(
        good.status.success(),
        "{}",
        String::from_utf8_lossy(&good.stderr)
    );
    let mode: String = sqlx::query_scalar("SELECT mode FROM sync_deployment")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(mode, "maintenance");
}

#[cfg(unix)]
#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn serving_exports_otlp_and_survives_exporter_outage(pool: sqlx::PgPool) {
    use axum::{Router, body::Bytes, extract::MatchedPath, routing::post};
    use sqlx::ConnectOptions;

    let receiver = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", receiver.local_addr().unwrap());
    let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
    let accept = post(move |path: MatchedPath, body: Bytes| {
        let sent = sent.clone();
        async move {
            sent.send((path.as_str().to_owned(), body)).unwrap();
        }
    });
    let receiver = tokio::spawn(async move {
        axum::serve(
            receiver,
            Router::new()
                .route("/v1/metrics", accept.clone())
                .route("/v1/traces", accept),
        )
        .await
        .unwrap()
    });

    let (mut child, mut stderr, addr) = start_telemetry_server(
        pool.connect_options().to_url_lossy().as_str(),
        &endpoint,
        "1",
        "test",
    )
    .await;
    let http = reqwest::Client::new();
    let workspace = http
        .get(format!("{addr}/api/workspace?secret=otel-canary-123"))
        .header("cookie", "irrelevant=otel-canary-456")
        .send()
        .await
        .unwrap();
    assert_eq!(workspace.status(), 401);
    let id = workspace.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_string();
    let (reports, traces) = timeout(Duration::from_secs(8), async {
        let mut reports = None;
        let mut traces = None;
        while reports.is_none() || traces.is_none() {
            let (path, body) = received.recv().await.unwrap();
            if path == "/v1/metrics"
                && body
                    .windows("youdo_account_signups".len())
                    .any(|value| value == b"youdo_account_signups")
            {
                reports = Some(body);
            } else if path == "/v1/traces" {
                traces = Some(body);
            }
        }
        (reports.unwrap(), traces.unwrap())
    })
    .await
    .unwrap();

    for name in [b"youdo_mail_attempts".as_slice(), b"youdo_mail_results"] {
        assert!(
            reports.windows(name.len()).any(|window| window == name),
            "missing mail counter"
        );
    }
    for (payload, names) in [
        (
            reports,
            [
                "youdo-api",
                "youdo_account_signups",
                "youdo_telemetry_heartbeat",
            ],
        ),
        (
            traces.clone(),
            ["youdo-api", "/api/workspace", "http.response.status_code"],
        ),
    ] {
        for expected in names {
            assert!(
                payload
                    .windows(expected.len())
                    .any(|window| window == expected.as_bytes()),
                "{expected}"
            );
        }
        assert!(!payload.windows(11).any(|window| window == b"otel-canary"));
    }
    let trace_id: Vec<_> = (0..32)
        .step_by(2)
        .map(|i| u8::from_str_radix(&id[i..i + 2], 16).unwrap())
        .collect();
    assert!(traces.windows(16).any(|bytes| bytes == trace_id));

    receiver.abort();
    let health = http.get(format!("{addr}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    assert_ne!(health.headers()["x-request-id"], id.as_str());
    assert!(
        timeout(Duration::from_secs(5), async {
            while let Some(line) = stderr.next_line().await.unwrap() {
                if line == "Telemetry SDK queue or export failure" {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap()
    );
    stop_child(&mut child, "INT").await;
}

#[cfg(unix)]
#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn export_failure_keeps_the_site_available(pool: sqlx::PgPool) {
    use sqlx::ConnectOptions;
    let database = pool.connect_options().to_url_lossy();
    let (mut child, _, addr) =
        start_telemetry_server(database.as_str(), "ftp://localhost", "1", "production").await;
    let response = reqwest::get(format!("{addr}/api/session")).await.unwrap();
    assert_eq!(response.headers()["x-request-id"].len(), 32);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["browserTelemetry"], false);
    assert!(body.get("dashboardEnabled").is_none());
    assert!(body.get("admin").is_none());
    stop_child(&mut child, "TERM").await;
    let (mut child, _, addr) =
        start_telemetry_server(database.as_str(), "http://127.0.0.1:1", "1", "production").await;
    let body: serde_json::Value = reqwest::get(format!("{addr}/api/session"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["browserTelemetry"], true);
    assert!(body.get("admin").is_none());
    assert!(body.get("dashboardEnabled").is_none());
    stop_child(&mut child, "TERM").await;
}

#[cfg(unix)]
async fn start_telemetry_server(
    database: &str,
    endpoint: &str,
    enabled: &str,
    environment: &str,
) -> (
    tokio::process::Child,
    tokio::io::Lines<BufReader<tokio::process::ChildStderr>>,
    String,
) {
    let mut child = server()
        .env("DATABASE_URL", database)
        .env("YOUDO_BIND", "127.0.0.1:0")
        .env("YOUDO_OTEL_ENABLED", enabled)
        .env("YOUDO_BROWSER_TELEMETRY", "1")
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", endpoint)
        .env("YOUDO_OTEL_ENVIRONMENT", environment)
        .env("OTEL_METRIC_EXPORT_INTERVAL", "50")
        .env("OTEL_BSP_SCHEDULE_DELAY", "50")
        .env("YOUDO_REVISION", "a".repeat(40))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let addr = timeout(Duration::from_secs(15), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if let Some(addr) = line.strip_prefix("YouDo listening on ") {
                return format!("http://{addr}");
            }
        }
        panic!("server exited before opening listener");
    })
    .await
    .unwrap();
    (child, lines, addr)
}

#[cfg(unix)]
async fn stop_child(child: &mut tokio::process::Child, signal: &str) {
    let status = Command::new("kill")
        .arg(format!("-{signal}"))
        .arg(child.id().unwrap().to_string())
        .status()
        .await
        .unwrap();
    assert!(status.success());
    assert!(
        timeout(Duration::from_secs(8), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn invalid_ios_credentials() {
    for (provider, expected) in [
        ("APPLE", "Apple iOS requires"),
        ("MICROSOFT", "Microsoft iOS must"),
    ] {
        let output = server()
            .env(format!("YOUDO_{provider}_CLIENT_ID"), "client")
            .env(format!("YOUDO_{provider}_CLIENT_SECRET"), "secret")
            .env(format!("YOUDO_{provider}_IOS_CLIENT_ID"), "app")
            .output()
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}
