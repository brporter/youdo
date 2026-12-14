use crate::telemetry::{self, MailKind, RESEND, SMTP2GO};
use reqwest::Client;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) struct InvitationEmail {
    subject: &'static str,
    text: String,
    html: String,
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

impl InvitationEmail {
    pub fn new(name: &str, url: &str) -> Self {
        let text = format!(
            "You’re invited to join “{name}” on YouDo. Sign in and accept the invitation to see the list and work on tasks together.\n\nThis personal link expires in seven days. Please keep it private.\n\n{url}"
        );
        let html = format!(
            include_str!("invitation.html"),
            name = escape_html(name),
            url = escape_html(url)
        );
        Self {
            subject: "You’re invited to a shared list on YouDo",
            text,
            html,
        }
    }
}

#[derive(Clone, Copy)]
enum Provider {
    Smtp2go,
    Resend,
}

#[derive(Clone)]
pub(super) struct Mailer {
    client: Client,
    provider: Provider,
    sender: String,
    key: String,
    pub(super) endpoint: String,
}

impl Mailer {
    pub fn configured(
        provider: &str,
        sender: Option<String>,
        smtp2go_key: Option<String>,
        resend_key: Option<String>,
    ) -> Option<Self> {
        let (provider, endpoint, key) = match provider {
            SMTP2GO => (
                Provider::Smtp2go,
                "https://api.smtp2go.com/v3/email/send",
                smtp2go_key,
            ),
            RESEND => (
                Provider::Resend,
                "https://api.resend.com/emails",
                resend_key,
            ),
            _ => return None,
        };
        Some(Self {
            client: Client::new(),
            provider,
            sender: sender.filter(|s| !s.trim().is_empty())?,
            key: key.filter(|s| !s.trim().is_empty())?,
            endpoint: endpoint.into(),
        })
    }

    pub async fn send(&self, to: &str, email: &InvitationEmail, kind: MailKind) -> Result<(), ()> {
        let provider = match self.provider {
            Provider::Smtp2go => SMTP2GO,
            Provider::Resend => RESEND,
        };
        let attempt = telemetry::mail_attempt(provider, kind);
        let result = telemetry::client("mail.send", async {
            let request = self
                .client
                .post(&self.endpoint)
                .timeout(Duration::from_secs(8));
            let request = match self.provider {
                Provider::Smtp2go => request.header("X-Smtp2go-Api-Key", &self.key).json(&json!({
                    "sender": self.sender, "to": [to], "subject": email.subject,
                    "text_body": email.text, "html_body": email.html
                })),
                Provider::Resend => request.bearer_auth(&self.key).json(&json!({
                    "from": self.sender, "to": [to], "subject": email.subject,
                    "text": email.text, "html": email.html
                })),
            };
            let response = request.send().await.map_err(|_| ())?;
            if !response.status().is_success() {
                return Err(());
            }
            if let Provider::Smtp2go = self.provider {
                let body: Value = response.json().await.map_err(|_| ())?;
                if body["data"]["succeeded"] != 1 || body["data"]["failed"] != 0 {
                    return Err(());
                }
            }
            Ok(())
        })
        .await;
        attempt.finish(&result);
        result
    }
}

#[cfg(test)]
mod tests;
