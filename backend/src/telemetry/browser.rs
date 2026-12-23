use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Request, State, rejection::JsonRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use opentelemetry::KeyValue;
use serde::Deserialize;

use super::{Telemetry, http::BROWSER_ROUTE};

const BODY_LIMIT: usize = 8 * 1024;
const REPORT_RATE: f64 = 20.;
const REPORT_BURST: f64 = 40.;
const OUTCOME_COUNT: usize = 9;
const SAMPLE_LIMIT: usize = 64;
const ROW_LIMIT: usize = 90;
const COUNT_LIMIT: u16 = 1000;
const BATCH_LIMIT: u16 = 2000;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Reporting {
    #[default]
    Disabled,
    Enabled,
}

#[derive(Clone)]
struct Browser {
    telemetry: Telemetry,
    origin: String,
    reporting: Reporting,
    bucket: Arc<Mutex<(Instant, f64)>>,
}

pub(crate) fn routes(telemetry: Telemetry, origin: String, reporting: Reporting) -> Router {
    let state = Browser {
        telemetry,
        origin,
        reporting,
        bucket: Arc::new(Mutex::new((Instant::now(), REPORT_BURST))),
    };
    Router::new()
        .route(BROWSER_ROUTE, post(report))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(state)
}

macro_rules! labels {
    ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Deserialize)]
        enum $name { $(#[serde(rename = $label)] $variant),+ }
        impl $name {
            fn label(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }
    };
}

labels!(Operation {
    Session => "session", Logout => "logout",
    Shares => "shares", ShareCatalog => "share_catalog",
    SyncRead => "sync_read", SyncWrite => "sync_write", SyncUpload => "sync_upload",
});
labels!(Interaction {
    Navigate => "navigate", Search => "search", Filter => "filter", Edit => "edit",
    Reorder => "reorder", Completion => "completion", Transfer => "transfer", Undo => "undo",
    RemoveList => "removeList", RemoveGroup => "removeGroup", Retry => "retry", Conflict => "conflict",
    Queue => "queue", Network => "network", Confirmation => "confirmation", Render => "render",
    SyncVisibleWake => "syncVisibleWake", SyncVisibleRead => "syncVisibleRead", SyncVisibleEmpty => "syncVisibleEmpty",
    SyncHiddenWake => "syncHiddenWake", SyncHiddenRead => "syncHiddenRead", SyncHiddenEmpty => "syncHiddenEmpty",
});
labels!(Outcome {
    Started => "started", Ok => "ok", Redirect => "redirect", ClientError => "client_error",
    ServerError => "server_error", Network => "network", Timeout => "timeout", Aborted => "aborted", Other => "other",
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    operation: Operation,
    outcome: Outcome,
    count: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    version: u8,
    rows: Vec<Row>,
    #[serde(default)]
    samples: Vec<(Interaction, u32)>,
}

impl Batch {
    fn valid(&self) -> bool {
        if self.version != 1
            || (self.rows.is_empty() && self.samples.is_empty())
            || self.rows.len() > ROW_LIMIT
            || self.samples.len() > SAMPLE_LIMIT
        {
            return false;
        }

        let mut pairs = [false; ROW_LIMIT];
        let mut total = 0_u16;
        for row in &self.rows {
            if !(1..=COUNT_LIMIT).contains(&row.count) {
                return false;
            }
            let index = row.operation as usize * OUTCOME_COUNT + row.outcome as usize;
            if std::mem::replace(&mut pairs[index], true) {
                return false;
            }
            total += row.count;
            if total > BATCH_LIMIT {
                return false;
            }
        }
        true
    }
}

impl Browser {
    fn allow(&self) -> bool {
        let mut state = self.bucket.lock().expect("report token bucket");
        let now = Instant::now();
        let tokens =
            (state.1 + now.duration_since(state.0).as_secs_f64() * REPORT_RATE).min(REPORT_BURST);
        let allowed = tokens >= 1.;
        *state = (now, if allowed { tokens - 1. } else { tokens });
        allowed
    }

    fn result(&self, result: &'static str, status: StatusCode) -> Response {
        if let Some(export) = &self.telemetry.export {
            export
                .metrics
                .batches
                .add(1, &[KeyValue::new("result", result)]);
        }
        status.into_response()
    }
}

async fn report(State(state): State<Browser>, req: Request) -> Response {
    let Some(export) = state
        .telemetry
        .export
        .as_ref()
        .filter(|_| state.reporting == Reporting::Enabled)
    else {
        return state.result("disabled", StatusCode::NOT_FOUND);
    };
    let headers = req.headers();
    if crate::auth::check_origin(headers, &state.origin).is_err()
        || headers.get_all(header::ORIGIN).iter().count() != 1
        || headers.contains_key(header::AUTHORIZATION)
        || headers
            .get_all("sec-fetch-site")
            .iter()
            .any(|value| value != "same-origin")
    {
        return state.result("invalid", StatusCode::FORBIDDEN);
    }
    if !state.allow() {
        let mut response = state.result("throttled", StatusCode::TOO_MANY_REQUESTS);
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, "1".parse().expect("retry delay"));
        return response;
    }
    let batch = match super::internal("browser.decode", Json::<Batch>::from_request(req, &())).await
    {
        Ok(Json(batch)) if batch.valid() => batch,
        Err(JsonRejection::MissingJsonContentType(_)) => {
            return state.result("invalid", StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return state.result("invalid", StatusCode::PAYLOAD_TOO_LARGE);
        }
        _ => return state.result("invalid", StatusCode::BAD_REQUEST),
    };
    for (event, millis) in batch.samples {
        let label = KeyValue::new("phase", event.label());
        if matches!(
            event,
            Interaction::Queue
                | Interaction::Network
                | Interaction::Confirmation
                | Interaction::Render
        ) {
            export
                .metrics
                .experience
                .record(f64::from(millis) / 1000., &[label]);
        } else {
            export
                .metrics
                .interactions
                .add(1, &[KeyValue::new("operation", event.label())]);
        }
    }
    for row in batch.rows {
        let operation = KeyValue::new("operation", row.operation.label());
        if matches!(row.outcome, Outcome::Started) {
            export.metrics.attempts.add(row.count.into(), &[operation]);
        } else {
            export.metrics.results.add(
                row.count.into(),
                &[operation, KeyValue::new("outcome", row.outcome.label())],
            );
        }
    }
    state.result("accepted", StatusCode::NO_CONTENT)
}
