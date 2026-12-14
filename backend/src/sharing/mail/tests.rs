use super::*;
use axum::{Json, Router, http::HeaderMap, routing::post};

#[tokio::test]
async fn providers_deliver_the_same_personal_invitation() {
    let sender = Some("info@getyoudo.com".to_owned());
    let key = Some("example-key".to_owned());
    assert!(Mailer::configured("unknown", sender.clone(), key.clone(), None).is_none());
    assert!(Mailer::configured("resend", Some(" ".into()), None, key.clone()).is_none());
    assert!(Mailer::configured("smtp2go", sender.clone(), Some(String::new()), None).is_none());

    let url = "https://getyoudo.com/#invite=test";
    let email = InvitationEmail::new("Jess’s <Travel> & Food", url);
    assert!(email.html.contains("Jess’s &lt;Travel&gt; &amp; Food"));
    assert!(email.html.contains(&format!("href=\"{url}\"")));
    assert!(email.text.contains("Jess’s <Travel> & Food"));
    assert!(email.text.ends_with(url));
    let app = Router::new()
        .route(
            "/resend",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer example-key");
                assert_eq!(body["from"], "info@getyoudo.com");
                assert_eq!(body["to"], json!(["guest@example.com"]));
                assert!(body["html"].as_str().unwrap().contains(">Join list</a>"));
                assert!(body["text"].as_str().unwrap().contains("#invite=test"));
                Json(json!({"id":"test"}))
            }),
        )
        .route(
            "/smtp2go",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["x-smtp2go-api-key"], "example-key");
                assert_eq!(body["sender"], "info@getyoudo.com");
                assert!(
                    body["html_body"]
                        .as_str()
                        .unwrap()
                        .contains(">Join list</a>")
                );
                assert!(body["text_body"].as_str().unwrap().contains("#invite=test"));
                Json(json!({"data":{"succeeded":0,"failed":1}}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let counts = telemetry::mail_counts(Box::pin(async {
        for provider in ["resend", "smtp2go"] {
            let mut mailer =
                Mailer::configured(provider, sender.clone(), key.clone(), key.clone()).unwrap();
            mailer.endpoint = format!("http://{host}/{provider}");
            assert_eq!(
                mailer
                    .send("guest@example.com", &email, MailKind::Initial)
                    .await
                    .is_ok(),
                provider == "resend"
            );
        }
    }))
    .await;
    assert_eq!(counts[&(RESEND.into(), "success".into())], 1);
    assert_eq!(counts[&(SMTP2GO.into(), "failure".into())], 1);
    server.abort();
}
