mod activity;
pub(crate) use activity::{action, committed, replay};
mod body;
pub(crate) use body::TracedJson;
pub(crate) mod browser;
mod http;
mod mail;
mod metrics;
mod spans;

pub(crate) use http::{Operation, allow_legacy_hint, measure, refine_command};
pub(crate) use mail::{MailKind, RESEND, SMTP2GO, mail_attempt};
pub(crate) use spans::{acquire, begin, bulk, client, fetch, internal, local, outcome, query};

use std::{
    env,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{Protocol, RetryPolicy, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::{
    Resource,
    metrics::{PeriodicReader, SdkMeterProvider},
    trace::{BatchConfigBuilder, BatchSpanProcessor, Sampler, SdkTracer, SdkTracerProvider},
};
use sqlx::PgPool;

#[derive(Clone, Default)]
pub(crate) struct Telemetry {
    export: Option<Arc<Export>>,
}

struct Export {
    tracer: SdkTracer,
    metrics: metrics::Metrics,
}

pub(crate) struct Providers {
    traces: SdkTracerProvider,
    meters: SdkMeterProvider,
    signup: tokio::task::JoinHandle<()>,
}

fn setting(name: &str, default: u64, limit: u64) -> Duration {
    Duration::from_millis(
        env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .filter(|value| (1..=limit).contains(value))
            .unwrap_or(default),
    )
}

fn environment(value: Option<&str>) -> &'static str {
    match value {
        Some("production") => "production",
        Some("test") => "test",
        _ => "development",
    }
}

fn resource(revision: Option<String>) -> Resource {
    let revision = revision
        .filter(|value| value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit()));
    Resource::builder_empty()
        .with_service_name("youdo-api")
        .with_attributes([
            opentelemetry::KeyValue::new(
                "service.version",
                revision.unwrap_or_else(|| "unknown".into()),
            ),
            opentelemetry::KeyValue::new(
                "deployment.environment.name",
                environment(env::var("YOUDO_OTEL_ENVIRONMENT").ok().as_deref()),
            ),
        ])
        .build()
}

fn otlp_origin(setting: Option<String>) -> String {
    setting.unwrap_or_else(|| "http://127.0.0.1:4318".into())
}

#[derive(Default)]
struct SdkWarning(Mutex<Option<Instant>>);

impl
    tracing_subscriber::fmt::FormatEvent<
        tracing_subscriber::Registry,
        tracing_subscriber::fmt::format::DefaultFields,
    > for SdkWarning
{
    fn format_event(
        &self,
        _: &tracing_subscriber::fmt::FmtContext<
            '_,
            tracing_subscriber::Registry,
            tracing_subscriber::fmt::format::DefaultFields,
        >,
        mut writer: tracing_subscriber::fmt::format::Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> std::fmt::Result {
        if !event.metadata().target().starts_with("opentelemetry_sdk") {
            return Ok(());
        }

        let mut last = self.0.lock().expect("telemetry warning deadline");
        let now = Instant::now();
        if last.is_none_or(|last| now.duration_since(last) >= Duration::from_secs(30)) {
            *last = Some(now);
            return writeln!(writer, "Telemetry SDK queue or export failure");
        }
        Ok(())
    }
}

fn warn_sdk() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(std::io::stderr)
        .event_format(SdkWarning::default())
        .try_init();
}

impl Telemetry {
    pub(crate) async fn start(pool: PgPool) -> (Self, Option<Providers>) {
        if env::var("YOUDO_OTEL_ENABLED").as_deref() != Ok("1") {
            return (Self::default(), None);
        }
        warn_sdk();
        match tokio::task::spawn_blocking(move || Self::initialize(pool)).await {
            Ok(Ok((telemetry, providers))) => (telemetry, Some(providers)),
            _ => {
                eprintln!("Telemetry exporter initialization failed");
                (Self::default(), None)
            }
        }
    }

    fn initialize(
        pool: PgPool,
    ) -> Result<(Self, Providers), Box<dyn std::error::Error + Send + Sync>> {
        let timeout = Duration::from_secs(3);
        let endpoint = otlp_origin(env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok());
        let endpoint = endpoint.trim_end_matches('/');
        if !reqwest::Url::parse(endpoint).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && url.path() == "/"
        }) {
            return Err("expected an HTTP origin for OTLP export".into());
        }
        let spans = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_timeout(timeout)
            .with_retry_policy(RetryPolicy::disabled())
            .with_endpoint(format!("{endpoint}/v1/traces"))
            .build()?;
        let metrics = opentelemetry_otlp::MetricExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_timeout(timeout)
            .with_retry_policy(RetryPolicy::disabled())
            .with_endpoint(format!("{endpoint}/v1/metrics"))
            .build()?;

        let resource = resource(env::var("YOUDO_REVISION").ok());
        let processor = BatchSpanProcessor::builder(spans)
            .with_batch_config(
                BatchConfigBuilder::default()
                    .with_max_queue_size(2048)
                    .with_max_export_batch_size(256)
                    .with_scheduled_delay(setting("OTEL_BSP_SCHEDULE_DELAY", 2000, 30_000))
                    .build(),
            )
            .build();
        let traces = SdkTracerProvider::builder()
            .with_resource(resource.clone())
            .with_sampler(Sampler::AlwaysOn)
            .with_id_generator(http::NonzeroIds)
            .with_max_attributes_per_span(24)
            .with_span_processor(processor)
            .build();
        let meters = SdkMeterProvider::builder()
            .with_resource(resource)
            .with_reader(
                PeriodicReader::builder(metrics)
                    .with_interval(setting("OTEL_METRIC_EXPORT_INTERVAL", 15_000, 60_000))
                    .build(),
            )
            .build();

        let signup = Arc::new(metrics::Signup::default());
        let telemetry = Self::new(
            traces.tracer("youdo"),
            metrics::Metrics::new(&meters, signup.clone()),
        );
        let signup = tokio::spawn(signup.refresh(pool));
        Ok((
            telemetry,
            Providers {
                traces,
                meters,
                signup,
            },
        ))
    }

    fn new(tracer: SdkTracer, metrics: metrics::Metrics) -> Self {
        Self {
            export: Some(Arc::new(Export { tracer, metrics })),
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.export.is_some()
    }
}

impl Providers {
    pub(crate) async fn shutdown(self) {
        self.signup.abort();
        let _ = self.signup.await;
        // Each provider flushes its own bounded queue during shutdown.
        let traces = tokio::task::spawn_blocking(move || {
            self.traces.shutdown_with_timeout(Duration::from_secs(6))
        });
        let meters = tokio::task::spawn_blocking(move || {
            self.meters.shutdown_with_timeout(Duration::from_secs(6))
        });
        let _ = tokio::time::timeout(Duration::from_secs(8), async {
            let _ = tokio::join!(traces, meters);
        })
        .await;
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use tests::{mail_counts, trace_app};
