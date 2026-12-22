use super::*;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use sqlx::postgres::PgListener;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(25);
const REAUTH: Duration = Duration::from_secs(300);
// Changes only wake a pull. Coalesce bursts and never wake unrelated accounts.
type Feed = watch::Receiver<()>;
type Registration = (i64, oneshot::Sender<Feed>);
type Hub = Arc<Mutex<Option<mpsc::Sender<Registration>>>>;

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
async fn subscribe(pool: &PgPool, hub: Hub, account: i64) -> Result<Feed> {
    const QUEUE_LIMIT: usize = 64;
    let mut active = hub.lock().await;
    let sender = match active.as_ref().filter(|sender| !sender.is_closed()) {
        Some(sender) => sender.clone(),
        None => {
            let mut listener = PgListener::connect_with(pool).await?;
            listener.listen("youdo_sync").await?;
            let (sender, registrations) = mpsc::channel(QUEUE_LIMIT);
            tokio::spawn(dispatch(listener, registrations));
            *active = Some(sender.clone());
            sender
        }
    };
    drop(active);
    register(&sender, account).await
}

async fn register(sender: &mpsc::Sender<Registration>, account: i64) -> Result<Feed> {
    let (reply, registered) = oneshot::channel();
    sender
        .send((account, reply))
        .await
        .map_err(|_| ApiError::unavailable())?;
    registered.await.map_err(|_| ApiError::unavailable())
}

async fn dispatch(mut listener: PgListener, mut registrations: mpsc::Receiver<Registration>) {
    let mut accounts = HashMap::<i64, watch::Sender<()>>::new();
    let mut cleanup = tokio::time::interval(WAIT);
    loop {
        tokio::select! {
            registration = registrations.recv() => {
                let Some((account, reply)) = registration else { break };
                let events = accounts.entry(account).or_insert_with(|| watch::channel(()).0);
                let _ = reply.send(events.subscribe());
            }
            _ = cleanup.tick() => accounts.retain(|_, events| !events.is_closed()),
            result = listener.try_recv() => {
                let Ok(Some(event)) = result else { break };
                if let Ok(id) = event.payload().parse::<i64>()
                    && let Some(events) = accounts.get(&id) {
                    let _ = events.send(());
                }
            }
        }
    }
}

async fn wait(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    Extension(hub): Extension<Hub>,
) -> Result<StatusCode> {
    let mut feed = subscribe(&pool, hub, account.id).await?;
    poll(&mut feed).await
}

async fn poll(feed: &mut Feed) -> Result<StatusCode> {
    match timeout(WAIT, feed.changed()).await {
        Ok(result) => result
            .map(|_| StatusCode::OK)
            .map_err(|_| ApiError::unavailable()),
        Err(_) => Ok(StatusCode::NO_CONTENT),
    }
}

async fn socket(
    State(pool): State<PgPool>,
    Extension(account): Extension<Account>,
    Extension(hub): Extension<Hub>,
    ws: WebSocketUpgrade,
) -> Result<Response> {
    let feed = subscribe(&pool, hub, account.id).await?;
    Ok(ws
        .protocols([format!("youdo.{}", account.id)])
        .max_message_size(128)
        .max_frame_size(128)
        .on_upgrade(move |socket| stream(socket, feed)))
}

async fn stream(mut socket: WebSocket, mut feed: Feed) {
    // A ready signal closes the race between the initial read and subscription.
    let mut next = Message::Text("ready".into());
    let deadline = tokio::time::sleep(REAUTH);
    tokio::pin!(deadline);
    while let Ok(Ok(())) = timeout(WAIT, socket.send(next)).await {
        next = loop {
            tokio::select! {
                _ = &mut deadline => return,
                result = feed.changed() => {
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
