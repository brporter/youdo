use super::Export;
use opentelemetry::{
    Context, KeyValue,
    trace::{FutureExt, SpanKind, Status, TraceContextExt, Tracer},
};
use std::{future::Future, sync::Arc, time::Instant};

pub(crate) async fn client<T, E>(
    name: &'static str,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    phase(name, SpanKind::Client, work).await
}

pub(crate) async fn internal<T, E>(
    name: &'static str,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    phase(name, SpanKind::Internal, work).await
}

pub(crate) fn local<T>(name: &'static str, work: impl FnOnce() -> T) -> T {
    let parent = Context::current();
    let Some(export) = parent.get::<Arc<Export>>() else {
        return work();
    };
    let context = parent.with_span(
        export
            .tracer
            .span_builder(name)
            .with_kind(SpanKind::Internal)
            .start_with_context(&export.tracer, &parent),
    );
    let _guard = context.clone().attach();
    let started = Instant::now();
    let result = work();
    super::activity::phase(name, started.elapsed().as_secs_f64());
    context.span().end();
    result
}

pub(crate) fn outcome(value: &'static str) {
    Context::current()
        .span()
        .set_attribute(KeyValue::new("youdo.outcome", value));
}

async fn phase<T, E>(
    name: &'static str,
    kind: SpanKind,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let Some(phase) = Phase::start(name, kind) else {
        return work.await;
    };
    let result = work.with_context(phase.context.clone()).await;
    phase.finish(if result.is_ok() {
        PhaseResult::Ok
    } else {
        PhaseResult::Error
    });
    result
}

enum PhaseResult {
    Ok,
    Error,
}

struct Phase {
    export: Arc<Export>,
    context: Context,
    name: &'static str,
    started: Instant,
    kind: SpanKind,
}

impl Phase {
    fn start(name: &'static str, kind: SpanKind) -> Option<Self> {
        let parent = Context::current();
        let export = parent.get::<Arc<Export>>()?.clone();
        let span = export
            .tracer
            .span_builder(name)
            .with_kind(kind.clone())
            .start_with_context(&export.tracer, &parent);
        Some(Self {
            context: parent.with_span(span),
            export,
            name,
            started: Instant::now(),
            kind,
        })
    }

    fn finish(self, result: PhaseResult) {
        super::activity::phase(self.name, self.started.elapsed().as_secs_f64());
        if matches!(
            self.name,
            "db.begin"
                | "db.workspace.lock"
                | "db.receipt_lock"
                | "db.commit"
                | "mail.send"
                | "oidc.exchange"
                | "sync.apply"
        ) {
            self.export.metrics.phase.record(
                self.started.elapsed().as_secs_f64(),
                &[KeyValue::new("phase", self.name)],
            );
        }
        if matches!(result, PhaseResult::Error) {
            self.context
                .span()
                .set_attribute(KeyValue::new("youdo.outcome", "error"));
            if self.kind == SpanKind::Client {
                self.context
                    .span()
                    .set_status(Status::error("operation_failed"));
            }
        }
        self.context.span().end();
    }
}
