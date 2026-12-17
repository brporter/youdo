use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use axum::{
    extract::{MatchedPath, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::Response,
};
use opentelemetry::{
    Context, KeyValue,
    trace::{FutureExt, SpanId, SpanKind, Status, TraceContextExt, TraceId, Tracer},
};
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator};

use super::activity::Activity;
use super::{
    Export, Telemetry,
    body::{self, RequestSize, Size},
};

const OPERATION_HEADER: &str = "x-youdo-operation";
pub(super) const BROWSER_ROUTE: &str = "/api/telemetry/browser";

macro_rules! operations {
    ($($variant:ident => $label:literal),+ $(,)?) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Operation { $($variant),+ }
        impl Operation {
            fn label(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }
    };
}

operations! {
    TaskCreate => "task_create", TaskUpdate => "task_update", TaskRead => "task_read", TaskDelete => "task_delete",
    ListCreate => "list_create", ListUpdate => "list_update", ListRead => "list_read", ListRemove => "list_remove",
    GroupCreate => "group_create", GroupUpdate => "group_update", GroupRead => "group_read", GroupRemove => "group_remove",
    ListShare => "list_share", ShareAccept => "share_accept", ShareRevoke => "share_revoke", ShareCatalog => "share_catalog",
    WorkspaceRead => "workspace_read", WorkspaceWrite => "workspace_write", SharedListRead => "shared_list_read",
    SharedListWrite => "shared_list_write", CommandUnknown => "command_unknown", TaskCompleteRecurring => "task_complete_recurring",
    TaskReopenRecurring => "task_reopen_recurring", TaskMove => "task_move", ListMove => "list_move", GroupMove => "group_move",
    TaskRestore => "task_restore", SnapshotRead => "snapshot_read", ChangesRead => "changes_read", PageRead => "page_read",
    UploadStart => "upload_start", UploadPart => "upload_part", UploadCommit => "upload_commit", SessionRead => "session_read",
    WorkspaceClaim => "workspace_claim", CapabilitiesRead => "capabilities_read", AuthOther => "auth_other", ApiOther => "api_other",
    BatchWrite => "batch_write",
}

fn operation(route: &str, method: &str) -> (Operation, &'static str) {
    use Operation::*;

    let protocol = match route {
        "/api/workspace" | "/api/workspace/claim" => "v1",
        "/api/shares/{id}" if matches!(method, "GET" | "HEAD" | "PUT") => "v1",
        _ if route.starts_with("/api/v2/") => "v2",
        _ => "common",
    };
    let method = if method == "HEAD" { "GET" } else { method };
    let op = match (route, method) {
        ("/api/v2/tasks/{id}" | "/api/v2/shares/{share}/tasks/{id}", "PUT") => TaskCreate,
        ("/api/v2/tasks/{id}" | "/api/v2/shares/{share}/tasks/{id}", "PATCH") => TaskUpdate,
        ("/api/v2/tasks/{id}" | "/api/v2/shares/{share}/tasks/{id}", "GET") => TaskRead,
        ("/api/v2/tasks/{id}" | "/api/v2/shares/{share}/tasks/{id}", "DELETE") => TaskDelete,
        ("/api/v2/lists/{id}", "PUT") => ListCreate,
        ("/api/v2/lists/{id}", "PATCH") => ListUpdate,
        ("/api/v2/lists/{id}", "GET") => ListRead,
        ("/api/v2/groups/{id}", "PUT") => GroupCreate,
        ("/api/v2/groups/{id}", "PATCH") => GroupUpdate,
        ("/api/v2/groups/{id}", "GET") => GroupRead,
        ("/api/shares", "POST") => ListShare,
        ("/api/shares/accept", "POST") => ShareAccept,
        ("/api/shares/{id}", "DELETE") => ShareRevoke,
        ("/api/shares" | "/api/v2/shares", "GET") => ShareCatalog,
        ("/api/workspace", "GET") => WorkspaceRead,
        ("/api/workspace", "PUT") => WorkspaceWrite,
        ("/api/shares/{id}", "GET") => SharedListRead,
        ("/api/shares/{id}", "PUT") => SharedListWrite,
        ("/api/v2/commands" | "/api/v2/shares/{share}/commands", "POST") => CommandUnknown,
        ("/api/v2/snapshot" | "/api/v2/shares/{share}/snapshot", "GET") => SnapshotRead,
        ("/api/v2/changes" | "/api/v2/shares/{share}/changes", "GET") => ChangesRead,
        ("/api/v2/pages/{token}" | "/api/v2/shares/{share}/pages/{token}", "GET") => PageRead,
        ("/api/v2/uploads", "POST") => UploadStart,
        ("/api/v2/uploads/{upload}/parts/{index}", "PUT") => UploadPart,
        ("/api/v2/uploads/{upload}/commit", "POST") => UploadCommit,
        ("/api/session", "GET") => SessionRead,
        ("/api/workspace/claim" | "/api/v2/claim", "POST") => WorkspaceClaim,
        ("/api/v2/capabilities", "GET") => CapabilitiesRead,
        (route, _) if route.starts_with("/auth/") || route.starts_with("/api/v1/") => AuthOther,
        _ => ApiOther,
    };
    (op, protocol)
}

#[derive(Clone)]
struct Slot(Arc<Mutex<(Operation, &'static str)>>);

pub(crate) fn refine_command(op: Operation) {
    if let Some(slot) = Context::current().get::<Slot>() {
        *slot.0.lock().expect("request operation") = (op, "server");
    }
}

pub(crate) fn allow_legacy_hint(req: &Request) {
    let Some(slot) = req.extensions().get::<Slot>() else {
        return;
    };
    let mut operation = slot.0.lock().expect("request operation");
    let legacy = operation.0 == Operation::WorkspaceWrite;
    if !legacy && operation.0 != Operation::SharedListWrite {
        return;
    }
    if let Some(hint) = hint(req.headers(), legacy) {
        *operation = (hint, "client_hint");
    }
}

fn hint(headers: &HeaderMap, workspace: bool) -> Option<Operation> {
    use Operation::*;
    let mut values = headers.get_all(OPERATION_HEADER).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    Some(match value.as_bytes() {
        b"task_create" => TaskCreate,
        b"task_update" => TaskUpdate,
        b"task_delete" => TaskDelete,
        b"batch_write" => BatchWrite,
        b"list_create" if workspace => ListCreate,
        b"list_update" if workspace => ListUpdate,
        b"list_remove" if workspace => ListRemove,
        b"group_create" if workspace => GroupCreate,
        b"group_update" if workspace => GroupUpdate,
        b"group_remove" if workspace => GroupRemove,
        _ => return None,
    })
}

fn normalize_method(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::OPTIONS => "OPTIONS",
        Method::CONNECT => "CONNECT",
        Method::TRACE => "TRACE",
        _ => "_OTHER",
    }
}

fn classify<'a>(route: Option<&'a str>, path: &str) -> (&'static str, &'a str) {
    let route = route.filter(|value| !value.contains("{*"));
    match route {
        Some(route @ BROWSER_ROUTE) => ("telemetry", route),
        Some(route @ ("/ready" | "/health")) => ("system", route),
        Some(route @ ("/" | "/.well-known/apple-app-site-association")) => ("static", route),
        Some(route) if route.starts_with("/api/") || route.starts_with("/auth/") => ("app", route),
        _ if ["/api", "/auth"].iter().any(|prefix| {
            path == *prefix
                || path
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        }) =>
        {
            ("app", "unmatched_api")
        }
        _ => ("other", "unmatched"),
    }
}

#[derive(Clone, Copy)]
struct RequestId(TraceId);

struct InFlight {
    context: Option<Context>,
    traffic: &'static str,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        if let Some(context) = &self.context {
            let export = context.get::<Arc<Export>>().expect("request exporter");
            export
                .metrics
                .cancelled
                .add(1, &[KeyValue::new("traffic", self.traffic)]);
            context
                .span()
                .set_attribute(KeyValue::new("error.type", "cancelled"));
            context.span().end();
        }
    }
}

#[derive(Debug)]
pub(super) struct NonzeroIds;

impl IdGenerator for NonzeroIds {
    fn new_trace_id(&self) -> TraceId {
        let bytes = RandomIdGenerator::default().new_trace_id().to_bytes();
        TraceId::from(u128::from_be_bytes(bytes).max(1))
    }

    fn new_span_id(&self) -> SpanId {
        let bytes = RandomIdGenerator::default().new_span_id().to_bytes();
        SpanId::from(u64::from_be_bytes(bytes).max(1))
    }
}

pub(crate) async fn measure(
    State(telemetry): State<Telemetry>,
    mut req: Request,
    next: Next,
) -> Response {
    let start = Instant::now();

    let (id, mut response) = if let Some(export) = telemetry.export {
        let matched = req.extensions().get::<MatchedPath>().cloned();
        let (traffic, route) =
            classify(matched.as_ref().map(MatchedPath::as_str), req.uri().path());
        let method = normalize_method(req.method());
        let (op, protocol) = operation(route, method);
        let slot = Slot(Arc::new(Mutex::new((op, "server"))));
        let parent = Context::new()
            .with_value(export.clone())
            .with_value(Arc::new(Mutex::new(super::spans::Children::default())))
            .with_value(slot.clone())
            .with_value(Activity::start(op.label()));
        let mut builder = export
            .tracer
            .span_builder(format!("{method} {route}"))
            .with_kind(SpanKind::Server);
        let mut attributes = vec![KeyValue::new("http.request.method", method)];
        if !matches!(route, "unmatched" | "unmatched_api") {
            attributes.push(KeyValue::new("http.route", route.to_owned()));
        }
        builder = builder.with_attributes(attributes);
        let context = parent.with_span(builder.start_with_context(&export.tracer, &parent));
        let id = RequestId(context.span().span_context().trace_id());
        req.extensions_mut().insert(id);
        req.extensions_mut().insert(slot.clone());
        let mut guard = InFlight {
            context: Some(context.clone()),
            traffic,
        };

        let (parts, incoming) = req.into_parts();
        let (req, size) = if traffic == "app" {
            let (incoming, size) = RequestSize::wrap(incoming);
            (Request::from_parts(parts, incoming), Some(size))
        } else {
            (Request::from_parts(parts, incoming), None)
        };
        let response = next.run(req).with_context(context.clone()).await;
        guard.context.take();
        let status = response.status();
        let elapsed = start.elapsed();
        super::spans::attribution(&context, elapsed);
        let ms = elapsed.as_secs_f64();
        let (traffic, route) = if traffic == "other" && status.is_success() {
            ("static", "static_file")
        } else {
            (traffic, route)
        };
        let labels = [
            KeyValue::new("traffic", traffic),
            KeyValue::new("route", route.to_owned()),
        ];
        let request_labels = [
            labels[0].clone(),
            labels[1].clone(),
            KeyValue::new("method", method),
            KeyValue::new("status", status.as_str().to_owned()),
        ];
        export.metrics.requests.add(1, &request_labels);
        export.metrics.duration.record(ms, &labels);
        context
            .get::<Mutex<Activity>>()
            .expect("activity")
            .lock()
            .expect("activity")
            .record(&export.metrics, &context, route, protocol, status, ms);
        context.span().set_attribute(KeyValue::new(
            "http.response.status_code",
            i64::from(status.as_u16()),
        ));
        if status.is_client_error() || status.is_server_error() {
            context
                .span()
                .set_attribute(KeyValue::new("error.type", status.as_str().to_owned()));
        }
        if status.is_server_error() {
            context.span().set_status(Status::error("server_error"));
        }

        let response = if let Some(size) = size {
            let (op, source) = *slot.0.lock().expect("request operation");
            context.span().set_attributes([
                KeyValue::new("youdo.operation", op.label()),
                KeyValue::new("youdo.protocol", protocol),
                KeyValue::new("youdo.operation_source", source),
            ]);
            let result = if status.is_success() {
                "success"
            } else if status.is_client_error() || status.is_server_error() {
                "failed"
            } else {
                "other"
            };
            let sample = Sample {
                export,
                context,
                operation: op.label(),
                protocol,
                result,
            };
            sample.record(Direction::Request, size.get());
            let empty = method == "HEAD"
                || status.is_informational()
                || matches!(
                    status,
                    StatusCode::NO_CONTENT | StatusCode::RESET_CONTENT | StatusCode::NOT_MODIFIED
                );
            let (parts, outgoing) = response.into_parts();
            let outgoing = body::response(outgoing, empty, move |size| {
                sample.record(Direction::Response, size);
                sample.context.span().end();
            });
            Response::from_parts(parts, outgoing)
        } else {
            context.span().end();
            response
        };
        (id, response)
    } else {
        let id = RequestId(NonzeroIds.new_trace_id());
        req.extensions_mut().insert(id);
        (id, next.run(req).await)
    };

    response.headers_mut().insert(
        "x-request-id",
        HeaderValue::from_str(&id.0.to_string()).expect("trace ID"),
    );
    response
}

enum Direction {
    Request,
    Response,
}

struct Sample {
    export: Arc<Export>,
    context: Context,
    operation: &'static str,
    protocol: &'static str,
    result: &'static str,
}

impl Sample {
    fn record(&self, direction: Direction, size: Size) {
        let metrics = &self.export.metrics;
        let (direction, key, source_key, histogram) = match direction {
            Direction::Request => (
                "request",
                "http.request.body.size",
                "youdo.request_size_source",
                &metrics.request_body,
            ),
            Direction::Response => (
                "response",
                "http.response.body.size",
                "youdo.response_size_source",
                &metrics.response_body,
            ),
        };
        let labels = [
            KeyValue::new("operation", self.operation),
            KeyValue::new("protocol", self.protocol),
        ];
        let (bytes, source) = size.values();
        self.context
            .span()
            .set_attribute(KeyValue::new(source_key, source));
        if let Some(bytes) = bytes {
            histogram.record(
                bytes,
                &[
                    labels[0].clone(),
                    labels[1].clone(),
                    KeyValue::new("result", self.result),
                ],
            );
            if let Ok(bytes) = i64::try_from(bytes) {
                self.context.span().set_attribute(KeyValue::new(key, bytes));
            }
        }
        if let Size::Unknown(reason) = size {
            metrics.unmeasured.add(
                1,
                &[
                    labels[0].clone(),
                    labels[1].clone(),
                    KeyValue::new("direction", direction),
                    KeyValue::new("reason", reason),
                ],
            );
        }
    }
}

#[cfg(test)]
mod tests;
