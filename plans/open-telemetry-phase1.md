# OpenTelemetry and the YouDo admin dashboard

## 1. Deliverable and decisions

This is an implementation plan. Work from the current checkout, starting with the behavior at commit `7b43cb9`. Ship one read-only Grafana dashboard at **https://getyoudo.com/admin/telemetry/**. Deploy the entire stack on **shell.betaporter.dev**. Use the existing site sign-in, database and TLS hostname. No additional provider registration, public port, DNS record or independent Grafana password is required.

**Authorization rule:** a valid YouDo browser session for an account explicitly marked `admin = true` in production PostgreSQL is required on every request under the dashboard prefix. Every YouDo admin has read access to all sanitized YouDo telemetry. This includes direct queries of the two data sources. There is no per-account telemetry view. Only operators with deployment access can change provisioning or grant access.

**Frontend RPS is measurable separately.** Count JavaScript fetch attempts where the site starts them. Count server traffic independently at Axum. An offline attempt may only appear on the browser side if the browser later reports it. A native request, a provider callback or a browser navigation can reach Rust without going through JavaScript. Neither series is page views. Show their units and populations in the dashboard. Never subtract the lines and label the difference “lost requests.”

**Operation** in phase 1 means one completed application HTTP attempt. Include reads, polling, writes, retries, replays and rejected requests. One request with ten internal spans is one operation. A multi-part import can produce multiple operations. Label these counts “HTTP operations” and include this definition in panel help. Do not infer successful user edits from a 2xx count.

**Request lookup** uses the server-generated OpenTelemetry trace ID itself as `X-Request-ID`. Use one new trace per incoming request, including retries. Capture all traces while enabled. Include internal timings for authentication, business logic, database and upstream service calls. Native clients get the same header. Native instrumentation, cross-request user journeys, browser session replay, a general log pipeline, and changes to item-sync cutover are outside this phase.

## 2. Deployment topology

~~~text
Browser / iOS
  └─ HTTPS getyoudo.com → existing shared Caddy on web
       ├─ ordinary site, /api/*, /auth/* → youdo:8080 (Axum)
       └─ /admin/telemetry[/...] → youdo-dashboard-gate:8080
              ├─ authorization subrequest → youdo-auth:8081/internal/dashboard-auth
              └─ on allow → grafana:3000 (auth proxy, Viewer)
                              ├─ Prometheus:9090
                              └─ Tempo:3200

JavaScript fetch summaries → POST /api/telemetry/browser → Axum
Axum Rust OTel SDK → OTLP/HTTP → collector:4318
  ├─ cumulative metrics → collector:8889 ← Prometheus scrapes
  └─ spans → OTLP/gRPC → tempo:4317 → local WAL + blocks
~~~

Use a small dedicated Caddy container as the gate. It attaches to the existing external `web` network and a new internal `dashboard` network shared only with Grafana. This keeps the shared proxy configuration small, avoids changing its network membership and isolates the trusted identity header. Grafana also joins internal `queries` with Prometheus and Tempo. The app joins internal `ingest` with Collector. Collector, Prometheus and Tempo join internal `signals` for scrape and export. Use an **additional internal** `authcheck` network only between gate and app, with an unambiguous alias `youdo-auth`. Use that alias for the subrequest above. Assign Collector a fixed ingest address for its OTLP listener. Bind the Collector scrape endpoints to signals and Tempo query and ingestion endpoints to their intended interfaces. Retain the app's existing default/database and web connections. Restrict Grafana's listener to its dashboard interface or enforce the gate source IP with Grafana's auth proxy whitelist. Require the whitelist even if binding a specific address. No other stack receives access to these networks. Never publish observability service ports on the VM. Treat Docker host access as privileged.

Use single-process Tempo with local disk, one Prometheus and one Collector Contrib. No Kubernetes, hosted account, Grafana Cloud, extra application database or privileged Docker socket. The design assumes one YouDo replica, as deployed. Before scaling, preserve distinct producer identities through the metrics exporter and aggregate rates across instances. Never merge independent cumulative counters into the same series. Read the durable signup total from one exporter only.

### Implementation files

| Location | Work |
| --- | --- |
| `backend/Cargo.toml`, lockfile | Add compatible stable Rust OpenTelemetry API, SDK and OTLP crates with metrics, trace and HTTP protobuf features. Use the SDK's batch exporter and periodic metric reader. Add only needed Tower panic handling features. |
| `backend/src/telemetry.rs`, `telemetry/{http,metrics,spans,browser}.rs` and adjacent tests | Initialization, shutdown, request classification, context, instruments, validation and browser ingestion. Adjust module split to repository conventions. |
| `backend/src/main.rs`, `auth.rs`, `auth/native.rs`, `oidc.rs`, `sharing.rs`, `sharing/mail.rs`, `sync/*` | Wire the outer layer, authorization, signup accounting and fixed-name child spans at actual operation boundaries. |
| `backend/migrations/0008_admin_telemetry.sql` | Additive migration. Verify the next migration number before creating it. Never edit an applied migration. |
| `src/telemetry.js`, `main.jsx`, `panels.jsx`, `sharing.jsx`, `sync.js`, `sync/protocol.js` | Fetch helper, report batching, support ID and admin link. Use existing `appPath`. |
| `deploy/vm/telemetry/` | Gate Caddyfile, Collector, Prometheus, Tempo, Grafana provisioning files and dashboard JSON. |
| `deploy/vm/{docker-compose.yml,.env.example,Caddyfile,README.md}`, `TESTING.md` | Service definitions, safe defaults, operator and local runbooks. Add a private, disposable Compose smoke-test stack and a script under `scripts/`. |
| `tests/`, `tests/ui/`, `backend/tests/server.rs`, `.github/workflows/deploy.yml` | Regression, process and full-stack tests. Validate configuration before publishing. |

Read `AGENTS.md` first. Keep new helpers private by default. Put the gate handler in the existing auth module so it can reuse private session logic. Add focused child test modules. Follow existing coverage gates. Do not expose private members for testing.

## 3. Correlation and request lifecycle

Implement this before connecting a storage backend. The header must work in unit tests, local development, production, telemetry-disabled mode and during an exporter outage.

1. Introduce an application-owned telemetry handle. Safe default is disabled export, with valid local request IDs. Initialize the exporting handle once per serving process after parsing CLI mode. Keep the `sync` CLI independent. Retain providers until Axum graceful shutdown completes. Avoid installing global providers repeatedly in tests. Inject a local in-memory sink or SDK test exporter. Choose versions using a locked build on the project's Rust toolchain. Check the declared 1.94 minimum and CI 1.99.1. Verify actual enabled crate features with `cargo tree -e features`.
2. Move the final middleware wrapping to **after all routes are registered**. In the current code `main` adds Apple association after `app_router` applies `response_headers`. Bring the optional route into the same builder before final layering. All test routers must use that builder. Preserve header policy, body limits, retry headers, state, sync metrics and fallback services. Order from outside inward: request ID and measurement → existing response security headers → panic-to-generic-500 service → router handlers and extraction. Test actual nesting with an intentional test panic. Keep panic and error text out of telemetry.
3. At entry capture a monotonic start time and the normalized matched route/method. Start a SERVER span with an explicit empty parent. Ignore inbound `X-Request-ID`, `traceparent`, `tracestate` and `baggage` from the public network. This avoids collisions and sampling decisions made by callers. Generate a nonzero 128-bit ID using the SDK ID generator. With export enabled use the root span's actual trace ID. With export off use the same generator independently. Format as exactly 32 lowercase hex characters, including leading zeros. Never use a mutation ID, JWT, user ID or page token.
4. Put a typed request ID in Axum extensions and run the request future under the root OpenTelemetry context. With the direct API, build spans using explicit parents, derive a context with the child span, and poll futures using OpenTelemetry's future context adapter. Never hold an attach/enter guard across an await. Test two overlapping requests with different parents. Propagate context deliberately to spawned work only when awaited as part of the request. Maintenance tasks get independent roots. Never send public request context to an identity or mail provider.
5. After the inner response is built, set the final status attribute, record the counter and latency histogram once, finish the span (defer for unknown-length response bodies as described in section 4) and **replace** any response `X-Request-ID` with the root trace ID. Compute durations to response headers, including authorization and handler work. Label this “server time to headers.” Streaming the response body and network delivery are excluded. Distinguish cancellation before headers with a drop guard and a separate cancellation counter, without inventing a response status. No response can carry an ID after a disconnected client, TLS failure or proxy rejection before Axum. Document this boundary.
6. Include 2xx, redirects, OPTIONS, HEAD, unauthenticated responses, malformed inputs, payload limits, 404/405, 409/412, 429, 500/503, static files, health endpoints, native and Apple association. Preserve IDs through Caddy. Same-origin JavaScript reads `response.headers.get('X-Request-ID')` directly. No CORS change. Each leg of a redirect is a separate request. Keep idempotent receipt bodies intact and attach a fresh header after replay.
7. Attach a validated ID to existing user-visible server error detail in the browser, including legacy sync, v2 and sharing. Provide selectable “Request ID” text and a copy action in expanded error details. Show the ID from the failing response, never a process-global last ID. Clear on resolution or account change. Network failures have no response ID. Keep IDs out of task records, workspace exports, IndexedDB mutation payloads and metric labels. Support can also read the header in the Network tab.

### Span vocabulary and attribution

Use the HTTP semantic conventions for server spans. Span name is normalized method plus route template, such as `PATCH /api/v2/tasks/{id}`. Use `http.request.method`, `http.route` when matched, `http.response.status_code`, and a bounded `error.type` for errors. Leave ordinary server 4xx status unset, mark 5xx or unexpected service failures Error. The failed-operation KPI explicitly includes 4xx. Omit raw URL attributes as a privacy decision. Resource attributes are `service.name=youdo-api`, `service.version=<git sha>`, `deployment.environment.name=production|test|development`. Pass the revision to the Docker build from GitHub Actions, set it in the final stage and verify it against the OCI revision label. Use `unknown` for local builds.

Instrument existing operations in place. Do not add queries to create spans. Use a helper taking a fixed name, kind and future/closure. Record safe outcomes before returning the original result. Errors crossing layers must retain current HTTP mappings.

| Parent path | Child spans in execution order |
| --- | --- |
| Session and protected routes | `auth.session` or `auth.native`, `db.session.lookup`, `auth.account_check`, `auth.origin` where applicable |
| Browser and native sign-in | `oidc.callback`, `oidc.exchange`, `oidc.verify`, `account.ensure`, `session.create` or `native.handoff`, `db.commit` |
| v1 workspace read/save and claim | `workspace.read` / `workspace.save` / `workspace.claim`, `db.begin`, `db.workspace.lock`, `workspace.validate`, `workspace.persist` or `sync.assemble` / `sync.replace`, `db.commit` as executed |
| Sharing | `share.catalog`, `share.invite`, `share.accept`, `share.revoke`, `share.read`, `share.save`, nested `mail.send` only for an actual send |
| v2 read | `sync.pull`, `sync.resolve`, `sync.read_rows`, `sync.serialize_page`, `sync.stage_page` only where called |
| v2 write | `sync.write` in `WriteRequest::run`, `db.begin`, `sync.resolve`, `db.receipt_lock`, `db.receipt_lookup`, `sync.apply`, `db.receipt_insert`, `db.commit`. Early replay ends after lookup. |
| Uploads and commands | `upload.start`, `upload.part`, `upload.commit`, `sync.command`, `sync.validate`, `sync.persist` using the applicable branch |

Use CLIENT for database and external calls, INTERNAL for local phases. A measured lock query includes driver/round-trip time. If `pool.begin()` combines acquisition and BEGIN, label the combined time. Only report pool wait separately when measuring `pool.acquire()` directly. Group bulk loops into one span with a bounded count. Never emit one span per task. Use safe enum outcomes (`created`, `replayed`, `conflict`, `denied`, `timeout`, `error`). Trace the backend's actual identity-provider work without tracing the user's time on the provider page. Add fixtures for success, rollback, replay and denied access.

## 4. Metrics contract

Start with cumulative monotonic counters and explicit-boundary histograms. Use custom stable instrument names below without the Prometheus `_total` suffix. Use unit `s` on durations. Configure the Collector Prometheus exporter for underscore translation with unit and counter suffixes. Assert these **final scraped names** in CI. A unit or suffix mismatch breaks dashboards silently. Keep app labels explicit, disable blanket resource-label conversion, and do not depend on arbitrary SDK target labels.

| Scraped series | Labels | Definition |
| --- | --- | --- |
| `youdo_http_requests_total` | `traffic,route,method,status` | One completed Axum response. Status is the exact three-digit code. |
| `youdo_http_duration_seconds_bucket`, `_sum`, `_count` | `traffic,route` plus histogram `le` | Time to headers in seconds. |
| `youdo_http_cancelled_total` | `traffic` | Dropped request future before headers. |
| `youdo_browser_attempts_total` | `operation` | JavaScript attempts reported by the site, including retries. |
| `youdo_browser_results_total` | `operation,outcome` | Settled attempts, grouped by result. |
| `youdo_browser_batches_total` | `result` | Accepted, invalid, throttled or disabled reports as observed by Rust. |
| `youdo_account_signups_total` | none | Observable counter backed by the committed signup total below. |
| `youdo_phase_duration_seconds_bucket`, `_sum`, `_count` | `phase` | Timings of a short fixed subset: db.begin, db.workspace.lock, db.receipt_lock, db.commit, mail.send, oidc.exchange, sync.apply. |
| `youdo_signup_refresh_seconds` | none | Unix timestamp of the last successful signup total read. |
| `youdo_telemetry_heartbeat_seconds` | none | Unix timestamp gauge observed each SDK collection. Used to detect stale exported data even if the scrape endpoint still responds. |

Use seconds boundaries `0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10, 30` and +Inf. Avoid method and status labels on histograms. Enforce finite dimensions in code before recording. Cap SDK cardinality and check the actual series count under load.

- `traffic=app` for matched application API/auth routes and unknown requests under those prefixes. Use `system` for health/readiness, `static` for site files and association, `telemetry` for browser reports and internal auth checks, `other` for remaining fallbacks. Classify special paths first. Unknown API routes use one literal `unmatched_api`. Never record arbitrary paths, filenames or catch-all captures. Normalize unknown verbs to `_OTHER`. Use standard method names for GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS, CONNECT and TRACE.
- Count all completed responses in the base counter. Dashboard defaults to application traffic, with an explicit separate all-traffic chart. Include 4xx and 5xx in failures. Show conflicts and unauthenticated attempts separately so polling and expired sessions can be distinguished from server failures. Redirects count by actual HTTP status. A provider callback redirecting to a failure page is not a new signup.
- Prometheus `rate` and `increase` require multiple samples and extrapolate to range boundaries. Use rate before sum, even with one replica. Mark range totals “estimated from counters.” A first event on a newly created series can be missed. Initialize the signup counter from durable state, seed known low-cardinality series with zero and use a baseline scrape before controlled tests. Avoid preallocating every possible label combination. Show a gap for absent telemetry and distinguish it from a measured zero. Do not use these numbers for billing.

### Request and response body sizes by operation

Answer three questions independently. How many bytes does a typical create, update or invitation transfer? What is the 95th percentile body size? Which operations account for the most total bytes? Measure at Rust for both browser and native traffic. One body sample belongs to one HTTP attempt in each direction. Retries and receipt replays consume bytes again. A PATCH acknowledgement and its subsequent changes GET are distinct operations. Avoid attributing the entire catch-up read to the previous write.

**Boundary.** Measure HTTP body bytes as delivered to or produced by Axum. Exclude request line, URL, headers, cookies, chunk framing, TLS, TCP and retransmission. Count UTF-8 octets and binary payloads, regardless of character count. Count compressed bytes only when the representation at this boundary is compressed. Caddy may transform the representation. Label panels “Application body bytes” and explain that wire usage may differ. Measure only application traffic. No additional browser byte reports. Preserve the browser RPS contract in section 5.

#### Operation classification

Implement a closed Rust enum in `telemetry/http.rs` with stable snake_case labels. Classify from normalized method and MatchedPath before dispatch. Share the classifier with trace enrichment. Do not guess from status or IDs. Record the intended operation even when it fails. Set `protocol` to `v1` for legacy workspace and shared snapshots, `v2` for item routes, and `common` for sign-in, sharing management and other common endpoints. Use one series per valid combination. A scoped v2 task uses the same operation as a personal task.

| Template and method | Operation |
| --- | --- |
| PUT, PATCH, GET, DELETE on `/api/v2/tasks/{id}` and `/api/v2/shares/{share}/tasks/{id}` | `task_create`, `task_update`, `task_read`, `task_delete` respectively. Ordinary completion by PATCH counts as update. |
| PUT, PATCH, GET on v2 lists or groups | `list_create`, `list_update`, `list_read` or equivalent `group_*` constants |
| POST `/api/shares`, POST `/api/shares/accept`, DELETE `/api/shares/{id}` | `list_share` (send invitation), `share_accept`, `share_revoke` |
| GET `/api/shares` or `/api/v2/shares` | `share_catalog` |
| GET/PUT `/api/workspace` or `/api/shares/{id}` | `workspace_read` / `workspace_write` or `shared_list_read` / `shared_list_write`. Refine eligible writes as described below. |
| POST personal or shared v2 commands | `task_complete_recurring`, `task_reopen_recurring`, `task_move`, `list_move`, `group_move`, `list_remove`, `group_remove`, `task_restore` from the parsed Command and MoveBefore kind. Fall back to `command_unknown` if unavailable. |
| GET personal or shared v2 snapshot, changes, pages | `snapshot_read`, `changes_read`, `page_read` |
| POST uploads, PUT parts, POST commit | `upload_start`, `upload_part`, `upload_commit`. Count the real part body once. Ignore sizes declared inside manifests. |
| Other application routes | Explicit `session_read`, `workspace_claim`, `capabilities_read`, `auth_other` or `api_other` fallback. No raw strings from callers. |

For commands put a request-local operation slot in extensions. Pass it to the command path and refine it immediately after existing deserialization in `sync/write.rs`, before receipt lookup. Read the slot when finalizing the measurement. No second JSON parse or body copy. Keep the fallback for requests rejected before parsing.

**Document mode matters now.** Production initially sends whole workspaces or shared lists for edits. The HTTP method alone cannot distinguish creating and editing a task. Add a best-effort browser hint only on these two legacy PUT routes while reporting is enabled:

1. In `src/sync.js` compare `remote.workspace` with the actual outgoing `merged` value. In `SharedTasks.write` in `src/sharing.jsx` compare `snapshot.tasks` with the outgoing tasks. Reuse existing merge comparisons where possible. Use IDs for identity and existing equality helpers for value changes. Count insertions, removals and changed records across all collections, stopping after two. Preserve relative order of common IDs when deciding a single edit. Do not serialize a second workspace. Benchmark this classification with the 10,000-task fixture.
2. For one unambiguous change send `X-YouDo-Operation` with one of `task_create`, `task_update`, `task_delete`, `list_create`, `list_update`, `list_remove`, `group_create`, `group_update`, `group_remove`. For multiple changes use `batch_write`. For reorders, no difference, missing baseline or classification failure omit the hint. Never fail a save for telemetry. Keep request bodies, preconditions and idempotency inputs identical.
3. Rust accepts one exact allowlisted value only on an authenticated legacy PUT. Shared-list PUT allows task operations and batch only. Ignore duplicates, malformed values, unknown values and hints on other routes. Keep a request-local marker set only after successful authorization. Use the route fallback for missing hints, old clients, native legacy clients and early rejections. Never trust hints for authorization or business logic. Mark the source `client_hint` versus `server` on the trace. Explain in Grafana that v1 edit labels are client estimates, including the cost of the **entire** snapshot. A batch gets one sample, never split or repeated per record. Compare v1 and v2 separately.

#### Counting and trace lifecycle

1. Add the following application histograms. Use OTel instrument names `youdo_http_request_body` and `youdo_http_response_body`, unit `By`, with labels `operation,protocol,result`. Map final HTTP status to `success` for 2xx, `failed` for 4xx/5xx, `other` otherwise. Assert Prometheus names `youdo_http_request_body_bytes` and `youdo_http_response_body_bytes` with suffixes `_bucket`, `_sum`, `_count`. Configure explicit byte boundaries 0, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288, 1048576, 2097152, 4194304, 8388608, 16777216 and +Inf. Keep status, method, IDs and exact sizes off these labels.
2. At entry use an exact HTTP body size hint when available, including zero. Otherwise wrap the incoming body with a transparent `http_body::Body` adapter. Count each data frame's remaining bytes with a checked u64 sum, pass frames, trailers, errors, size_hint, is_end_stream and backpressure through unchanged. Promote the existing test-only `http-body` dependency to runtime if required. Use request-local state. Never drain an unread upload, buffer a body, trust a user-defined size header, or modify extraction limits. An exact size hint is an estimate of the full body even for an early rejection. Prefer observed bytes for fully consumed requests. If incomplete without an exact hint, omit the sample.
3. At response headers record the status, RPS and latency as in section 3. Use zero for HEAD, 1xx, 204, 205 and 304 responses regardless of representation headers. For other responses use an exact outgoing body hint when available. For unknown-length responses wrap the outgoing body and count frames until normal end. Finish that root span at stream end or drop, preserving the separate time-to-headers measurement. On error or early drop mark the transfer incomplete and omit incomplete bytes from the histogram. Finalize exactly once even when the final data frame indicates end without another poll. Never extend the lifetime of a database transaction to collect sizes.
4. Record each known direction independently after resolving the operation and response status. Use `youdo_http_body_unmeasured_total{operation,protocol,direction,reason}` for missing values with direction `request|response` and reason `unread|error|cancelled|overflow`. Before headers cancellation follows section 3 and contributes no completed operation. An unknown size is different from an empty body. Include `youdo.operation`, `youdo.protocol`, `youdo.operation_source`, numeric `http.request.body.size`, `http.response.body.size` when known and per-direction `youdo.request_size_source` / `youdo.response_size_source` (`observed|exact_hint|empty|unknown`) on the request span. Never record contents. Count a known planned response size once even if delivery later fails. Document that these estimates cannot confirm receipt by a client.
5. Use the histogram sums for total bytes. Avoid a redundant byte counter. For individual requests show the numeric attributes in panel 21. Include series count, histogram overhead and peak memory in the VM soak test.

### Signups that survive concurrency, failures and deletion

Current `Auth::ensure_account` upserts on `(provider, issuer, subject)` and returns an ID for both new and returning users. Both browser session creation and native handoff call it. Counting successful logins, session exchanges or upsert results would overcount.

1. Create `telemetry_signup_total(singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton), total bigint NOT NULL CHECK (total >= 0))`, seed one row at zero. Phase 1 counts new accounts since migration. Existing accounts have no reliable creation timestamp. Do not backfill a fabricated history.
2. In the migration define a small PostgreSQL AFTER INSERT FOR EACH ROW trigger on `accounts`, restricted to `NEW.provider IN ('apple','microsoft','google')`. Increment the singleton in the same transaction. No calls to the network. The existing ON CONFLICT UPDATE path never fires an INSERT trigger for a returning identity. A rollback undoes the increment. A native account counts at committed handoff even if the app never redeems its code. Deletion preserves the anonymous total. A later recreation counts as new. Exclude development identities. Test actual SQLx transactions and concurrent upserts.
3. Read the singleton asynchronously at startup and every 15 seconds with a short timeout. Cache a valid value for a synchronous observable monotonic counter. Skip reporting while unknown or stale after 60 seconds. Never run SQL in a metric callback, synthesize zero on a timeout or fail serving because the reader failed. Expose a last-success timestamp for the signup collector. Stop the reader on shutdown. Show age and suppress stale signup panels.
4. The aggregate is exact at the last successful database read. Windowed changes are estimates. If exact calendar-boundary reporting is later required, introduce a separate time-bucketed aggregate with an explicit retention policy.

## 5. Browser measurement

Use a small first-party fetch helper and a same-origin aggregate endpoint. Rust turns the aggregates into OTel counters. This avoids a public OTLP endpoint, a client-side credential, cross-origin permissions, and browser instrumentation of identity redirects. The browser remains an untrusted reporter.

### Client contract

- Export `siteFetch(operation, input, init)` from `src/telemetry.js`. Pass the original URL and options through untouched. Preserve aborts, body bytes, redirects, credentials, cache, keepalive, Response identity and thrown errors. Do not replace global fetch, clone response bodies, add automatic retries or instrument the reporter. Resolve fetch dynamically so Vitest stubs work. Keep measurement failures isolated from site calls.
- Increment the attempt counter synchronously before calling fetch. Increment one outcome on settlement, including synchronous throws. Count HTTP 4xx and 5xx from response status even though fetch resolves. Use the initiating signal and error name to separate intentional aborts, timeout and network errors. The helper ends when response headers arrive. Attempt and result can fall in different batches.
- Use a fixed operation enum selected at the call site. Never derive labels from arbitrary user paths. Include `session`, `logout` in main, `claim` in panels, `workspace_read` and `workspace_write` in sync.js, `shares` and `share_catalog` in sharing.jsx, and `sync_read`, `sync_write`, `sync_upload` in sync/protocol.js. Classify uploads first, then GET versus writes. All seven current fetch expressions must be covered. Audit new call sites with `rg 'fetch\(' src`.
- Only include same-origin main-site application calls. Exclude reports, assets, navigations, links, forms, OAuth redirects, browser preflight, third-party traffic, native clients and Grafana refreshes. Exclude automatic browser retries invisible to JavaScript. Count each retry explicitly started by the application. No user, device, tab or session identifiers.
- Add `browserTelemetry` to `/api/session` controlled by `YOUDO_BROWSER_TELEMETRY=1`. Buffer the first session attempt in memory pending a decision. Start reporting only on explicit true. Drop buffered values on false, missing flag or unavailable initial session. Never persist the flag or reports in offline account storage. Never delay sign-in or sync to send measurements. Enable only in the actual product UI. Follow existing site privacy choices and document the measurement in the operator and user-facing privacy information.
- Bound memory with one fixed operation × outcome matrix per tab. Flush nonempty deltas every 15 seconds with small jitter, on reaching 100 increments and on visibility becoming hidden. Use an atomic swap before send, one in-flight report, and a single final keepalive attempt on pagehide if needed. Guard against double-send on hidden then pagehide. Use raw fetch with `method: 'POST'`, `credentials: 'omit'`, `redirect: 'error'`, JSON, keepalive for final flush and a short timeout. Never requeue an ambiguously delivered batch. If definitely offline, hold unsent counters for up to 60 seconds with a fixed cap, then drop. Clean up listeners and timers on teardown. Empty buffers generate zero traffic.
- These are **reported attempts per second at receipt time**, smoothed across a rate window. Explain batching lag, delayed offline counts, content blockers, disabled reporting, closed tabs and missing reports. Reports are spoofable. No use in billing, access control, or abuse enforcement.

### Endpoint contract

Add `POST /api/telemetry/browser` to the public app router. Existing Vite proxy and Caddy handle this prefix. Native auth middleware is inappropriate for guest telemetry. Verify exact configured Origin using the existing helper, require JSON, reject a present cross-site Fetch Metadata value, require no credential, ignore cookies and reject Authorization. No permissive CORS. No account lookup or workspace side effects.

~~~json
{
  "version": 1,
  "rows": [
    {"operation":"workspace_read","outcome":"started","count":4},
    {"operation":"workspace_read","outcome":"ok","count":3},
    {"operation":"workspace_read","outcome":"network","count":1}
  ]
}
~~~

Accept only the ten operations above and outcomes `started|ok|redirect|client_error|server_error|network|timeout|aborted|other`. Map 2xx to ok, 3xx to redirect when visible, 4xx/5xx to the named classes, other responses to other. Reject extra fields, duplicate object keys, repeated operation/outcome pairs, non-integer counts, zero, negatives and unsupported versions. Use typed serde structs, enums and checked sums. Maximum 8 KiB body, 90 rows, 1–1,000 per row and 2,000 increments per batch. Bound the client accordingly. Validate the entire payload before applying any increments. Never accept a metric name, timestamp, trace ID or arbitrary attributes from the body.

Use a global token bucket in the app before parsing (initial 20 reports/s, burst 40, tune from measured concurrency). No unbounded per-IP maps. Return 204 for accepted reports, 400 malformed, 403 origin, 413 size, 415 media, 429 with Retry-After for throttle, 404 when disabled. Return the correlation header in all cases. Report the batch result separately. An accepted report updates the browser series and one telemetry-class HTTP response. It contributes zero app operations and cannot trigger another client report. An idle dashboard must generate zero browser measurements.

## 6. Identity, role management and admin gate

### Account changes

1. In migration 0008 add `ALTER TABLE accounts ADD COLUMN admin boolean NOT NULL DEFAULT false;`. All existing and new accounts start unprivileged. No first-user promotion, email/domain heuristic, shared admin token or provider claim mapping. The field is local to the account ID. Login upserts must preserve the field. Deletion and recreation require a fresh grant.
2. Extend the browser session response with a top-level boolean `admin` and `dashboardEnabled` flag. Never take either from a client. Keep `account.id` string serialization and the native DTO intact. Resolve the flag from the current session and database. Return false when anonymous. For development identities apply only the explicit local exception in section 8.1. Keep the flag out of offline session persistence. Add “Telemetry” to the signed-in Data settings actions only for a live admin with the dashboard enabled. Navigate via `appPath('/admin/telemetry/')`. Do not render an iframe or rely on hiding a link.
3. Reuse the site's configured provider links and current `/auth/{provider}/start` and callback handlers, including their state, nonce, PKCE where applicable and cookie checks. An admin signs in on the main site like any other user. No new OAuth client, return URL input or second Grafana login. Anonymous dashboard navigation goes to a fixed same-origin sign-in landing page on YouDo. Provide an explicit Sign In button there even for browsers with a remembered guest choice. Use the existing sign-in dialog and provider list. After sign-in use the Telemetry link. A signed-in non-admin gets 403. No redirect loop. Preserve normal sign-in, invitations, deletion and native callbacks.
4. Prefer a fixed landing link `/?adminSignIn=1` (prepend the configured base path where supported). Consume the flag once, request the existing sign-in dialog after session initialization and remove that flag with history.replaceState. A signed-in user sees the normal workspace and relevant Data settings link. Never let this flag grant a role or select a redirect destination. A bare 401 JSON error remains appropriate for Grafana API and asset requests.

### Operator grants

Implement a small operator-only runbook in `deploy/vm/README.md`. Use the intended user's verified numeric account ID from their signed-in session, verified through a trusted channel and checked against the intended provider. Never select by display name or automatically promote the operator. Record approver, operator, time, environment, account ID and grant/revoke action in the restricted operations record, outside telemetry. No HTTP role-edit endpoint.

From `/opt/youdo` open an interactive database session with `sudo docker compose exec db psql -X -v ON_ERROR_STOP=1 -U youdo -d youdo`. Use the following template. An operator must supply the actual account ID. Check exactly one expected record before committing. Run ROLLBACK if anything differs.

~~~sql
\prompt 'Verified account ID: ' account_id
BEGIN;
SELECT id, provider, admin FROM accounts
  WHERE id = :'account_id'::bigint FOR UPDATE;
UPDATE accounts SET admin = true
  WHERE id = :'account_id'::bigint
    AND provider IN ('apple','google','microsoft')
  RETURNING id, provider, admin;
-- Review the result before running COMMIT.
~~~

For revocation use `SET admin = false` for that ID, regardless of provider. Commit and repeat a previously authorized dashboard API read with the same cookie. It must be refused immediately. Already delivered data cannot be recalled. Requests in flight may complete. Keep auto-refresh short, prohibit long-lived streams and disable browser/proxy caching. A user can reload the site to refresh link visibility.

### Authorization subrequest

Implement a separate small Axum listener on port 8081 for the gate. Bind **only** to the app's fixed address on `authcheck`. Configure via `YOUDO_DASHBOARD_AUTH_BIND` and require a private address. Only start this listener when `YOUDO_DASHBOARD_ENABLED=1`. Keep the public `app_router` free of this route. Use `http://youdo-auth:8081/internal/dashboard-auth` as the sole actual authorization upstream. Implement graceful shutdown for both listeners. A failed gate or auth service must never forward an unverified request.

- Expose only GET `/internal/dashboard-auth`. Count it as telemetry, return a fresh request ID, use no-store, and avoid echoing identity except the trusted success header. Reject arbitrary Authorization including native bearer, mixed credentials and ambiguous duplicate session cookies. Parse the same `__Host-youdo-session` cookie using the same token length, digest, expiry and account checks as `Auth::account`. Prefer a shared private session lookup returning the browser account and role together. Use the live database every time. Require membership in the configured provider set. Reject development accounts outside the isolated debug configuration in section 8.1. Anonymous/expired/deleted → 401, authenticated non-admin or disallowed identity → 403, database error/timeout → 503. Do not cache or retry a failed check as success.
- For the original method and purpose, trust only values overwritten by the dedicated gate on this private network. For Grafana query POSTs require exact Origin = `YOUDO_BASE_URL`, JSON content type and the permitted query path. Reject cross-site requests. GET/HEAD must be safe. Top-level anonymous HTML navigation may receive a fixed 303 to the sign-in landing page. Use an explicit gate-set flag for navigation based on method, Accept, Sec-Fetch-Mode and dashboard path. Never redirect API calls to an HTML login page.
- For a valid admin return 204 with `X-YouDo-Grafana-User: yd-<decimal account id>`. Keep it out of spans, metrics, logs and the public response. The main API's `X-YouDo-Account` guard protects workspace operations. Grafana asset/navigation requests cannot supply that header. Bind the gate to the verified browser cookie and current account instead. Never weaken the existing workspace guards.
- Use a short authorization timeout and bounded concurrency. Release the database connection before proxying the original request. The app pool currently has five connections. Load-test dashboard asset bursts while a user syncs. Limit gate pressure with a semaphore or a separate pool capped at two connections including a short acquire timeout. Recheck the role for static files as well as data.

### Caddy and Grafana configuration

Deploy these rules in order. Test the generated handler order using `caddy adapt` on the pinned image. Use `route` where order matters.

1. In the **shared** getyoudo.com site block add one mutually exclusive handle for `/admin/telemetry` and `/admin/telemetry/*` proxying to `youdo-dashboard-gate:8080`. Preserve the full path. All other traffic stays on `youdo:8080`. Preserve www redirect, other domains and developer tunnels. Never add a public fallback to Grafana. Reserve the prefix on the app itself with a closed fallback so an accidental alternate routing cannot serve a public dashboard.
2. In the dedicated gate accept only the expected Host and path prefix. Listen on plain internal HTTP with automatic HTTPS and Caddy admin API disabled. Reject malformed, ambiguous or encoded path separators, dot segments, backslashes, prefix lookalikes and upgrade requests. Apply a small query-body cap (start at 256 KiB). Drop client-supplied identity, forwarded-user, proxy override, original-method, organization and role headers **before** authorization. Pass the real cookie and original Authorization to the auth check so mixed credentials can be rejected. Forward original Origin, method and navigation intent explicitly. Do not log cookies, query strings or subrequest URIs.
3. Run Caddy `forward_auth youdo-auth:8081` with fixed `uri /internal/dashboard-auth` and `copy_headers X-YouDo-Grafana-User`. Ensure the check uses GET with no request body. Caddy should pass through every non-2xx auth response and fail closed on network errors. Require a nonempty `yd-[1-9][0-9]*` header **after** the check. Use a request matcher and fail closed if missing. For the two prefix roots redirect authenticated requests to `/admin/telemetry/d/youdo-phase1/youdo-operations`.
4. Only after authorization, proxy to fixed `grafana:3000`. Preserve the subpath, force external Host and X-Forwarded-Proto=https. Strip Cookie, Authorization, proxy authorization, browser-supplied identity variants, organization and privilege headers. Send one verified identity header. Prefer an upstream header allowlist. Remove Set-Cookie and internal identity headers from responses. Set no-store, frame denial, nosniff and no-referrer on all dashboard responses. Keep Grafana's own compatible CSP. Preserve the product's existing restrictive CSP on application routes.
5. Allow GET/HEAD for the provisioned dashboard, its required Grafana static assets and read APIs, plus POST only for the pinned build's data-source query API (`/api/ds/query` relative to the prefix). Capture the actual required route list in a clean browser smoke test and check it in. Include UID-bound Tempo read routes only if the provisioned panel needs them. Deny mutation endpoints, login, sign-up, admin, public dashboards, snapshots, sharing, generic proxy destinations, arbitrary plugin routes and Live/WebSocket endpoints. Default deny unused routes and methods. If a Grafana version issues optional analytics POSTs, disable them or reject them. Never allow all POSTs to make the UI work.
6. Set Grafana `root_url=https://getyoudo.com/admin/telemetry/`, `serve_from_sub_path=true`, `auth.proxy.enabled=true`, `header_name=X-YouDo-Grafana-User`, `header_property=username`, `auto_sign_up=true`, `enable_login_token=false`, `whitelist=<gate dashboard IPv4>/32`. Choose unused private subnets after inspecting actual Docker and host routes. Set fixed gate and auth-listener addresses with Compose IPAM, no guessing. Ensure Grafana sees the gate as its immediate peer. Disable anonymous auth, basic auth, login form, user signup, external sharing, reports, analytics and plugin installation. Set default org role Viewer, viewer editing off and Live connections off. Disable initial Grafana admin creation on an empty volume. Verify the first auto-provisioned proxy user is **Viewer**, never server admin. No standard admin password on disk. Persist a random Grafana secret key via a root-managed secret file.
7. Treat Grafana as trusted same-origin code. Pin its image, use built-in panels and data sources, prevent user-supplied plugins and arbitrary HTML, and keep the installation dedicated to YouDo. Viewer permissions can allow arbitrary read queries against provisioned sources. Those sources must contain only sanitized YouDo data. Block public data-source access at the network boundary. Restrict query cost and time ranges in the backends. Test crafted data-source requests. Rate limits and query limits complement authorization.

## 7. Provision the dashboard as code

Create `deploy/vm/telemetry/grafana/provisioning/datasources/youdo.yaml` with two non-editable, server-proxied data sources. Set Prometheus UID `youdo-prom`, URL `http://prometheus:9090`, scrape interval 15s, default true. Set Tempo UID `youdo-tempo`, URL `http://tempo:3200`. Use Docker DNS within the private stack. Use the server-side datasource URL even when testing locally.

Create a file provider in `provisioning/dashboards/youdo.yaml` for folder YouDo, path `/var/lib/grafana/dashboards`, UI updates disabled, provisioned files read-only. Put `youdo-operations.json` there via a bind mount. Store the JSON in Git. Pin the dashboard schema and provider format supported by the tested Grafana version. Use stable numeric panel IDs below, dashboard UID `youdo-phase1`, title **YouDo operations**, editable false, browser timezone, last hour, refresh 30s, minimum 15s, presets 15m/1h/6h/24h/7d. Set `$__rate_interval` through the Prometheus data source. For browser rates use a minimum two-minute window to absorb batch jitter. Label units and legend entries in plain language. Every panel needs a description, source, population, time basis and empty-state meaning.

### Layout and query contract

Use Grafana's 24-column grid. First row contains stats 1–6 at width 4. Follow with equal-width time-series pairs, then a full-width status table and trace panel. Stack on small screens. Use consistent colors for server, browser, client errors and server errors, with text labels. Avoid automatic green when data is missing.

Stats 1 and 2 are current rolling rates. Stats 3–6 summarize the selected interval. Execute range-total PromQL as instant queries at the selected end time. Use this exact mapping for the provisioned targets. Prometheus job name below is `youdo`. The browser query uses a two-minute window for both stat and chart.

~~~promql
# 1 Backend RPS · completed application responses/s
sum(rate(youdo_http_requests_total{job="youdo",traffic="app"}[$__rate_interval]))

# 2 Frontend RPS · reported JavaScript attempts/s
sum(rate(youdo_browser_attempts_total{job="youdo"}[2m]))

# 3 New sign-ups · committed accounts over the selected interval
sum(increase(youdo_account_signups_total{job="youdo"}[$__range]))

# 4 Total operations · application HTTP attempts
sum(increase(youdo_http_requests_total{job="youdo",traffic="app"}[$__range]))

# 5 Failed operations · all 4xx and 5xx
sum(increase(youdo_http_requests_total{job="youdo",traffic="app",status=~"[45].."}[$__range]))

# 6 Server error percentage · 5xx only, percent unit 0–100
100 * sum(increase(youdo_http_requests_total{job="youdo",traffic="app",status=~"5.."}[$__range]))
/ sum(increase(youdo_http_requests_total{job="youdo",traffic="app"}[$__range]))

# 7 Backend RPS by traffic class · includes system and static
sum by (traffic) (rate(youdo_http_requests_total{job="youdo"}[$__rate_interval]))

# 8 Frontend RPS by operation
sum by (operation) (rate(youdo_browser_attempts_total{job="youdo"}[2m]))

# 9 Request status breakdown · stacked responses/s
sum by (status) (rate(youdo_http_requests_total{job="youdo",traffic="app"}[$__rate_interval]))

# 10 Browser failures · results/s
sum by (outcome) (rate(youdo_browser_results_total{job="youdo",outcome=~"client_error|server_error|network|timeout|aborted|other"}[2m]))

# 11 Server time to headers · create targets for 0.50, 0.95, 0.99
histogram_quantile(0.95, sum by (le) (rate(youdo_http_duration_seconds_bucket{job="youdo",traffic="app"}[$__rate_interval])))

# 12 Internal phase p95 · seconds
histogram_quantile(0.95, sum by (le,phase) (rate(youdo_phase_duration_seconds_bucket{job="youdo"}[$__rate_interval])))

# 13 Status table · count by exact code, descending
sort_desc(sum by (status) (increase(youdo_http_requests_total{job="youdo",traffic="app"}[$__range])))

# 14 Top ten application routes by failed operations
topk(10, sum by (route,status) (increase(youdo_http_requests_total{job="youdo",traffic="app",status=~"[45].."}[$__range])))

# 15 New sign-ups over time · estimated accounts/hour
3600 * sum(rate(youdo_account_signups_total{job="youdo"}[15m]))

# 16 Reporting health · batch counts by result
sum by (result) (increase(youdo_browser_batches_total{job="youdo"}[$__range]))

# 17 Data freshness · age in seconds, two targets
time() - max(youdo_telemetry_heartbeat_seconds{job="youdo"})
time() - max(youdo_signup_refresh_seconds{job="youdo"})

# 18 Scrape health · one row per expected job and instance
up{job=~"youdo|youdo-collector|youdo-tempo|youdo-prometheus"}

# 19 Cancellations before headers
sum by (traffic) (increase(youdo_http_cancelled_total{job="youdo"}[$__range]))
~~~

In JSON store a separate target per expression and omit the comments. For panels 5 and 6 a missing numerator may mean no failures. Substitute zero using `or on() (0 * <total operations expression>)` only when a valid denominator exists. Hide a percentage for a zero denominator. Apply freshness checks using `and on()` with a non-bool comparison to the matching last-success timestamp for instant summaries. Show a persistent “Data stale” status when heartbeat age exceeds 60s, is absent, or the app scrape is down. Use a threshold of 60s for signup refresh too. For browser metrics distinguish “No reports” from reported zero. Keep historical data visible for historical selections. Use seconds with automatic ms conversion for latency. Display estimated counts with appropriate rounding and retain the raw estimates in tooltips. Include response codes such as 304, 401, 403, 409, 412, 429 and 503 separately when present.

Add panel 20 for dropped or failed telemetry. Scrape Collector self-telemetry on its private metrics listener as `youdo-collector`, plus the Tempo and Prometheus metrics endpoints as `youdo-tempo` and `youdo-prometheus`. Pin the concrete exported names for receiver refused spans, exporter send failures, dropped spans and queue size/capacity from a running fixture. Use `sum(increase(<counter>[$__range]))` per signal and queue occupancy in percent. Treat retries separately from permanent drops. Generate a real refusal/outage and assert this panel responds before declaring it complete. Add a bounded warning for SDK queue/export failures outside the failing export path. Never imply the pipeline can count every loss during its own outage.

### Panel 21 · Find a request

Use Grafana's built-in **Traces** visualization and Tempo's **Trace ID** query type. Provide one visible textbox variable `traceId`, label “Request ID”. Default to an empty lookup or an all-zero sentinel that returns no results. Use the pinned Grafana version's supported variable interpolation for that query type. Export the working panel from local Grafana, remove runtime IDs, commit the JSON and reprovision a fresh volume. Do not construct query URLs or TraceQL from raw textbox content. Accept only a 32-character hexadecimal trace ID for lookup. If the pinned query editor lacks validated input, use a prevalidated link from a small admin-only lookup form and enforce the read path at the gate. Test invalid input, interpolation and direct API calls. An ID grants no authorization.

Display the root span, status, duration, deployment revision, nested operations, start offsets and individual timings. Expand child spans to locate slow database, provider and mail work. Render missing traces as “No trace found. Check the ID and retry after export. Traces are retained for 24 hours.” Distinguish a data-source outage from a successful empty lookup. Support a direct ID lookup outside the current metrics time window within retention. Include a short operator example in panel help:

1. In the browser Network tab select the failing API response and copy `X-Request-ID`. A native caller can read the identical header.
2. Sign in to YouDo, open Data settings → Telemetry, paste the ID and apply.
3. Verify the root route, status and time. Compare sibling and nested timings, which can overlap. For a retry, inspect each attempt's ID independently.

Panel 22 is a short recent slow/error trace table if supported by the pinned Tempo data source. Use bounded server-side search for YouDo SERVER spans with error status or duration over 1s, last 15 minutes, limit 20, with links setting `var-traceId` on this dashboard. Keep ID lookup working without search. No IDs as Prometheus labels and no requirement for exemplar support.

### Panels 23–26 · Payload sizes

Add a full-width table **Body bytes by operation** (23) and time-series panels **Request bytes/s** (24), **Response bytes/s** (25) and **Unmeasured bodies** (26). Add size-only dropdowns `protocol` and `result` with fixed values as specified above plus All (`.*`). Default to all protocols and successful requests. Do not apply these filters to panels 1–22. Keep protocol in each row. Use byte units with exact bytes available in tooltips. Show the separate number of measured request and response bodies, mean, p95 and total bytes in each direction over the selected interval. Include an operation filter for the charts. Sort by total response bytes descending and allow sorting by other columns.

For panel 23 use instant queries, one target per statistic below. Duplicate them with `request_body` replaced by `response_body`. Join on a stable composite key of protocol and operation (use PromQL label_join or a Grafana transformation). Preserve missing directions as blank. A zero denominator gives no mean. p95 is a bucket estimate. Flag overflow beyond the highest finite bucket and sparse samples.

~~~promql
# Measured requests
sum by (protocol,operation) (increase(youdo_http_request_body_bytes_count{job="youdo",protocol=~"$protocol",result=~"$result"}[$__range]))

# Total request bytes
sum by (protocol,operation) (increase(youdo_http_request_body_bytes_sum{job="youdo",protocol=~"$protocol",result=~"$result"}[$__range]))

# Mean request bytes, weighted across instances and results
sum by (protocol,operation) (increase(youdo_http_request_body_bytes_sum{job="youdo",protocol=~"$protocol",result=~"$result"}[$__range]))
/ sum by (protocol,operation) (increase(youdo_http_request_body_bytes_count{job="youdo",protocol=~"$protocol",result=~"$result"}[$__range]))

# p95 request bytes
histogram_quantile(0.95, sum by (le,protocol,operation) (increase(youdo_http_request_body_bytes_bucket{job="youdo",protocol=~"$protocol",result=~"$result"}[$__range])))

# Panels 24 and 25
sum by (protocol,operation) (rate(youdo_http_request_body_bytes_sum{job="youdo",operation=~"$operation",protocol=~"$protocol",result=~"$result"}[$__rate_interval]))
sum by (protocol,operation) (rate(youdo_http_response_body_bytes_sum{job="youdo",operation=~"$operation",protocol=~"$protocol",result=~"$result"}[$__rate_interval]))

# Panel 26 covers all results
sum by (direction,reason) (increase(youdo_http_body_unmeasured_total{job="youdo",operation=~"$operation",protocol=~"$protocol"}[$__range]))
~~~

Populate `operation` from the closed enum plus All. Use All by default. Keep these metrics distinct from the JavaScript attempt labels. The size panels cover requests that reached Rust.

## 8. Export, data protection and host sizing

### Rust and Collector

- Use `YOUDO_OTEL_ENABLED=0`, `YOUDO_BROWSER_TELEMETRY=0`, `YOUDO_DASHBOARD_ENABLED=0` by default. Configure `OTEL_EXPORTER_OTLP_ENDPOINT=http://collector:4318`, protocol `http/protobuf`, and explicit service and environment resources. Verify exactly one `/v1/metrics` and `/v1/traces` suffix on the wire. Keep the existing opt-in `YOUDO_SYNC_METRICS` stderr feature independent. Reuse its normalization where applicable. Never pipe those JSON lines into the new counters.
- Use a real SDK tracer with AlwaysOn sampling and a bounded nonblocking batch processor. Start with queue 2,048 spans, batch 256, delay 2s, timeout 3s. Set a per-span attribute limit and truncate safe strings. Export cumulative metrics every 15s. No export I/O, blocking lock, retries or SQL in the hot path beyond existing application work and gate authorization. Bound retries and shutdown flush. End the last request first, stop timers, force flush and shut down providers within 8s using the runtime required by the chosen exporter. Give the container sufficient stop grace. Test termination with Collector down. SDK setup/configuration errors must leave request IDs and application service available, emit a sanitized warning and keep reporting disabled. An authorization configuration error closes the dashboard.
- Collector pipelines: OTLP HTTP receiver restricted to ingest, memory_limiter first, attribute allowlist/redaction as defense in depth, batch, prometheus exporter for metrics, OTLP gRPC exporter to Tempo for traces. Use bounded sending queue and retry deadline. Configure the Prometheus exporter to expire inactive series after a short known period (start at 2m). Expose scrape and self-telemetry listeners only on private networks. Bind Tempo's OTLP gRPC receiver explicitly for container access. Disable debug exporters, public debug endpoints and request payload logs.
- Instrument only fixed names and safe attributes. Never capture request/response bodies, SQL text/binds, exception messages, authorization, cookies, login state, provider codes, credentials, IP, user agent, email, subject, account/workspace/list/task IDs, share tokens, invite links, cursor values, raw URL, query, fragment, task content, arbitrary headers or localStorage. No raw Rust Debug representation of requests or handler arguments. Avoid automatic SQLx or reqwest span/log capture. Guard against SDK automatic attributes. Keep the generated trace ID only in trace context, response header and approved diagnostics. Exclude Grafana query strings and provider callbacks from access logs. Test redaction with synthetic canaries in actual exported data. Treat stored telemetry and Grafana identities as restricted operational data.

### Production budget

Read-only inventory of shell.betaporter.dev on 2026-12-14: 2 CPUs, 3.8 GiB RAM, about 2.3 GiB available, no swap, 29 GiB root disk with 16 GiB free. Compose v5.8.0. Shared Caddy v2.11.4 mounts `/opt/shared/Caddyfile` as a single file and joins external network `web`. The app and PostgreSQL use project `youdo` in `/opt/youdo`. Recheck before deployment. These observations are a starting point, not reserved capacity.

| Service | Initial memory limit | CPU cap | Persistent data |
| --- | ---: | ---: | --- |
| dashboard-gate | 64 MiB | 0.10 | configuration only |
| grafana | 256 MiB | 0.30 | dedicated Grafana volume |
| collector | 160 MiB | 0.20 | none, bounded queues |
| prometheus | 256 MiB | 0.25 | dedicated volume, 7d or 1GB retention |
| tempo | 512 MiB | 0.35 | dedicated volume for WAL and blocks, 24h retention |

Use Compose `mem_limit`, `cpus`, rotated Docker logs, read-only configuration mounts, restart unless-stopped, and explicit Watchtower opt-out for each added service. Start Collector memory limiter below its cap, e.g. 120 MiB hard, 24 MiB spike and 1s interval. Use a pinned supported monolithic Tempo build with local storage and retention compaction enabled. Inspect required writable paths and set volume ownership for the actual image users. Pin all service images by tested tag and digest in version control, including the gate. Disable automatic analytics and nonessential background tasks. Configure finite timeouts, concurrency, search windows and maximum samples. No shared PostgreSQL credentials in Grafana. Use a new Grafana volume and dedicated secret material.

Retention time is not a disk limit. At sustained 1 RPS, 86,400 traces/day × 8 spans × 500 stored bytes is about 346 MB/day before indexes and WAL. Measure actual compression, user traffic, polling, dashboard checks and peak load. Budget at most 3 GiB for Tempo including WAL and compaction headroom. Use a filesystem quota or separate bounded filesystem where available. Monitor root free space and service restarts externally. Plan an operator check and automatic protective shutdown of trace ingestion before the filesystem reaches 5 GiB free. Keep site and PostgreSQL running. Document restart and data-gap behavior. Never delete the database volume or manually prune active trace blocks.

Run a realistic soak on the target limits before enabling production. Record CPU, resident memory, disk slope, dropped spans, dashboard query time and app p95 with export on/off under identical conditions. Require no OOM/restarts, available host memory above 768 MiB, projected storage within budget, no drops at expected peak and under 10% added p95 or 5 ms, whichever is larger. If exceeded, reduce retention, query concurrency or batch sizes and retest. Escalate capacity or move storage before reducing full-trace coverage. Never quietly introduce sampling that defeats request lookup.

## 8.1. Interactive local telemetry in RustRover

Deliver a repeatable **YouDo + telemetry** devcontainer. A developer must be able to run the actual debug backend and Vite, open the local site and the provisioned dashboard side by side, edit a task and find that request in local Tempo. This is a long-running interactive environment. Keep the disposable CI stack in section 9 separate. The commands below are implementation targets to document in `TESTING.md` and execute before sign-off.

### Files and Compose wiring

1. Add `.devcontainer/telemetry/devcontainer.json` as an explicit alternate configuration. Copy the normal RustRover backend selection, developer user, mount target, npm/Cargo setup and shutdown behavior. Set `dockerComposeFile` to `["../compose.yaml","../compose.telemetry.yaml"]`, `service` to `workspace`, `workspaceFolder` to `/workspaces/YouDo`, and `runServices` to `["db","workspace","collector","prometheus","tempo","grafana","dashboard-gate"]`. Forward only port 5173 to host loopback with the same local port required. Retain the normal lightweight configuration and tunnel workflow. Do not combine the tunnel and local telemetry overrides.
2. Add `.devcontainer/compose.telemetry.yaml` with top-level `name: youdo-observe` overriding the base project name. Use the service names, pinned images, metric names, Prometheus jobs, trace attributes, Grafana data-source UIDs and dashboard JSON from sections 2 and 7. Share read-only config files from `../deploy/vm/telemetry/` wherever possible. Compose paths resolve relative to the first Compose file in `.devcontainer/`. Parameterize listener addresses, origin, retention and limits. Never mount the VM environment file or use remote data sources. Use project-scoped, disposable volumes for local Grafana, Prometheus and Tempo. Use one day of metrics and four hours of traces locally. Display “Local development” in Grafana and document the local retention in panel help.
3. Keep `workspace.network_mode: service:db`. Rust and Vite share PostgreSQL's network namespace. Put the extra networks and aliases on **db**, never declare `networks` on workspace. Keep db on its default network for package installation and keep PostgreSQL at `127.0.0.1:5433` inside the namespace. Bind PostgreSQL to loopback there in this variant. Suppress the base host DB mapping with Compose `ports: !reset []` using a compatible Compose version. Use `docker compose exec db psql` for local DB work. Verify the healthcheck still passes. Run this variant under a distinct project name `youdo-observe` with its own pgdata, target and modules volumes. Pass the project name consistently to the CLI. If the IDE overrides the project name, verify its actual volumes are isolated before running any initializer.
4. Attach db and Collector to internal `ingest`. Attach db and dashboard-gate to internal `authcheck`, giving db alias `youdo-auth` and a fixed private address on that network for the Rust authorization listener. Give the gate alias `dashboard-gate`. Attach the gate to internal `dashboard` with Grafana and the same source-IP whitelist policy as production. Keep `signals` and `queries` as in section 2. Allocate non-overlapping local IPAM ranges and share address settings between Compose, Rust, Caddy and Grafana. No production web network. Publish no Grafana, Prometheus, Tempo, Caddy, OTLP or internal auth ports. Suppress IDE automatic forwarding of those ports. Do not grant workspace Docker socket access.
5. Add a dev-only Vite proxy rule for the exact dashboard prefix and descendants, target `http://dashboard-gate:8080`, preserving path, query, browser Origin, Host and cookie. Enable only for the alternate configuration. Keep `/api` and `/auth` going to Rust on 127.0.0.1:8080. The gate listens privately and uses `http://youdo-auth:8081/internal/dashboard-auth`. Configure its accepted Host, upstream forwarded scheme, origin checks and Grafana root URL for `http://127.0.0.1:5173/admin/telemetry/`. Reuse the production authorization sequence and header stripping. Ensure the subpath loads scripts, styles, datasource requests and trace lookup without a redirect to production. The normal devcontainer and release builds must ignore this Vite rule.
6. Configure these process values on workspace. In the actual Compose file substitute the selected authcheck IP. Verify that the RustRover backend inherits them. Keep secrets and internal addresses out of frontend bundles. Vite only needs a server-side toggle for its additional proxy. Do not use a VITE-prefixed variable for private configuration.

~~~yaml
environment:
  YOUDO_BASE_URL: http://127.0.0.1:5173
  YOUDO_BIND: 127.0.0.1:8080
  YOUDO_DEV_LOGIN: "1"
  YOUDO_OTEL_ENABLED: "1"
  YOUDO_BROWSER_TELEMETRY: "1"
  YOUDO_DASHBOARD_ENABLED: "1"
  YOUDO_DASHBOARD_AUTH_BIND: "<local-authcheck-address>:8081"
  YOUDO_LOCAL_DASHBOARD: "1"
  OTEL_SERVICE_NAME: youdo-api
  OTEL_RESOURCE_ATTRIBUTES: deployment.environment.name=development,service.version=local
  OTEL_EXPORTER_OTLP_ENDPOINT: http://collector:4318
  OTEL_EXPORTER_OTLP_PROTOCOL: http/protobuf
  OTEL_METRIC_EXPORT_INTERVAL: "5000"
  OTEL_BSP_SCHEDULE_DELAY: "1000"
~~~

7. Honor the local export intervals in SDK initialization even if production uses explicit builder defaults. Configure a 5s Prometheus scrape and matching Grafana datasource interval, 5s dashboard refresh and a last-15-minutes view in this variant. Preserve the 15s browser batching interval and two-minute frontend rate window. Use a local provisioning copy generated from the canonical JSON for different defaults. Avoid editing the shared source at container startup. Check the actual SDK resource and signal paths with a test receiver. Never send local requests to the VM. A missing Collector must leave the site usable.
8. Provision the Grafana secret from a local file generated by the launch helper with owner-only permissions, mounted for the Grafana runtime UID. Ensure it survives restarts and stays out of Git. Pin the same services as production. Start them alongside the workspace, independent of the backend launch. Avoid readiness cycles: the gate must start and deny access while Rust is down. Only Vite waits for Rust's health check.

### Explicit local admin access

The standard devcontainer uses a fixed local identity from `development_sign_in`. It has no third-party provider configuration. Permit that identity to exercise the dashboard **only in the isolated local variant** with an explicit database grant. Keep this exception in a debug-only helper shared by session flags and the authorization endpoint. No header override, direct Grafana login, fabricated sessions or anonymous Viewer mode.

- Require all of: debug build, `YOUDO_LOCAL_DASHBOARD=1`, existing development-login validation, loopback public Rust bind, exact loopback site origin, empty base path, deployment environment development, a live browser cookie and the exact local identity below with `admin=true`. Verify the identity in the live DB. Fail closed if any check fails. Reject the local toggle in release builds and tunnel mode. Keep section 6 provider checks for all other users. Local developer login still produces zero signup events.
- This account is shared by anyone able to access the local development sign-in endpoint. Limit this setup to a single-developer machine with loopback-only forwarding. Never reuse the database or the grant in another environment. Show the active Docker project, database and intended identity before granting. Require an explicit local command. Do not promote on startup. Revoke via the same helper and test denial on the next query.
- Implement `./scripts/local-telemetry.sh grant` and `revoke` with the exact project/Compose files below. Refuse a remote Docker context, override database URL or unexpected project/volume. Execute parameter-free SQL inside that project's db container only. For grant, after the first developer sign-in, run the following. Revoke uses false. Require exactly one returned row or report the missing login.

~~~sql
UPDATE accounts SET admin = true
WHERE provider = 'development' AND issuer = 'youdo-local' AND subject = 'developer'
RETURNING id, admin;
~~~

### Start, exercise and stop

Implement `scripts/local-telemetry.sh` with `up`, `status`, `grant`, `revoke`, `logs` and `stop`. Run on the host from the repository root. Internally use this Compose invocation consistently:

~~~sh
docker compose --project-name youdo-observe \
  -f .devcontainer/compose.yaml -f .devcontainer/compose.telemetry.yaml \
  up -d --build --wait
~~~

1. Start Docker. Run `./scripts/local-telemetry.sh up`. Validate merged config privately, create local secrets, check network isolation and start services. Complete step 2 automatically before attaching RustRover to the running workspace. Document how to select the alternate devcontainer JSON and ensure its setup command ran. If attaching directly skips postCreate, run `npm ci` and `cargo fetch --locked --manifest-path backend/Cargo.toml` once inside the mounted workspace. Forward port 5173 through the IDE. Avoid starting a duplicate Compose project.
2. During the up command, before IDE attachment, use a fresh dedicated local database in row mode for exercising per-task operations. Run migrations with the current binary. For a new empty database only, run `youdo-server sync maintenance`, `sync dry-run`, `sync convert`, `sync verify`, then `sync rows` with the same binary and local database before serving. Use the existing CLI via `cargo run --locked --manifest-path backend/Cargo.toml -- sync <operation>` inside workspace. The first CLI invocation applies migrations. Skip initialization if already in rows mode. Refuse automatic conversion of a populated document database. Set both item-sync rollout variables to 1 only for a verified row-mode backend. Have the host helper run the initializer via Compose exec inside workspace before the first debug launch. Start the workspace with rollout variables off, then use a project-local generated Compose env file to set the verified flags and recreate workspace before IDE attachment. Reuse the same env file for subsequent helper commands. Make initialization idempotent. Preserve a document-mode option with both flags off for comparison. Verify the session flag matches the selected mode.
3. Debug **YouDo** using the existing compound configuration. The helper's status output should show readiness and active environment without printing secrets. Open `http://127.0.0.1:5173/` and choose **Sign in as developer**. Run `./scripts/local-telemetry.sh grant` on the host, refresh the session and open Data settings → Telemetry in a second tab of the same browser. Direct URL is `http://127.0.0.1:5173/admin/telemetry/`. Use that exact host in both tabs so the cookie matches.
4. Wait for two successful baseline scrapes. Add a task, edit its title, complete it and refresh. Inspect the PUT and PATCH responses in the Network tab. Confirm snapshot and delta requests, method/status breakdown, HTTP operation counts, latency and both size directions. Copy an actual X-Request-ID into panel 21. Expect the waterfall to show the local revision, authorization, write and database phases. Repeat an edit after baseline to account for first-sample effects. Allow one browser flush, SDK export, scrape and dashboard refresh before interpreting browser rates. Use a bounded 60s poll. At low traffic the two-minute rate is fractional.
5. Generate an anonymous `GET /api/workspace` from a terminal without credentials via port 5173. Expect 401, a request ID and one backend failure with zero extra JavaScript attempts from that call. Test a browser-only network failure with Playwright. Use a disposable provider fixture for new-signup tests. Do not count repeated developer logins as registrations.
6. Diagnose an empty dashboard in this order: backend debug environment and `/api/session` flags, 204 browser batches, Collector receiver acceptance, Prometheus target health and raw series, Grafana datasource UIDs, query time range, then Tempo lookup. Add a helper probe running on the private networks to show counts and readiness only. Never print cookies, URL tokens or raw OTLP. Use `./scripts/local-telemetry.sh logs` for sanitized diagnostics.
7. Run `./scripts/local-telemetry.sh revoke` and confirm the next dashboard query is denied. Stop debugging and use `./scripts/local-telemetry.sh stop` to stop only this project, retaining data. Document what happens on IDE close with stopCompose. Keep volume removal a separate explicit operation limited to the verified local project.

### Acceptance tests for this configuration

Run the merged config through Compose validation and start from clean volumes, then restart using the retained volumes. Prove the normal devcontainer still starts without telemetry. Assert request capture from the real Vite → debug Rust path and local browser batches, including one trace lookup, one task payload measurement and a second-tab dashboard refresh. Use a real developer login in Chromium and explicit local role grant. Verify pre-grant denial, revocation, interrupted Collector recovery, no published observability ports, no production endpoints, and no cross-project volume reuse. Test rejection of the local exception in release, tunnel, non-loopback, missing opt-in and non-admin configurations. Record the tested commands, time to first visible signal and any IDE-specific steps in TESTING.md.

## 9. Implementation sequence and verification

Build and test in this order. Each step should be independently releasable with external features disabled. Record the pinned versions and verified config keys for the chosen images. The examples above define behavior and names, not complete vendor configuration files.

1. **Baseline and infrastructure skeleton.** Check current branches, migration numbers, `backend/src/main.rs`, auth, both sync modes, server tests and deployment files. Run existing gates. Add a disposable local Compose project with PostgreSQL 17, the actual release image, a test TLS front proxy, gate and the four observability services. Use a unique project name, temporary secrets and isolated networks/volumes. Bind only the test front proxy to loopback. Do not join production `web`. Use local trusted test TLS and the existing test identity-provider approach or seed synthetic, hashed, expiring browser sessions in the disposable database. Production login rules stay enabled. Use the existing OIDC integration tests to cover real sign-in code. Keep the standard devcontainer lightweight by default.
2. **Request ID and trace tree.** Add failing router tests first. Verify the header against the actual exported ID in an in-memory exporter. Test header presence and format across every response class in section 3, including the optional association route, unknown static file, wrong method, authentication errors, panics and duplicate receipt replay. Send two concurrent requests with identical spoofed trace headers and prove all children parent correctly and each tree is independent. Check operation ordering, durations and no spans after an early return. Verify request IDs while disabled, on exporter failure and after graceful SIGTERM.
3. **Metrics and registration.** Test the classifier with every route family and random IDs. Verify time units, status, rate populations and one increment per request. Integrate migration 0008. Run browser and native first login, returning login, two concurrent inserts of the same identity, failed login, forced rollback after insert, deletion, recreation and development login. Compare the durable counter before/after and after restarting the exporter. Verify existing accounts start non-admin, maintain grants on subsequent sign-in, and default both rollout switches to off.
4. **Browser instrumentation.** Vitest with fake timers and stubbed fetch: each call site, initial session opt-in, no opt-in, same-origin guard, keepalive, overlapping flush, empty buffer, pagehide, route change, timeout, abort, 401, 409, 503, retry, blocked reports, offline expiry, cleanup, failed reporter and support ID copy. Confirm offline queue/replay still uses original bytes and request IDs never enter persistent actions. Browser reports must exercise real Rust JSON validation. Test oversized and malformed payloads, unknown keys, excessive rates, duplicate rows, spoofed origins and partial rejection. Assert zero recursive reports.
5. **Admin boundary.** Run end-to-end tests through the front proxy, using signed-out, normal, explicitly granted and revoked browser sessions. Repeat each case against the bare prefix, dashboard URL, assets, dashboard JSON, query POST, data-source API and trace lookup. Verify 401/redirect for signed-out, 403 for non-admin, Viewer access for admin, 403 on next request after revoke, 401 after logout or expiration and denial on database failure. Verify no access via bearer-only, mixed, forged identity headers, alternate path encodings, missing Origin on POST, cross-site mutation, direct port or failed subrequest. Test the first Grafana user. Verify no cookies forwarded to Grafana or Grafana auth tokens returned. Test an ordinary user spoofing the React session flag. Ensure no backend response exposes the private auth decision header. Test the actual provider list and redirect landing in Chromium. Run the isolated local devcontainer checks in section 8.1 separately.
6. **Provisioning and end-to-end data.** Validate Caddy, Collector, Tempo and Prometheus configs using pinned images and their validation tools. Check Compose rendering without printing secrets. Run the stack from empty volumes, wait for scrape readiness and two baseline samples. Check Grafana health privately and retrieve the provisioned dashboard by UID through the authenticated gate. Assert panel IDs, data source UIDs and query responses. Substitute time variables in the PromQL fixture and execute each against Prometheus. Fail on query errors, silently empty known-active panels or missing units. Recreate Grafana and confirm reproducible provisioning.
7. **Controlled traffic.** Use a dedicated synthetic account and isolate background traffic. Prewarm the series, wait for a baseline scrape, send ten successful workspace GETs, two anonymous workspace GETs and one stale write expected to return 409. Compare raw labeled counter deltas of 13 operations, three failures, ten 200, two 401 and one 409 for the selected route. Check range panels within scrape tolerance. Send one extra request directly from a test client and verify only the backend series increases. In Chromium abort a patched site request at the network boundary while permitting the reporting endpoint. Verify an additional browser attempt and failure with no matching application request in Rust. Verify telemetry POSTs affect only the telemetry class. Separately exercise the signup counter with one successful registration and one returning user.
8. **Trace acceptance.** Copy a real response ID, poll private Tempo by ID with a bounded deadline (30s on a healthy test stack), then paste it into panel 21 via Chromium. Verify the same ID, route, status, expected named children and a deliberately delayed operation in the waterfall. Repeat for an error and replay. Seed unique synthetic secrets in body, auth headers, query, task text, SQL bind and invitation data. Inspect raw test OTLP, stored traces, scraped labels and logs for any canary. Fail on leakage. Test an unknown ID, an expired trace and Tempo outage. Verify trace access denied immediately after role revocation.
9. **Failure and load rehearsal.** Stop each telemetry service independently. Normal site, database, health, sign-in and sync must continue. Verify bounded queues, stale panels, no infinite retries and recovery after restart. Kill the auth listener and prove Grafana is inaccessible. Validate fixed subnet assignments across container recreation. Test both v1 document and v2 row fixtures in separate disposable databases. Keep the release database in its existing mode.

### Payload measurement acceptance tests

- Exercise task PUT, PATCH, deletion, invite POST with a fake mail transport, parsed commands, replay, changes GET and upload parts. Compare the exact byte length of the bytes sent and returned with both histogram sums and trace attributes. Use real JSON with accented characters and emoji. Verify one count per known direction, including an empty GET request and a 204 response. A replay adds a second measurement.
- Test authenticated legacy single create, update, ambiguous batch, reorder, missing hint, spoofed v2 hint and unauthorized requests. Verify full snapshot sizes, bounded labels and no change to persisted data. Confirm measurement still works with browser reporting disabled.
- Exercise chunked request and response frames, trailers, HEAD with positive Content-Length, 304, unknown-length 413 rejection, premature disconnect, read error and stream drop. Verify correct sizes or missing counts, original behavior, no double finalization and correct root span IDs.
- Cross-check `scripts/item-sync-benchmark.mjs` requestBytes and responseBytes for an isolated uncompressed edit against the same exported trace. Capture the response ID in benchmark output for that comparison. Prove the subsequent GET is a separate operation. Verify all four panels after baseline scrapes and known-size traffic. Test successful and failed filters separately.

### Required local and CI checks

Run from the repository root with Node 26 and disposable PostgreSQL 17. Use a test-only DATABASE_URL whose role can create isolated databases. Keep existing coverage filters and thresholds. Never run mutation fixtures against production.

~~~sh
npm ci
npm run coverage
npx playwright install chromium
npm run test:ui
cargo fmt --manifest-path backend/Cargo.toml --check
cargo test --locked --manifest-path backend/Cargo.toml -- --include-ignored
cargo +1.99.1 llvm-cov --locked --manifest-path backend/Cargo.toml --summary-only \
  --ignore-filename-regex '/(tests/|tests\.rs$|flow_tests\.rs$)' \
  --fail-under-lines 100 -- --include-ignored
./scripts/test-telemetry.sh
~~~

Implement the final command as part of this work. Use a trap that removes only this invocation's disposable project and volumes. Never tear down a named developer or VM project. Keep tests deterministic with readiness polling and bounded deadlines. No fixed sleep as proof of readiness. Browser lines and functions and Rust lines must remain at 100%. Keep live-service tests separate from fast unit tests. Add CI checks before publishing the app. Avoid cache-dependent builds. The current Dockerfile copies `src`, backend sources and migrations, while `.dockerignore` excludes deployment files. Package versioned configuration separately. Never embed VM secrets in the image.

## 10. Release to shell.betaporter.dev

The current GitHub workflow builds and pushes the combined app image from main. Watchtower can replace the app automatically. It does **not** copy the VM Compose file, Caddyfile, Grafana dashboard or service configuration. Deliver a separately versioned configuration bundle from the same SHA, plus an operator script or explicit commands for installing it. The script must be safe to rerun, compare the desired SHA to the actual running image, verify the deployment path and avoid modifying unrelated stacks.

### Preflight and staging

1. Pick a release SHA that passed all gates. Before publishing an image that can run migrations, record the running app SHA/digest, Compose project paths, actual shared Caddy config path, database migration version, sync mode, free memory and disk. Confirm the host has no subnet conflicts. Back up PostgreSQL with a restricted `pg_dump -Fc`, check the archive and rehearse restoration in isolation. Keep the archive on the VM in a protected directory. Back up both Compose and shared Caddy config and the root-only environment file. Never print secrets into CI or chat. Pin the current app digest and set `YOUDO_WATCHTOWER=false` in the protected VM environment, recreate only the app and verify its label before the main push. Coordinate the maintenance window with the operator.
2. Include the versioned `deploy/vm/docker-compose.yml`, `telemetry/`, example settings, reviewed getyoudo.com stanza, release manifest and checksums. Explicitly exclude live .env files, keys, dumps and generated volumes. A reproducible local packaging command is:

~~~sh
release_sha=$(git rev-parse HEAD)
git archive --format=tar.gz --output="/tmp/youdo-telemetry-$release_sha.tgz" \
  "$release_sha:deploy/vm" docker-compose.yml telemetry .env.example Caddyfile README.md
shasum -a 256 "/tmp/youdo-telemetry-$release_sha.tgz"
scp "/tmp/youdo-telemetry-$release_sha.tgz" shell.betaporter.dev:
~~~

3. Verify checksum on the host. Extract to a private staging directory. Review differences with the live files. Install the Compose file and `telemetry/` under `/opt/youdo`, preserving project name, existing services, network aliases and `youdo_pgdata`. Keep a dated prior configuration for rollback. Merge only new variables into the protected environment. Use an operator-generated Grafana secret with limited read access. Mount it as a file available to the Grafana runtime UID, never commit it. Test file permissions. Do not overwrite the shared Caddyfile with the repository's example.
4. Use Compose profile `telemetry` for new services and keep current unprofiled app/db operation functional. Set service names `collector`, `prometheus`, `tempo`, `grafana`, `dashboard-gate`. Attach explicit alias `youdo-dashboard-gate` on web. Gate config and Grafana data sources must use exactly these names. No application dependency on telemetry readiness. Validate `docker compose --profile telemetry config --quiet`. Pull pinned images. Use an ephemeral private probe container for distroless images without a shell. Confirm no unexpected public ports and no other Caddy host matches the prefix.
5. Start telemetry services with dashboard authorization closed. Use these commands in `/opt/youdo` after staging configuration. Install a working health probe for each service, or run explicit readiness probes after Compose returns.

~~~sh
sudo docker compose --profile telemetry pull collector prometheus tempo grafana dashboard-gate
sudo docker compose --profile telemetry up -d --wait collector prometheus tempo grafana dashboard-gate
sudo docker compose --profile telemetry ps
~~~

### Activate and verify

1. Set `YOUDO_IMAGE=ghcr.io/brporter/youdo:<verified SHA>`, export on, browser reporting off, gate disabled. Use `sudo docker compose pull app` then `sudo docker compose up -d --no-deps --wait app`. Verify the container OCI revision, migration success, default false roles, singleton counter, current sync mode and public readiness. Check span and metric arrival privately. If migrations fail, stop and apply the recovery procedure below.
2. Enable the gate's private listener and browser reports through the respective flags. Recreate only the app. Confirm the gate denies a request without a valid session before exposing its route. Only grant a role if a verified administrator account has been designated. Never guess the first admin. Verify normal provider sign-in remains functional.
3. Update only the getyoudo.com block in the actual `/opt/shared/Caddyfile`. Preserve its other sites and tunnel rules. Validate a candidate in the same Caddy version and environment. The host uses a single-file bind mount. Write the validated contents into the existing mounted file in place, verify the container sees the same bytes, validate the live file and reload. Restore the previous contents immediately on failure. Avoid restarting the shared proxy or unrelated services.

~~~sh
sudo docker exec shared-caddy-1 caddy validate --config /etc/caddy/Caddyfile
sudo docker exec shared-caddy-1 caddy reload --config /etc/caddy/Caddyfile
curl -fsS -D - -o /dev/null https://getyoudo.com/ready
curl -sS -D - -o /dev/null https://getyoudo.com/api/workspace
curl -sS -D - -o /dev/null https://getyoudo.com/admin/telemetry/
~~~

4. Check `/`, assets, `/health`, `/ready`, `/api/session` for 200 and protected workspace for anonymous 401. Confirm one valid, different request ID per backend response. Anonymous dashboard navigation should redirect to the fixed landing page or return 401 for non-navigation clients. Verify the new release in a clean browser. Test a normal user, then an explicitly approved admin via a configured provider. Verify all panels, data-source reads, browser reporting and a real trace lookup from the anonymous workspace response. Verify a previously authenticated session loses access on revocation using a designated test admin. Avoid destructive operations on live workspaces. Record any checks blocked by unavailable test identities.
5. Monitor memory, disk, app latency, database connections, ingestion, dropped data and proxy failures during a representative traffic window. Verify the gate remains closed during Grafana restarts. Record release and config SHAs, image digests, subnet choices, backup timestamp, migration number, profile, tested role outcomes and timing results in a restricted deployment record. Restore the prior app update policy after verifying the corresponding latest image and compatibility. Keep the telemetry stack pinned. The current item-sync rollout flags remain independent.

### Rollback and failure handling

- **Authorization issue:** immediately replace just the dashboard handle with a 403/404, validate and reload the shared proxy. Stop the dedicated gate too. Revoke affected roles and investigate before reopening. Leave normal YouDo traffic routed to the app.
- **Resource or exporter issue:** disable browser reporting and OTel, recreate only the app, verify readiness, then stop the telemetry services as needed. Preserve volumes. Keep correlation IDs active. No application request should wait on a telemetry outage.
- **Application regression:** restore the known-good image digest, flags and compatible Compose files. Rehearse the previous binary against a disposable migrated database first. SQLx may reject an applied migration absent from the older binary. Prepare a rollback build from the previous app with migration 0008 included before rollout. Prefer that compatible image if required. Keep the additive schema and signup total. Never delete migration history or restore an old dump over newer user data as routine rollback.
- **Configuration regression:** restore the previous reviewed bundle and shared site stanza, validate and reload. Preserve all database and telemetry volumes. Never run `docker compose down -v` on this VM. Verify site, API, other shared hosts and dashboard denial after rollback.

## 11. Completion evidence

- CI run and pinned image/config revisions with both existing coverage gates passing. Include sanitized local test output and a screenshot of the provisioned dashboard using synthetic data.
- A test matrix for role grant, revocation, provider reuse, forgery, direct API requests and unavailable authorization. Include an inventory of exposed ports and confirmation that shared Caddy is the sole public entry point.
- Baseline and measured deltas for all six requested metrics, including per-operation request and response size checks, a browser-only failed attempt, a backend-only request, a duplicate identity login and a rejected write.
- One synthetic success waterfall, one failure and one receipt replay, each linked to its response header. Include measured export lag and tested trace retention. Prove that metric label cardinality stays bounded.
- Production rollout and rollback instructions verified for shell.betaporter.dev. Mark separately which checks ran locally, in CI and on the VM. Deployment requires an explicit release request. This document alone does not authorize infrastructure changes.

## Reference documentation

Verify the selected versions against the actual test fixtures. For Rust export use the [OpenTelemetry OTLP crate](https://docs.rs/opentelemetry-otlp/latest/opentelemetry_otlp/) and [HTTP span conventions](https://opentelemetry.io/docs/specs/semconv/http/http-spans/). For metric naming and range calculations see the [Collector Prometheus exporter](https://github.com/open-telemetry/opentelemetry-collector-contrib/blob/main/exporter/prometheusexporter/README.md) and [Prometheus query functions](https://prometheus.io/docs/prometheus/latest/querying/functions/).

For dashboard authorization and deployment see [Caddy forward_auth](https://caddyserver.com/docs/caddyfile/directives/forward_auth), [Grafana auth proxy](https://grafana.com/docs/grafana/latest/setup-grafana/configure-access/configure-authentication/auth-proxy/), [Grafana configuration](https://grafana.com/docs/grafana/latest/setup-grafana/configure-grafana/) and [Grafana provisioning](https://grafana.com/docs/grafana/latest/administration/provisioning/). For trace lookup see the [Tempo HTTP API](https://grafana.com/docs/tempo/latest/api_docs/), [Tempo query editor](https://grafana.com/docs/grafana/latest/datasources/tempo/query-editor/) and [Grafana traces visualization](https://grafana.com/docs/grafana/latest/visualizations/panels-visualizations/visualizations/traces/).
