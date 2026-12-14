use super::*;
use crate::auth::{SiteFlags, digest};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tower::ServiceExt;

const ORIGIN: &str = "https://youdo.example";
const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn auth(pool: PgPool) -> Auth {
    Auth {
        pool,
        origin: ORIGIN.into(),
        base_path: String::new(),
        legacy_key: None,
        development_login: true,
        providers: Arc::new(vec![]),
    }
}

fn check(path: &str, method: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = Request::get(telemetry::AUTH_ROUTE)
        .header("x-youdo-gate-path", path)
        .header("x-youdo-gate-method", method);
    if let Some(token) = token {
        builder = builder.header("cookie", format!("{SESSION}={token}"));
    }
    builder.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn private_listener_settings_reject_public_binds() {
    for value in [
        "",
        "127.0.0.1:8081",
        "[::]:8081",
        "0.0.0.0:8081",
        "172.31.241.66:8080",
    ] {
        assert!(private_bind(value).is_none());
    }
    assert!(private_bind("172.31.241.66:8081").is_some());
    assert!(listen_private(None).await.is_none());
    let bound = listen_private(Some("127.0.0.1:0".parse().unwrap()))
        .await
        .unwrap();
    assert!(
        listen_private(Some(bound.local_addr().unwrap()))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn dashboard_checks_method_origin_and_credentials() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap();
    let gate = crate::wrap(
        gate_routes(auth(pool), false),
        telemetry::Telemetry::default(),
    );
    for (method, path, header, status) in [
        ("GET", PREFIX, None, 401),
        ("HEAD", PREFIX, None, 401),
        ("GET", PREFIX, Some(("x-youdo-gate-navigation", "1")), 303),
        ("GET", PREFIX, Some(("authorization", "Bearer fake")), 403),
        (
            "GET",
            PREFIX,
            Some(("cookie", "__Host-youdo-session=1; __Host-youdo-session=2")),
            403,
        ),
        ("GET", "/outside", None, 403),
        ("GET", "/admin/telemetry/private.js", None, 401),
        ("DELETE", PREFIX, None, 403),
        ("POST", QUERY, None, 403),
        ("POST", PREFIX, None, 403),
    ] {
        let mut request = check(path, method, None);
        if let Some((key, value)) = header {
            request.headers_mut().insert(key, value.parse().unwrap());
        }
        let response = gate.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status);
        assert!(response.headers().contains_key("x-request-id"));
        assert_eq!(response.headers()["cache-control"], "no-store");
        if status == 303 {
            assert_eq!(response.headers()["location"], "/?adminSignIn=1");
        }
    }
    let mut duplicate = check(PREFIX, "GET", None);
    duplicate
        .headers_mut()
        .append("x-youdo-gate-method", "HEAD".parse().unwrap());
    assert_eq!(gate.clone().oneshot(duplicate).await.unwrap().status(), 403);
    for (content, site, status) in [
        ("application/json", "same-origin", 401),
        ("text/plain", "same-origin", 403),
        ("application/json", "cross-site", 403),
    ] {
        let mut request = check(QUERY, "POST", None);
        request
            .headers_mut()
            .insert("origin", ORIGIN.parse().unwrap());
        request
            .headers_mut()
            .insert("content-type", content.parse().unwrap());
        request
            .headers_mut()
            .insert("sec-fetch-site", site.parse().unwrap());
        assert_eq!(
            gate.clone().oneshot(request).await.unwrap().status(),
            status
        );
    }
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn role_is_rechecked_against_live_sessions(pool: PgPool) {
    let id: i64 = sqlx::query_scalar("INSERT INTO accounts(provider,issuer,subject) VALUES('development','youdo-local','developer') RETURNING id")
        .fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO sessions(token_hash,account_id,expires_at) VALUES($1,$2,now()+interval '1 hour')")
        .bind(digest(TOKEN).as_slice()).bind(id).execute(&pool).await.unwrap();

    let auth = auth(pool.clone());
    let local = gate_routes(auth.clone(), true);
    let disabled = gate_routes(auth.clone(), false);
    let app = crate::app_router(
        auth,
        ".",
        crate::SiteOptions {
            flags: SiteFlags {
                dashboard: true,
                browser: true,
                local: true,
            },
            ..Default::default()
        },
    );
    let check_role = || check(PREFIX, "GET", Some(TOKEN));
    let response = local.clone().oneshot(check_role()).await.unwrap();
    assert_eq!(response.status(), 403);
    sqlx::query("UPDATE accounts SET admin=true WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(disabled.oneshot(check_role()).await.unwrap().status(), 403);

    let request = Request::get("/api/session")
        .header("cookie", format!("{SESSION}={TOKEN}"))
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    let session: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(session["admin"], true);
    assert_eq!(session["dashboardEnabled"], true);
    assert_eq!(session["browserTelemetry"], true);
    assert_eq!(session["account"]["id"], id.to_string());

    let response = local.clone().oneshot(check_role()).await.unwrap();
    assert_eq!(response.status(), 204);
    assert_eq!(
        response.headers()["x-youdo-grafana-user"],
        format!("yd-{id}")
    );
    sqlx::query("UPDATE accounts SET admin=false WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        local.clone().oneshot(check_role()).await.unwrap().status(),
        403
    );
    sqlx::query("UPDATE sessions SET expires_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        local.clone().oneshot(check_role()).await.unwrap().status(),
        401
    );
    pool.close().await;
    assert_eq!(local.oneshot(check_role()).await.unwrap().status(), 503);
}

#[tokio::test]
async fn provider_membership_is_required() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap();
    let auth = auth(pool);
    let session = BrowserAccount {
        account: crate::auth::Account {
            id: 9,
            provider: "google".into(),
        },
        admin: true,
        local_identity: false,
    };
    assert!(!eligible(&auth, &session, true));
}

#[tokio::test]
async fn busy_authorization_is_bounded() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap();
    let jar = CookieJar::new();
    let headers = check(PREFIX, "GET", None).into_parts().0.headers;
    let gate = Gate {
        auth: auth(pool),
        local: false,
        slots: Arc::new(Semaphore::new(0)),
        pending: Arc::new(Semaphore::new(0)),
    };
    assert_eq!(
        authorize(State(gate.clone()), headers.clone(), jar.clone())
            .await
            .unwrap_err(),
        503
    );
    gate.pending.add_permits(1);
    assert_eq!(authorize(State(gate), headers, jar).await.unwrap_err(), 503);
}
