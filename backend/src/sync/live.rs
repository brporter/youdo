use super::*;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use sqlx::postgres::PgListener;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Mutex, broadcast};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(25);
const REAUTH: Duration = Duration::from_secs(300);
const BUFFER: usize = 1024;
type Feed = broadcast::Receiver<i64>;
type Hub = Arc<Mutex<Option<Feed>>>;

pub(super) fn routes(auth: Auth) -> Router<PgPool> {
    Router::new()
        .route(
            "/api/v2/live",
            get(socket).route_layer(from_fn_with_state(auth.clone(), handshake)),
        )
        .route(
            "/api/v2/wait",
            get(wait).route_layer(from_fn_with_state(auth, authenticate)),
        )
        .layer(Extension(Hub::default()))
}

// Browser sockets cannot set custom headers. Bind the offered protocol to the cookie account.
async fn handshake(
    State(auth): State<Auth>,
    mut req: Request,
    next: Next,
) -> std::result::Result<Response, StatusCode> {
    let headers = req.headers_mut();
    if !headers.contains_key(header::AUTHORIZATION) {
        auth::check_origin(headers, &auth.origin)?;
        let id = headers
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("youdo."))
            .and_then(|id| id.parse::<i64>().ok())
            .ok_or(StatusCode::UNAUTHORIZED)?;
        headers.insert("x-youdo-account", id.into());
    }
    auth::native::authenticate(State(auth), req, next).await
}

// One listener per router. Reopen after a database disconnect on the next subscription.
async fn subscribe(pool: &PgPool, hub: Hub) -> Result<Feed> {
    let mut feed = hub.lock().await;
    if let Some(active) = feed.as_ref().filter(|f| !f.is_closed()) {
        return Ok(active.resubscribe());
    }

    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen("youdo_sync").await?;
    let (sender, receiver) = broadcast::channel(BUFFER);
    *feed = Some(receiver.resubscribe());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = sender.closed() => break,
                result = listener.try_recv() => {
                    let Ok(Some(event)) = result else { break };
                    if let Ok(id) = event.payload().parse() {
                        let _ = sender.send(id);
                    }
                }
            }
        }
    });
    Ok(receiver)
}

async fn changed(feed: &mut Feed, account: i64) -> Result<()> {
    loop {
        match feed.recv().await {
            Ok(id) if id != account => continue,
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => return Ok(()),
            Err(_) => return Err(ApiError::unavailable()),
        }
    }
}

async fn wait(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    Extension(hub): Extension<Hub>,
) -> Result<StatusCode> {
    let mut feed = subscribe(&pool, hub).await?;
    poll(&mut feed, account.id).await
}

async fn poll(feed: &mut Feed, account: i64) -> Result<StatusCode> {
    match timeout(WAIT, changed(feed, account)).await {
        Ok(result) => result.map(|_| StatusCode::OK),
        Err(_) => Ok(StatusCode::NO_CONTENT),
    }
}

async fn socket(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    Extension(hub): Extension<Hub>,
    ws: WebSocketUpgrade,
) -> Result<Response> {
    let feed = subscribe(&pool, hub).await?;
    Ok(ws
        .protocols([format!("youdo.{}", account.id)])
        .max_message_size(128)
        .max_frame_size(128)
        .on_upgrade(move |socket| stream(socket, feed, account.id)))
}

async fn stream(mut socket: WebSocket, mut feed: Feed, account: i64) {
    // A ready signal closes the race between the initial read and subscription.
    let mut next = Message::Text("ready".into());
    let deadline = tokio::time::sleep(REAUTH);
    tokio::pin!(deadline);
    while let Ok(Ok(())) = timeout(WAIT, socket.send(next)).await {
        next = loop {
            tokio::select! {
                _ = &mut deadline => return,
                result = changed(&mut feed, account) => {
                    if result.is_err() { return; }
                    break Message::Text("changed".into());
                }
                incoming = socket.recv() => {
                    if !matches!(incoming, Some(Ok(Message::Pong(_)))) { return; }
                }
                _ = tokio::time::sleep(WAIT) => break Message::Ping(Bytes::new()),
            }
        };
    }
}

#[cfg(test)]
#[path = "live/tests.rs"]
mod tests;
