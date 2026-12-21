use super::*;

#[tokio::test(start_paused = true)]
async fn idle_and_disconnected_feed() {
    let (sender, mut feed) = broadcast::channel(1);
    sender.send(2).unwrap();
    assert_eq!(poll(&mut feed, 1).await.unwrap(), StatusCode::NO_CONTENT);
    sender.send(1).unwrap();
    sender.send(2).unwrap();
    assert_eq!(poll(&mut feed, 1).await.unwrap(), StatusCode::OK);
    drop(sender);
    assert!(poll(&mut feed, 1).await.is_err());
}
