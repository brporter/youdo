use super::Export;
use opentelemetry::{
    Context, KeyValue,
    metrics::{Counter, Meter},
};
use std::sync::Arc;

pub(crate) const SMTP2GO: &str = "smtp2go";
pub(crate) const RESEND: &str = "resend";

const SUCCESS: &str = "success";
const FAILURE: &str = "failure";

#[derive(Clone, Copy)]
pub(crate) enum MailKind {
    Initial,
    Resend,
}

impl MailKind {
    fn label(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Resend => "resend",
        }
    }
}

pub(super) struct MailCounters {
    attempts: Counter<u64>,
    results: Counter<u64>,
}

impl MailCounters {
    pub(super) fn new(meter: &Meter) -> Self {
        let counters = Self {
            attempts: meter.u64_counter("youdo_mail_attempts").build(),
            results: meter.u64_counter("youdo_mail_results").build(),
        };

        // Seed the four series per provider before its first send.
        for provider in [SMTP2GO, RESEND] {
            for kind in [MailKind::Initial, MailKind::Resend] {
                counters.attempts.add(0, &attempt_labels(provider, kind));
            }
            for outcome in [SUCCESS, FAILURE] {
                counters.results.add(0, &result_labels(provider, outcome));
            }
        }
        counters
    }
}

fn attempt_labels(provider: &'static str, kind: MailKind) -> [KeyValue; 2] {
    [
        KeyValue::new("provider", provider),
        KeyValue::new("kind", kind.label()),
    ]
}

fn result_labels(provider: &'static str, outcome: &'static str) -> [KeyValue; 2] {
    [
        KeyValue::new("provider", provider),
        KeyValue::new("outcome", outcome),
    ]
}

pub(crate) struct MailAttempt {
    export: Option<Arc<Export>>,
    provider: &'static str,
}

pub(crate) fn mail_attempt(provider: &'static str, kind: MailKind) -> MailAttempt {
    let export = Context::current().get::<Arc<Export>>().cloned();
    if let Some(export) = &export {
        export
            .metrics
            .mail
            .attempts
            .add(1, &attempt_labels(provider, kind));
    }
    MailAttempt { export, provider }
}

impl MailAttempt {
    pub(crate) fn finish(self, result: &Result<(), ()>) {
        if let Some(export) = self.export {
            let outcome = if result.is_ok() { SUCCESS } else { FAILURE };
            export
                .metrics
                .mail
                .results
                .add(1, &result_labels(self.provider, outcome));
        }
    }
}
