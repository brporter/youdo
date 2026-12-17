use super::*;
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{Request, StatusCode},
    routing::{get, post},
};
use opentelemetry::{Value, trace::SpanId};
use opentelemetry_sdk::{
    metrics::{InMemoryMetricExporter, data::AggregatedMetrics},
    trace::{InMemorySpanExporter, SpanData},
};
use std::sync::Arc;
use tokio::sync::Barrier;
use tower::ServiceExt;

fn signals() -> (
    Telemetry,
    SdkTracerProvider,
    InMemorySpanExporter,
    SdkMeterProvider,
    InMemoryMetricExporter,
) {
    let spans = InMemorySpanExporter::default();
    let traces = SdkTracerProvider::builder()
        .with_simple_exporter(spans.clone())
        .build();
    let exported = InMemoryMetricExporter::default();
    let meters = SdkMeterProvider::builder()
        .with_reader(
            PeriodicReader::builder(exported.clone())
                .with_interval(Duration::from_secs(600))
                .build(),
        )
        .build();
    let telemetry = Telemetry::new(
        traces.tracer("test"),
        metrics::Metrics::new(&meters, Arc::default()),
    );
    (telemetry, traces, spans, meters, exported)
}

fn attr<'a>(span: &'a SpanData, name: &str) -> Option<&'a Value> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == name)
        .map(|kv| &kv.value)
}

fn request(method: &str, path: &str, body: impl Into<Body>) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header(
            "traceparent",
            "00-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbb-01",
        )
        .header("tracestate", "provider=canary-tracestate")
        .header("baggage", "secret=canary-baggage")
        .header("x-request-id", "canary-request-id")
        .body(body.into())
        .unwrap()
}

#[tokio::test]
async fn overlapping_roots_keep_their_own_children() {
    let (telemetry, _provider, exporter, meters, metric_export) = signals();
    let barrier = Arc::new(Barrier::new(2));
    let handler = post(move |body: Bytes| {
        let barrier = barrier.clone();
        async move {
            internal("sync.write", async {
                barrier.wait().await;
                client("db.begin", async { Ok::<_, ()>(()) }).await?;
                outcome("created");
                Ok::<_, ()>(local("workspace.validate", || body))
            })
            .await
            .unwrap()
        }
    });
    let router = crate::wrap(
        Router::new()
            .route("/api/v2/tasks/{id}", handler)
            .route(
                "/api/panic",
                get(async || -> StatusCode { panic!("synthetic panic text") }),
            )
            .route("/file", get(|| async { "asset" })),
        telemetry,
    );
    let text = "Café 🎉";
    let a = router.clone().oneshot(request(
        "POST",
        "/api/v2/tasks/synthetic-a?text=canary",
        text,
    ));
    let b = router
        .clone()
        .oneshot(request("POST", "/api/v2/tasks/synthetic-b", text));
    let (a, b) = tokio::join!(a, b);
    let mut ids = Vec::new();
    for reply in [a.unwrap(), b.unwrap()] {
        ids.push(reply.headers()["x-request-id"].to_str().unwrap().to_owned());
        assert_eq!(to_bytes(reply.into_body(), 128).await.unwrap(), text);
    }
    let panic = router
        .clone()
        .oneshot(request("GET", "/api/panic", ""))
        .await
        .unwrap();
    assert_eq!(panic.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(panic.headers()["x-content-type-options"], "nosniff");
    let panic_id = panic.headers()["x-request-id"].to_str().unwrap().to_owned();
    assert!(to_bytes(panic.into_body(), 128).await.unwrap().is_empty());
    for (method, path) in [
        ("CUSTOM", "/missing"),
        ("GET", "/file"),
        ("OPTIONS", "/api/v2/tasks/id"),
        ("HEAD", "/file"),
    ] {
        router
            .clone()
            .oneshot(request(method, path, ""))
            .await
            .unwrap();
    }

    let spans = exporter.get_finished_spans().unwrap();
    assert_ne!(ids[0], ids[1]);
    for id in ids {
        let tree: Vec<_> = spans
            .iter()
            .filter(|span| span.span_context.trace_id().to_string() == id)
            .collect();
        let root = tree
            .iter()
            .find(|span| span.parent_span_id == SpanId::INVALID)
            .unwrap();
        let parent = tree.iter().find(|span| span.name == "sync.write").unwrap();
        assert_eq!(tree.len(), 4);
        assert_eq!(root.name, "POST /api/v2/tasks/{id}");
        assert_eq!(
            attr(root, "http.request.body.size"),
            Some(&Value::I64(text.len() as i64))
        );
        assert_eq!(
            attr(root, "http.response.body.size"),
            Some(&Value::I64(text.len() as i64))
        );
        assert_eq!(parent.parent_span_id, root.span_context.span_id());
        assert!(
            tree.iter()
                .filter(|child| matches!(child.name.as_ref(), "db.begin" | "workspace.validate"))
                .all(|child| child.parent_span_id == parent.span_context.span_id())
        );
    }
    let panic = spans
        .iter()
        .find(|span| span.span_context.trace_id().to_string() == panic_id)
        .unwrap();
    assert_eq!(
        attr(panic, "http.response.status_code"),
        Some(&Value::I64(500))
    );
    assert!(!format!("{spans:?}").contains("canary"));
    assert!(!format!("{spans:?}").contains("synthetic panic text"));

    meters.force_flush().unwrap();
    let reports = metric_export.get_finished_metrics().unwrap();
    let metric = reports
        .iter()
        .flat_map(|r| r.scope_metrics())
        .flat_map(|s| s.metrics())
        .find(|m| m.name() == "youdo_http_request_body")
        .unwrap();
    assert_eq!(metric.unit(), "By");
    assert!(matches!(metric.data(), AggregatedMetrics::U64(_)));
}

#[tokio::test]
async fn cancellation_records_no_status() {
    let (telemetry, _provider, exporter, _, _) = signals();
    let router = crate::wrap(
        Router::new().route("/api/slow", get(|| std::future::pending::<StatusCode>())),
        telemetry,
    );
    assert!(
        tokio::time::timeout(
            Duration::from_millis(5),
            router.oneshot(request("GET", "/api/slow", ""))
        )
        .await
        .is_err()
    );
    let spans = exporter.get_finished_spans().unwrap();
    assert_eq!(spans.len(), 1);
    assert_eq!(attr(&spans[0], "http.response.status_code"), None);
    assert_eq!(
        attr(&spans[0], "error.type"),
        Some(&Value::from("cancelled"))
    );
}

#[tokio::test]
async fn browser_limits_apply_before_any_increment() {
    let (telemetry, _provider, exporter, _, _) = signals();
    let router = crate::wrap(
        browser::routes(telemetry.clone(), "https://example.test".into(), true),
        telemetry.clone(),
    );
    let disabled = crate::wrap(
        browser::routes(telemetry.clone(), "https://example.test".into(), false),
        telemetry,
    );
    let valid = r#"{"version":1,"rows":[{"operation":"session","outcome":"started","count":1},{"operation":"sync_write","outcome":"ok","count":2}]}"#;
    let send =
        |router: Router, origin: &str, content: &str, body: String, extra: Option<(&str, &str)>| {
            let mut request = Request::post(http::BROWSER_ROUTE)
                .header("origin", origin)
                .header("content-type", content);
            if let Some((name, value)) = extra {
                request = request.header(name, value);
            }
            router.oneshot(request.body(Body::from(body)).unwrap())
        };
    for (origin,content,body,extra,status) in [
        ("https://example.test","application/json",valid.to_owned(),None,204),
        ("https://example.test","application/json",r#"{"version":1,"rows":[],"samples":[["edit",0],["network",40]]}"#.into(),None,204),
        ("https://example.test","application/json",r#"{"version":1,"rows":[],"samples":[["syncVisibleWake",0],["syncVisibleRead",40],["syncVisibleEmpty",0],["syncHiddenWake",0],["syncHiddenRead",30],["syncHiddenEmpty",0]]}"#.into(),None,204),
        ("https://example.test","application/json",r#"{"version":1,"rows":[],"samples":[["private",0]]}"#.into(),None,400),
        ("https://evil.test","application/json",valid.to_owned(),None,403),
        ("https://example.test","application/json",valid.to_owned(),Some(("sec-fetch-site","cross-site")),403),
        ("https://example.test","application/json",valid.to_owned(),Some(("authorization","Bearer test")),403),
        ("https://example.test","text/plain",valid.to_owned(),None,415),
        ("https://example.test","application/json","a".repeat(8193),None,413),
        ("https://example.test","application/json",valid.replace("\"version\":1","\"version\":1,\"version\":1"),None,400),
        ("https://example.test","application/json",valid.replace("\"version\":1","\"version\":2"),None,400),
        ("https://example.test","application/json",valid.replace("\"version\":1","\"version\":1,\"extra\":false"),None,400),
        ("https://example.test","application/json",valid.replace("\"count\":1","\"count\":0"),None,400),
        ("https://example.test","application/json",valid.replace("\"count\":1","\"count\":1.5"),None,400),
        ("https://example.test","application/json",valid.replace("\"count\":1","\"count\":-1"),None,400),
        ("https://example.test","application/json",valid.replace("sync_write","session").replace("\"ok\"","\"started\""),None,400),
        ("https://example.test","application/json","{\"version\":1,\"rows\":[]}".into(),None,400),
        ("https://example.test","application/json",r#"{"version":1,"rows":[{"operation":"session","outcome":"started","count":1000},{"operation":"sync_read","outcome":"ok","count":999},{"operation":"sync_write","outcome":"ok","count":2}]}"#.into(),None,400),
    ] {
        let response = send(router.clone(),origin,content,body,extra).await.unwrap();
        assert_eq!(response.status(),status);
        assert!(response.headers().contains_key("x-request-id"));
    }

    let response = send(
        disabled,
        "https://example.test",
        "application/json",
        valid.into(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), 404);
    let mut throttled = false;
    for _ in 0..100 {
        let response = send(
            router.clone(),
            "https://example.test",
            "application/json",
            valid.into(),
            None,
        )
        .await
        .unwrap();
        if response.status() == 429 {
            assert_eq!(response.headers()["retry-after"], "1");
            throttled = true;
            break;
        }
    }
    assert!(throttled);
    assert!(
        exporter
            .get_finished_spans()
            .unwrap()
            .iter()
            .any(|s| s.name == "browser.decode")
    );
}

#[tokio::test]
async fn refinements_and_unknown_bodies_reach_trace() {
    struct Unread(Option<u64>);
    impl http_body::Body for Unread {
        type Data = Bytes;
        type Error = std::io::Error;

        fn size_hint(&self) -> http_body::SizeHint {
            let mut hint = http_body::SizeHint::new();
            if let Some(bytes) = self.0 {
                hint.set_exact(bytes);
            }
            hint
        }

        fn poll_frame(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
            panic!("telemetry must not drain a body")
        }
    }
    let (telemetry, _provider, exporter, _, _) = signals();
    let routes = Router::new()
        .route(
            "/api/v2/commands",
            post(async || {
                refine_command(Operation::TaskMove);
                for result in [Ok(()), Err("synthetic failure")] {
                    let _ = internal("sync.command", async move { result }).await;
                }
                for phase in [
                    "db.workspace.lock",
                    "db.receipt_lock",
                    "db.commit",
                    "mail.send",
                    "sync.apply",
                ] {
                    client(phase, async { Ok::<_, ()>(()) }).await.unwrap();
                }
                let _ = client("oidc.exchange", async { Err::<(), _>("private response") }).await;
                (StatusCode::SEE_OTHER, Body::new(Unread(None)))
            }),
        )
        .route("/api/empty", get(async || StatusCode::RESET_CONTENT));
    let untracked = request("PUT", "/api/workspace", Body::empty());
    allow_legacy_hint(&untracked);
    assert!(untracked.extensions().is_empty());
    let disabled = crate::wrap(routes.clone(), Telemetry::default());
    let response = disabled
        .oneshot(request("POST", "/api/v2/commands", Body::empty()))
        .await
        .unwrap();
    assert_eq!(response.status(), 303);
    let router = crate::wrap(routes, telemetry);
    let response = router
        .clone()
        .oneshot(request("POST", "/api/v2/commands", Body::new(Unread(None))))
        .await
        .unwrap();
    assert_eq!(response.status(), 303);
    drop(response);
    let response = router
        .clone()
        .oneshot(request("HEAD", "/api/empty", Body::empty()))
        .await
        .unwrap();
    assert_eq!(response.status(), 205);
    let response = router
        .clone()
        .oneshot(request("GET", "/api/empty", Body::empty()))
        .await
        .unwrap();
    assert_eq!(response.status(), 205);
    // OTel integers are signed. An oversized hint must never wrap.
    router
        .oneshot(request(
            "GET",
            "/api/empty",
            Body::new(Unread(Some(u64::MAX))),
        ))
        .await
        .unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    assert!(spans.iter().any(|span| span.name == "GET /api/empty"
        && attr(span, "youdo.request_size_source") == Some(&Value::from("exact_hint"))
        && attr(span, "http.request.body.size").is_none()));
    let root = spans
        .iter()
        .find(|span| span.name == "POST /api/v2/commands")
        .unwrap();
    assert_eq!(
        attr(root, "youdo.operation"),
        Some(&Value::from("task_move"))
    );
    assert_eq!(
        attr(root, "youdo.request_size_source"),
        Some(&Value::from("unknown"))
    );
    assert_eq!(
        attr(root, "youdo.response_size_source"),
        Some(&Value::from("unknown"))
    );
    let head = spans
        .iter()
        .find(|span| span.name == "HEAD /api/empty")
        .unwrap();
    assert_eq!(attr(head, "http.response.body.size"), Some(&Value::I64(0)));
    assert!(!format!("{spans:?}").contains("private response"));
}

#[test]
fn sdk_warning_omits_event_fields_and_is_rate_limited() {
    let subscriber = tracing_subscriber::fmt()
        .event_format(SdkWarning::default())
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!(target:"other-module", "ignored");
        tracing::warn!(target:"opentelemetry_sdk::fixture", "private fields");
        tracing::warn!(target:"opentelemetry_sdk::fixture", "second event");
    });
}

#[test]
fn export_defaults_have_a_local_endpoint_and_unknown_revision() {
    assert_eq!(otlp_origin(None), "http://127.0.0.1:4318");
    assert_eq!(
        resource(None).get(&opentelemetry::Key::new("service.version")),
        Some(Value::from("unknown"))
    );
}

#[test]
fn synchronous_phases_preserve_results_with_and_without_export() {
    fn work() -> u32 {
        7
    }
    assert_eq!(local("workspace.validate", work), 7);
    let (telemetry, _provider, _, _, _) = signals();
    let _scope = opentelemetry::Context::new()
        .with_value(telemetry.export.unwrap())
        .attach();
    assert_eq!(local("workspace.validate", work), 7);
}

pub(crate) async fn mail_counts(
    work: std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>>,
) -> std::collections::BTreeMap<(String, String), u64> {
    use opentelemetry::{Context, trace::FutureExt};
    use opentelemetry_sdk::metrics::data::MetricData;

    let (telemetry, _provider, _, meters, exporter) = signals();
    work.with_context(Context::new().with_value(telemetry.export.unwrap()))
        .await;
    meters.force_flush().unwrap();

    let reports = exporter.get_finished_metrics().unwrap();
    reports
        .iter()
        .flat_map(|report| report.scope_metrics())
        .flat_map(|scope| scope.metrics())
        .filter_map(|metric| match (metric.name(), metric.data()) {
            (
                "youdo_mail_attempts" | "youdo_mail_results",
                AggregatedMetrics::U64(MetricData::Sum(sum)),
            ) => Some(sum),
            _ => None,
        })
        .flat_map(|sum| sum.data_points())
        .map(|point| {
            let provider = point
                .attributes()
                .find(|attr| attr.key.as_str() == "provider")
                .unwrap()
                .value
                .to_string();
            let category = point
                .attributes()
                .find(|attr| matches!(attr.key.as_str(), "kind" | "outcome"))
                .unwrap()
                .value
                .to_string();
            assert_eq!(point.attributes().count(), 2);
            ((provider, category), point.value())
        })
        .collect()
}

#[tokio::test]
async fn activity_follows_commit() {
    let (telemetry, _provider, exporter, meters, metric_export) = signals();
    let routes = Router::new()
        .route(
            "/api/v2/shares/{share}/commands",
            post(async || {
                local("sync.validate", || action("task_reorder"));
                client("db.commit", async { Ok::<_, ()>(()) })
                    .await
                    .unwrap();
                committed(4);
                StatusCode::OK
            }),
        )
        .route(
            "/api/v2/commands",
            post(async || {
                action("task_reorder");
                replay();
                StatusCode::OK
            }),
        );
    let router = crate::wrap(routes, telemetry);
    for path in ["/api/v2/shares/17/commands", "/api/v2/commands"] {
        router
            .clone()
            .oneshot(request("POST", path, Body::empty()))
            .await
            .unwrap();
    }
    meters.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    assert!(
        spans
            .iter()
            .any(|span| attr(span, "youdo.action") == Some(&Value::from("task_reorder")))
    );
    let reports = metric_export.get_finished_metrics().unwrap();
    for name in [
        "youdo_operations",
        "youdo_mutations_committed",
        "youdo_operation_items",
        "youdo_operation_duration",
        "youdo_operation_phase_duration",
    ] {
        assert!(
            reports
                .iter()
                .flat_map(|r| r.scope_metrics())
                .flat_map(|s| s.metrics())
                .any(|m| m.name() == name),
            "{name}"
        );
    }
}

#[test]
fn deployment_names_are_bounded() {
    assert_eq!(environment(None), "development");
    assert_eq!(environment(Some("arbitrary")), "development");
    assert_eq!(environment(Some("test")), "test");
    assert_eq!(environment(Some("production")), "production");
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn catalog_spans(pool: sqlx::PgPool) {
    const TOKEN: &str = "UVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVFRUVE";
    let actor: i64 = sqlx::query_scalar(
        "INSERT INTO accounts(provider,issuer,subject) VALUES('google','test','canary') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO native_sessions VALUES($1,$2,now()+interval '1 hour')")
        .bind(crate::auth::digest(TOKEN).as_slice())
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE sync_deployment SET mode='rows'")
        .execute(&pool)
        .await
        .unwrap();

    let (telemetry, _provider, exporter, _meters, _) = signals();
    let routes = crate::sync::routes(crate::auth::Auth {
        pool,
        origin: "https://youdo.example".into(),
        base_path: String::new(),
        development_login: false,
        legacy_key: None,
        providers: Arc::default(),
    });
    let app = crate::wrap(routes, telemetry);
    let mut tag = None;
    for status in [StatusCode::OK, StatusCode::NOT_MODIFIED] {
        let mut req = Request::get("/api/v2/shares")
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("x-youdo-account", actor);
        if let Some(previous) = tag {
            req = req.header("if-none-match", previous);
        }
        let response = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        tag = Some(response.headers()["etag"].clone());

        let spans = exporter.get_finished_spans().unwrap();
        let catalog = spans
            .iter()
            .find(|span| span.name == "share.catalog")
            .unwrap();
        let children: Vec<_> = spans
            .iter()
            .filter(|span| span.parent_span_id == catalog.span_context.span_id())
            .map(|span| span.name.as_ref())
            .collect();
        let mut expected = vec![
            "db.acquire",
            "db.begin",
            "db.transaction.isolation",
            "db.transaction.statement_timeout",
            "db.transaction.lock_timeout",
            "db.sync.mode",
            "db.share.catalog",
            "db.commit",
            "share.etag",
        ];
        if status == StatusCode::OK {
            expected.push("share.serialize");
        }
        assert_eq!(children, expected);
        let query = spans.iter().find(|s| s.name == "db.share.catalog").unwrap();
        assert_eq!(attr(query, "youdo.item_count"), Some(&Value::I64(0)));
        assert_eq!(attr(query, "youdo.query_count"), Some(&Value::I64(1)));
        assert!(!format!("{spans:?}").contains(TOKEN));
        exporter.reset();
    }
}

pub(crate) fn trace_app(auth: crate::auth::Auth) -> (Router, impl Fn(&str, &[&str])) {
    let (telemetry, provider, exporter, meters, _) = signals();
    let app = crate::app_router(
        auth,
        ".",
        crate::SiteOptions {
            telemetry,
            ..Default::default()
        },
    );
    let check = move |route: &str, expected: &[&str]| {
        let _providers = (&provider, &meters);
        let spans = exporter.get_finished_spans().unwrap();
        let matched = spans.iter().any(|root| {
            root.name == route
                && attr(root, "youdo.unattributed_ms").is_some()
                && expected.iter().all(|name| {
                    spans.iter().any(|child| {
                        child.span_context.trace_id() == root.span_context.trace_id()
                            && child.name == *name
                    })
                })
        });
        assert!(matched, "missing trace for {route} with {expected:?}");
    };
    (app, check)
}

#[tokio::test]
async fn bulk_counts_queries() {
    use opentelemetry::{Context, trace::FutureExt};
    let (telemetry, _provider, exporter, _meters, _) = signals();
    bulk("sync.persist", 3, async {
        for _ in 0..3 {
            query("db.item.upsert", async { Ok(()) }).await?;
            query("db.order.update", async { Ok(()) }).await?;
        }
        Ok::<_, sqlx::Error>(())
    })
    .with_context(Context::new().with_value(telemetry.export.unwrap()))
    .await
    .unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    assert_eq!(spans.len(), 1);
    assert_eq!(attr(&spans[0], "youdo.item_count"), Some(&Value::I64(3)));
    assert_eq!(attr(&spans[0], "youdo.query_count"), Some(&Value::I64(6)));
    assert_eq!(spans[0].events.len(), 2);
    assert_eq!(spans[0].events[0].name, "db.item.upsert");
}

#[tokio::test]
async fn overlapping_child_times() {
    use opentelemetry::{Context, trace::FutureExt};
    let (telemetry, _provider, exporter, _meters, _) = signals();
    let barrier = Barrier::new(2);
    let child = async || {
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        Ok::<_, ()>(())
    };
    internal("parent", async {
        // Leave a known gap outside two overlapping children.
        tokio::time::sleep(Duration::from_millis(5)).await;
        tokio::try_join!(internal("first", child()), internal("second", child()))
    })
    .with_context(Context::new().with_value(telemetry.export.unwrap()))
    .await
    .unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    let parent = spans.iter().find(|s| s.name == "parent").unwrap();
    let Some(Value::F64(gap)) = attr(parent, "youdo.unattributed_ms") else {
        panic!("missing unattributed time");
    };
    let elapsed = parent
        .end_time
        .duration_since(parent.start_time)
        .unwrap()
        .as_secs_f64()
        * 1000.0;
    assert!(*gap >= 4.0 && elapsed - gap >= 9.0);
}
