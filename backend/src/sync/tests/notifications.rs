use super::*;

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn live_wakeup(pool: PgPool) {
    let actor = seed(&pool, &doc(vec![], vec![], vec![]), 1).await;
    session(&pool, actor).await;
    let router = app(pool.clone());
    let poll = request(&router, actor, "GET", "/api/v2/wait", "", "", "");
    // Repeat until subscribed so a slow database startup cannot lose the only edit.
    let changes = async {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            sqlx::query("UPDATE account_workspaces SET revision=revision+1 WHERE account_id=$1")
                .bind(actor)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    let response = tokio::select! {
        response = poll => response,
        _ = changes => unreachable!(),
        _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("long poll missed changes"),
    };
    assert_eq!(response.0, StatusCode::OK);
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn live_socket(pool: PgPool) {
    use futures_util::StreamExt;
    use tokio_tungstenite::{connect_async, tungstenite::client::IntoClientRequest};
    let actor = seed(&pool, &doc(vec![], vec![], vec![]), 1).await;
    let other = seed(
        &pool,
        &doc(vec![], vec![list("work", ""), list("home", "")], vec![]),
        1,
    )
    .await;
    sqlx::query(
        "INSERT INTO list_shares(owner_id,list_id,email,recipient_id,expires_at)
        VALUES($1,'work','recipient@example.invalid',$2,now()+interval '1 day')",
    )
    .bind(other)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    session(&pool, actor).await;
    sqlx::query("INSERT INTO sessions VALUES($1,$2,now()+interval '1 hour')")
        .bind(auth::digest(TOKEN).as_slice())
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/api/v2/live", listener.local_addr().unwrap());
    let router = app(pool.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let browser = |origin: &'static str, id: i64| {
        let mut req = url.as_str().into_client_request().unwrap();
        let headers = req.headers_mut();
        headers.insert(
            header::COOKIE,
            format!("__Host-youdo-session={TOKEN}").parse().unwrap(),
        );
        headers.insert(header::ORIGIN, origin.parse().unwrap());
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            format!("youdo.{id}").parse().unwrap(),
        );
        req
    };
    let origin = "https://youdo.example";
    assert!(
        connect_async(browser("https://invalid.example", actor))
            .await
            .is_err()
    );
    assert!(connect_async(browser(origin, other)).await.is_err());
    let (mut web, _) = connect_async(browser(origin, actor)).await.unwrap();
    let mut native = url.into_client_request().unwrap();
    native.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {TOKEN}").parse().unwrap(),
    );
    native.headers_mut().insert("x-youdo-account", actor.into());
    let (mut phone, _) = connect_async(native).await.unwrap();

    for socket in [&mut web, &mut phone] {
        assert_eq!(
            socket.next().await.unwrap().unwrap().to_text().unwrap(),
            "ready"
        );
    }

    let update = "UPDATE account_workspaces SET revision=revision+1 WHERE account_id=$1";
    let edit =
        "UPDATE workspace_lists SET content_version=content_version+1 WHERE id=$1 AND owner_id=$2";
    sqlx::query(edit)
        .bind("home")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(update)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), web.next())
            .await
            .is_err()
    );
    sqlx::query(edit)
        .bind("work")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    for socket in [&mut web, &mut phone] {
        let event = tokio::time::timeout(std::time::Duration::from_secs(3), socket.next())
            .await
            .unwrap();
        assert_eq!(event.unwrap().unwrap().to_text().unwrap(), "changed");
        socket.close(None).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), socket.next())
            .await
            .expect("server did not close the socket");
    }
    server.abort();
}
