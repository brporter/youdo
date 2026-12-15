use super::mail::MailCounters;
use opentelemetry::{
    KeyValue,
    metrics::{Counter, Histogram, MeterProvider, ObservableCounter, ObservableGauge},
};
use opentelemetry_sdk::metrics::SdkMeterProvider;
use sqlx::PgPool;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const SECONDS: &[f64] = &[
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1., 2.5, 5., 10., 30.,
];
const BYTES: &[f64] = &[
    0., 32., 64., 128., 256., 512., 1024., 2048., 4096., 8192., 16384., 32768., 65536., 131072.,
    262144., 524288., 1048576., 2097152., 4194304., 8388608., 16777216.,
];
const SIGNUP_STALE: u64 = 60;

pub(super) struct Metrics {
    pub(super) operations: Counter<u64>,
    pub(super) committed: Counter<u64>,
    pub(super) items: Counter<u64>,
    pub(super) processing: Histogram<f64>,
    pub(super) processing_phase: Histogram<f64>,
    pub(super) experience: Histogram<f64>,
    pub(super) interactions: Counter<u64>,
    pub(super) requests: Counter<u64>,
    pub(super) duration: Histogram<f64>,
    pub(super) cancelled: Counter<u64>,
    pub(super) request_body: Histogram<u64>,
    pub(super) response_body: Histogram<u64>,
    pub(super) unmeasured: Counter<u64>,
    pub(super) phase: Histogram<f64>,
    pub(super) mail: MailCounters,
    pub(super) attempts: Counter<u64>,
    pub(super) results: Counter<u64>,
    pub(super) batches: Counter<u64>,
    _signups: ObservableCounter<u64>,
    _refresh: ObservableGauge<u64>,
    _heartbeat: ObservableGauge<u64>,
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Default)]
pub(super) struct Signup(Mutex<Option<(u64, u64)>>);

impl Signup {
    pub(super) async fn refresh(self: Arc<Self>, pool: PgPool) {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let query = sqlx::query_scalar::<_, i64>(
                "SELECT total FROM telemetry_signup_total WHERE singleton",
            )
            .fetch_one(&pool);
            if let Ok(Ok(total)) = tokio::time::timeout(Duration::from_secs(2), query).await {
                *self.0.lock().expect("signup cache") = Some((total as u64, unix_seconds()));
            }
        }
    }
}

impl Metrics {
    pub(super) fn new(provider: &SdkMeterProvider, signup: Arc<Signup>) -> Self {
        let meter = provider.meter("youdo");
        let counter = |name| meter.u64_counter(name).build();
        let time = |name| {
            meter
                .f64_histogram(name)
                .with_unit("s")
                .with_boundaries(SECONDS.to_vec())
                .build()
        };
        let bytes = |name| {
            meter
                .u64_histogram(name)
                .with_unit("By")
                .with_boundaries(BYTES.to_vec())
                .build()
        };
        let cache = signup.clone();
        let metrics = Self {
            operations: counter("youdo_operations"),
            committed: counter("youdo_mutations_committed"),
            items: counter("youdo_operation_items"),
            processing: time("youdo_operation_duration"),
            processing_phase: time("youdo_operation_phase_duration"),
            // Offline edits may spend hours in the queue.
            experience: meter
                .f64_histogram("youdo_browser_duration")
                .with_unit("s")
                .with_boundaries([SECONDS, &[60., 300., 1800., 3600., 21600., 86400.]].concat())
                .build(),
            interactions: counter("youdo_browser_interactions"),
            requests: counter("youdo_http_requests"),
            duration: time("youdo_http_duration"),
            cancelled: counter("youdo_http_cancelled"),
            request_body: bytes("youdo_http_request_body"),
            response_body: bytes("youdo_http_response_body"),
            unmeasured: counter("youdo_http_body_unmeasured"),
            phase: time("youdo_phase_duration"),
            mail: MailCounters::new(&meter),
            attempts: counter("youdo_browser_attempts"),
            results: counter("youdo_browser_results"),
            batches: counter("youdo_browser_batches"),
            _signups: meter
                .u64_observable_counter("youdo_account_signups")
                .with_callback(move |observer| {
                    if let Some((total, read)) = *cache.0.lock().expect("signup cache")
                        && unix_seconds().saturating_sub(read) <= SIGNUP_STALE
                    {
                        observer.observe(total, &[]);
                    }
                })
                .build(),
            _refresh: meter
                .u64_observable_gauge("youdo_signup_refresh")
                .with_unit("s")
                .with_callback(move |observer| {
                    if let Some((_, read)) = *signup.0.lock().expect("signup cache") {
                        observer.observe(read, &[]);
                    }
                })
                .build(),
            _heartbeat: meter
                .u64_observable_gauge("youdo_telemetry_heartbeat")
                .with_unit("s")
                .with_callback(|observer| observer.observe(unix_seconds(), &[]))
                .build(),
        };
        // Give low-volume actions a zero baseline before the first Prometheus scrape.
        for operation in [
            "task_create",
            "task_update",
            "task_reorder",
            "task_delete",
            "task_restore",
            "task_complete",
            "task_reopen",
            "task_complete_recurring",
            "task_reopen_recurring",
            "task_rename",
            "task_notes",
            "task_move_list",
            "task_due",
            "task_recurrence",
            "task_prioritize",
            "task_unprioritize",
            "today_add",
            "today_remove",
            "reminder_set",
            "reminder_dismiss",
            "reminder_delivered",
            "step_add",
            "step_remove",
            "step_edit",
            "step_complete",
            "step_reopen",
            "step_reorder",
            "list_create",
            "list_sort",
            "list_move_group",
            "list_rename",
            "list_reorder",
            "list_remove_move",
            "list_remove_delete",
            "group_create",
            "group_rename",
            "group_reorder",
            "group_remove",
            "selection_restore",
            "workspace_import",
            "guest_merge",
            "list_share",
            "share_accept",
            "share_revoke",
        ] {
            let sharing = matches!(operation, "list_share" | "share_accept" | "share_revoke");
            let personal_only = operation.starts_with("list_")
                || operation.starts_with("group_")
                || matches!(
                    operation,
                    "selection_restore" | "workspace_import" | "guest_merge"
                );
            metrics
                .items
                .add(0, &[KeyValue::new("operation", operation)]);
            for scope in ["personal", "shared"] {
                if (sharing && scope == "personal")
                    || (!sharing && personal_only && scope == "shared")
                {
                    continue;
                }
                let labels = [
                    KeyValue::new("operation", operation),
                    KeyValue::new("scope", scope),
                    KeyValue::new("protocol", if sharing { "common" } else { "v2" }),
                ];
                metrics.committed.add(0, &labels);
                for outcome in [
                    "success", "replayed", "conflict", "noop", "rejected", "error",
                ] {
                    metrics.operations.add(
                        0,
                        &[
                            labels[0].clone(),
                            labels[1].clone(),
                            labels[2].clone(),
                            KeyValue::new("outcome", outcome),
                        ],
                    );
                }
            }
        }
        metrics.operations.add(
            0,
            &[
                KeyValue::new("operation", "sign_in"),
                KeyValue::new("scope", "personal"),
                KeyValue::new("protocol", "common"),
                KeyValue::new("outcome", "success"),
            ],
        );
        for event in [
            "navigate",
            "search",
            "filter",
            "edit",
            "reorder",
            "completion",
            "transfer",
            "undo",
            "removeList",
            "removeGroup",
            "retry",
            "conflict",
        ] {
            metrics
                .interactions
                .add(0, &[KeyValue::new("operation", event)]);
        }
        for traffic in ["app", "static", "system", "telemetry", "other"] {
            metrics
                .cancelled
                .add(0, &[KeyValue::new("traffic", traffic)]);
        }
        for result in ["accepted", "invalid", "throttled", "disabled"] {
            metrics.batches.add(0, &[KeyValue::new("result", result)]);
        }
        metrics
    }
}
