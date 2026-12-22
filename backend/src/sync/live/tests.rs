use super::*;

#[tokio::test(start_paused = true)]
async fn idle_and_disconnected_feed() {
    let (sender, mut feed) = watch::channel(());
    assert_eq!(poll(&mut feed).await.unwrap(), StatusCode::NO_CONTENT);
    sender.send(()).unwrap();
    assert_eq!(poll(&mut feed).await.unwrap(), StatusCode::OK);
    drop(sender);
    assert!(poll(&mut feed).await.is_err());
}

#[tokio::test]
async fn interrupted_subscription() {
    let (sender, mut registrations) = mpsc::channel(1);
    let (result, ()) = tokio::join!(register(&sender, 1), async {
        drop(registrations.recv().await);
    });
    assert!(result.is_err());
    drop(registrations);
    assert!(register(&sender, 1).await.is_err());
}
