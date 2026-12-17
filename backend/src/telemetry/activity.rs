// Keep request phases until the validated command or patch identifies the action.
use super::metrics::Metrics;
use axum::http::StatusCode;
use opentelemetry::{Context, KeyValue, trace::TraceContextExt};
use std::sync::Mutex;

#[derive(Default)]
pub(super) struct Activity {
    name: Option<&'static str>,
    outcome: Option<&'static str>,
    items: Option<usize>,
    phases: Vec<(&'static str, f64)>,
}

fn update(change: impl FnOnce(&mut Activity)) {
    if let Some(state) = Context::current().get::<Mutex<Activity>>() {
        change(&mut state.lock().expect("activity"));
    }
}

pub(crate) fn action(name: &'static str) {
    update(|state| state.name = Some(name));
}

pub(crate) fn replay() {
    update(|state| state.outcome = Some("replayed"));
}

pub(crate) fn committed(count: usize) {
    update(|state| {
        state.items = Some(count);
        state.outcome = Some(if count == 0 { "noop" } else { "success" });
    });
}

pub(super) fn phase(name: &'static str, seconds: f64) {
    if matches!(
        name,
        "sync.validate"
            | "db.acquire"
            | "db.begin"
            | "sync.resolve"
            | "db.workspace.lock"
            | "db.receipt_lock"
            | "sync.apply"
            | "sync.persist"
            | "db.commit"
    ) {
        update(|state| state.phases.push((name, seconds)));
    }
}

fn result(status: StatusCode) -> &'static str {
    match status {
        // Browser session creation finishes with a redirect.
        StatusCode::SEE_OTHER => "success",
        StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => "conflict",
        status if status.is_client_error() => "rejected",
        status if status.is_success() => "success",
        _ => "error",
    }
}

impl Activity {
    pub(super) fn record(
        &self,
        metrics: &Metrics,
        context: &Context,
        route: &str,
        protocol: &'static str,
        status: StatusCode,
        seconds: f64,
    ) {
        let Some(name) = self.name else { return };
        let scope = if route.contains("/shares") {
            "shared"
        } else {
            "personal"
        };
        let outcome = self.outcome.unwrap_or_else(|| result(status));
        let operation = KeyValue::new("operation", name);
        let labels = [
            operation.clone(),
            KeyValue::new("scope", scope),
            KeyValue::new("protocol", protocol),
        ];
        context
            .span()
            .set_attribute(KeyValue::new("youdo.action", name));
        metrics.operations.add(
            1,
            &[
                labels[0].clone(),
                labels[1].clone(),
                labels[2].clone(),
                KeyValue::new("outcome", outcome),
            ],
        );
        // Fast replays and rejected requests would skew processing percentiles.
        if outcome != "success" {
            return;
        }
        metrics.processing.record(seconds, &labels);
        for &(phase, elapsed) in &self.phases {
            metrics
                .processing_phase
                .record(elapsed, &[operation.clone(), KeyValue::new("phase", phase)]);
        }
        if let Some(count) = self.items {
            metrics.committed.add(1, &labels);
            metrics.items.add(count as u64, &[operation]);
        }
    }

    pub(super) fn start(operation: &'static str) -> Mutex<Self> {
        let name = match operation {
            "task_create" | "task_update" | "task_delete" | "list_create" | "list_update"
            | "group_create" | "group_update" | "command_unknown" | "upload_commit"
            | "list_share" | "share_revoke" | "share_accept" | "workspace_write"
            | "shared_list_write" => Some(operation),
            _ => None,
        };
        Mutex::new(Self {
            name,
            ..Self::default()
        })
    }
}

#[cfg(test)]
mod tests;
