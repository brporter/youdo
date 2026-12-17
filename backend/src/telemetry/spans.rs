use super::Export;
use opentelemetry::{
    Context, KeyValue,
    trace::{FutureExt, SpanKind, Status, TraceContextExt, Tracer},
};
use sqlx::{PgPool, Postgres, Transaction, pool::PoolConnection};
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(crate) async fn acquire(pool: &PgPool) -> sqlx::Result<PoolConnection<Postgres>> {
    client("db.acquire", pool.acquire()).await
}

pub(crate) async fn begin(pool: &PgPool) -> sqlx::Result<Transaction<'static, Postgres>> {
    let connection = acquire(pool).await?;
    client("db.begin", Transaction::begin(connection, None)).await
}

// Count overlapping children once. Each span has its own clock.
#[derive(Default)]
pub(super) struct Children {
    active: usize,
    started: Option<Instant>,
    covered: Duration,
}

struct Child(Arc<Mutex<Children>>);

impl Child {
    fn start(parent: &Context) -> Option<Self> {
        let clock = parent.get::<Arc<Mutex<Children>>>()?.clone();
        {
            let mut state = clock.lock().expect("trace clock");
            state.started.get_or_insert_with(Instant::now);
            state.active += 1;
        }
        Some(Self(clock))
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let mut state = self.0.lock().expect("trace clock");
        state.active -= 1;
        if state.active == 0 {
            let start = state.started.take().expect("active child");
            state.covered += start.elapsed();
        }
    }
}

pub(super) fn attribution(context: &Context, elapsed: Duration) {
    let state = context
        .get::<Arc<Mutex<Children>>>()
        .expect("trace clock")
        .lock()
        .expect("trace clock");
    let gap = elapsed.saturating_sub(state.covered);
    context.span().set_attribute(KeyValue::new(
        "youdo.unattributed_ms",
        gap.as_secs_f64() * 1000.0,
    ));
}

#[derive(Default)]
struct Totals {
    calls: i64,
    errors: i64,
    elapsed: Duration,
}

const ITEM_COUNT: &str = "youdo.item_count";
const QUERY_COUNT: &str = "youdo.query_count";

type Queries = Arc<Mutex<BTreeMap<&'static str, Totals>>>;

// Keep one timing summary per query kind for bulk writes.
pub(crate) async fn bulk<T, E>(
    name: &'static str,
    items: usize,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    // Keep nested write futures off the request stack.
    let work = Box::pin(work);
    if items == 0 || Context::current().get::<Queries>().is_some() {
        return work.await;
    }
    let Some(phase) = Phase::start(name, SpanKind::Internal) else {
        return work.await;
    };
    let queries = Queries::default();
    let result = work
        .with_context(phase.context.with_value(queries.clone()))
        .await;
    {
        let totals = queries.lock().expect("bulk queries");
        let span = phase.context.span();
        let calls: i64 = totals.values().map(|total| total.calls).sum();
        span.set_attributes([
            KeyValue::new(ITEM_COUNT, items as i64),
            KeyValue::new(QUERY_COUNT, calls),
        ]);
        for (query, total) in totals.iter() {
            span.add_event(
                *query,
                vec![
                    KeyValue::new(QUERY_COUNT, total.calls),
                    KeyValue::new("youdo.query_errors", total.errors),
                    KeyValue::new("youdo.duration_ms", total.elapsed.as_secs_f64() * 1000.0),
                ],
            );
        }
    }
    phase.finish(PhaseResult::from(&result));
    result
}

pub(crate) async fn query<T>(
    name: &'static str,
    work: impl Future<Output = sqlx::Result<T>>,
) -> sqlx::Result<T> {
    let context = Context::current();
    let Some(queries) = context.get::<Queries>() else {
        return client(name, work).await;
    };
    let _child = Child::start(&context);
    let start = Instant::now();
    let result = work.await;
    let mut totals = queries.lock().expect("bulk queries");
    let total = totals.entry(name).or_default();
    total.calls += 1;
    total.elapsed += start.elapsed();
    total.errors += i64::from(result.is_err());
    result
}

// A batch fetch is a single round trip regardless of the number of rows.
pub(crate) async fn fetch<T>(
    name: &'static str,
    work: impl Future<Output = sqlx::Result<Vec<T>>>,
) -> sqlx::Result<Vec<T>> {
    client(name, async {
        let rows = work.await?;
        Context::current().span().set_attributes([
            KeyValue::new(ITEM_COUNT, rows.len() as i64),
            KeyValue::new(QUERY_COUNT, 1_i64),
        ]);
        Ok(rows)
    })
    .await
}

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
    let Some(phase) = Phase::start(name, SpanKind::Internal) else {
        return work();
    };
    let _guard = phase.context.clone().attach();
    let result = work();
    phase.finish(PhaseResult::Ok);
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
    phase.finish(PhaseResult::from(&result));
    result
}

enum PhaseResult {
    Ok,
    Error,
}

impl<T, E> From<&Result<T, E>> for PhaseResult {
    fn from(result: &Result<T, E>) -> Self {
        match result {
            Ok(_) => Self::Ok,
            Err(_) => Self::Error,
        }
    }
}

struct Phase {
    _child: Option<Child>,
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
            _child: Child::start(&parent),
            context: parent
                .with_span(span)
                .with_value(Arc::new(Mutex::new(Children::default()))),
            export,
            name,
            started: Instant::now(),
            kind,
        })
    }

    fn finish(self, result: PhaseResult) {
        let elapsed = self.started.elapsed();
        attribution(&self.context, elapsed);
        super::activity::phase(self.name, elapsed.as_secs_f64());
        if matches!(
            self.name,
            "db.acquire"
                | "db.begin"
                | "db.workspace.lock"
                | "db.receipt_lock"
                | "db.commit"
                | "mail.send"
                | "oidc.exchange"
                | "sync.apply"
        ) {
            self.export
                .metrics
                .phase
                .record(elapsed.as_secs_f64(), &[KeyValue::new("phase", self.name)]);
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
