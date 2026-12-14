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
