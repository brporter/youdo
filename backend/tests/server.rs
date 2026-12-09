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
        if key.to_string_lossy().starts_with("YOUDO_") {
            command.env_remove(key);
        }
    }
    command.env_remove("DATABASE_URL").kill_on_drop(true);
    command
}

#[tokio::test]
async fn rejects_invalid_config_before_opening_a_database() {
    let missing_db = server().output().await.unwrap();
    assert!(!missing_db.status.success());
    assert!(String::from_utf8_lossy(&missing_db.stderr).contains("NotPresent"));
    for (key, value, expected) in [
        ("YOUDO_ACCESS_KEY", "short", "hexadecimal key"),
        ("YOUDO_BASE_URL", "http://localhost", "HTTPS origin"),
        ("YOUDO_BASE_URL", "https://example.org/", "HTTPS origin"),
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
        .env("YOUDO_ACCESS_KEY", "a".repeat(64))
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
}
