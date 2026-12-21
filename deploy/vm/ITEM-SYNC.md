# Item sync rollout

Deploy the row-capable image to every replica first. Migrations 0006 and 0007 create the expansion schema while requests continue to use documents. Keep both client rollout switches at zero during the bridge deployment. Record the deployed digest, database version, backup timestamp, and the operator responsible for cutover.

## Rehearsal

Run the PostgreSQL tests on a disposable PostgreSQL 17 database whose role can create databases.

```sh
DATABASE_URL=postgres://localhost/youdo_test ./scripts/rehearse-item-sync.sh
```

The test creates isolated databases, verifies round-trip conversion, pages a 10,000-task fixture, replays a completion, checks mixed protocol writes, and exercises a scoped edit, revocation, and chunked import.

For the HTTP benchmark, start the new binary on loopback with a disposable database in row mode. Create an empty account and issue a native test credential. Pass the token in the environment and keep it out of command-line arguments and logs. Use a different empty account for each test shape.

```sh
node scripts/item-sync-benchmark.mjs 10 10
node scripts/item-sync-benchmark.mjs 100 100
node scripts/item-sync-benchmark.mjs 1 10000
```

The script reads `YOUDO_BENCH_URL`, `YOUDO_BENCH_ACCOUNT` and `YOUDO_BENCH_TOKEN`. It stages a seeded workspace, records legacy body sizes and status codes, then measures 100 item edits after 20 warm-ups. The script changes the test workspace.

## Maintenance and conversion

Stop automatic updates for the service during maintenance. Make and verify a database backup, then check that only the bridge image is running. Block public account traffic at the proxy and keep health endpoints available for operations. Configure access logs to omit raw sync URLs and query strings because they contain page tokens and cursors.

Run these with the same bridge image digest and deployment configuration as the app.

```sh
docker compose run --rm app sync maintenance
docker compose run --rm app sync dry-run
docker compose run --rm app sync convert
docker compose run --rm app sync verify
docker compose run --rm app sync rows
```

Each workspace commits individually. A failed batch can resume with the same conversion command. Already converted workspaces are checked against their recorded source revision and digest. Investigate mismatches in a restricted environment and keep the deployment in maintenance until resolved. Inspect progress without selecting document bodies.

```sql
SELECT mode FROM sync_deployment;
SELECT storage_version, count(*) FROM account_workspaces GROUP BY storage_version;
SELECT count(*) AS verified FROM sync_conversion;
```

After switching to rows, the legacy routes and the v2 API share the canonical item records. Check both protocols with synthetic accounts before opening public traffic. Enable browser rollout with `YOUDO_SYNC_V2_WEB=1`, then native with `YOUDO_SYNC_V2_NATIVE=1` after the browser gates pass. Switches apply to accounts opening sync for the first time. Clients with a converted local store keep using v2 during a rollout pause. Keep the bridge deployed for old browser tabs and installed versions. Old saves still have the 1.5 MB request limit.

## Rollback and recovery

Before row writers advance any workspace, run `sync maintenance` and `sync documents` with the bridge image. This checks for newer row revisions or accounts created after cutover, removes the cutover share constraint, resets normalized data, rotates generations and resumes document mode. Rehearse this with a copy of the backup. Keep the original document columns until a separate retention decision.

After row writes, pause expansion and keep the row-capable bridge serving both protocols where safe. Enter maintenance if there is a possible disclosure or integrity failure. Take a forensic backup and investigate before proceeding. Once resolved, `sync rows` resumes from maintenance.

After restoring a database to a different recovery point, block public traffic and run `sync maintenance`, `sync reset-generations`, then `sync rows`. Generation rotation expires frozen reads and unfinished uploads. Clients fetch a fresh snapshot and hold uncertain old-generation edits for review.

Record the mixed-version test results and conversion duration before opening traffic. Validate paging, retry and revocation under concurrent traffic. Require both existing coverage gates, browser and simulator tests, a physical-device run, and reference-device performance measurements before activating the client switches.

## Local measurement

A loopback run used the debug backend on macOS 27.2.1, PostgreSQL 17.11 in
Docker, Node 24.24.0 for the driver, and the deterministic fixture in `scripts/item-sync-fixture.mjs`. Each row covers
100 completed and reopened edits after 20 warm-ups. Body sizes are uncompressed
and exclude headers.

| Workspace | Legacy idle body | Legacy completion | v2 bootstrap | v2 write p95 | v2 pull p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 10 lists, 100 tasks | 19,058 B | HTTP 200 | 1 page | 5.00 ms | 3.53 ms |
| 100 lists, 10,000 tasks | 1,893,209 B | HTTP 413 | 42 pages | 5.09 ms | 3.76 ms |
| 1 list, 10,000 tasks | 1,877,927 B | HTTP 413 | 41 pages | 6.14 ms | 4.49 ms |

Across all three shapes the largest PATCH body was 29 B, acknowledgment 149 B,
isolated delta 913 B, and idle response 419 B. On the 100-list fixture,
`EXPLAIN (ANALYZE, BUFFERS)` used the task primary key for the edited task
and `workspace_delta` for the one changed record in the pull. The idle request
read the account head. The 10,000-task database integration test verifies the
commit stamps exactly one task row.

The loopback timings include local HTTP request handling. Physical-device
durability and rendering, mixed-client staging load, lock wait, and time from
edit to visibility on a second device still need measurement. Both rollout
switches default to zero. `YOUDO_SYNC_METRICS=1` emits aggregate request counts
and duration buckets using route templates, with no record identifiers or
request contents.


The local checks passed 47 Rust tests against disposable PostgreSQL, 141 browser
unit tests, 17 Chromium tests, and the YouDo scheme on the iPhone 17 Pro and
iPad Pro 11-inch simulators. Rust covered 4,831 of 4,831 lines and the browser
covered 1,826 of 1,826 lines. Both coverage gates passed. Physical-device
validation is pending. Keep client rollout disabled pending release validation.

## Live updates

Migration 0010 enables change signals in document and row storage. Each server
uses one PostgreSQL connection for LISTEN after the first subscription. Keep
that connection on the same database session. Transaction pooling breaks LISTEN.

Forward WebSocket upgrades at `/api/v2/live`. Preserve Origin, cookies and
Sec-WebSocket-Protocol for browsers and Authorization and X-YouDo-Account for
native clients. Allow more than 25 seconds of idle time for the socket and
`GET /api/v2/wait`. Both paths use the configured developer prefix.

To check delivery, open one account in two separate browser profiles. Add a
task in one profile. The other should receive `changed` and fetch the update.
Block the socket and repeat. A pending wait should return 200 on change or
204 after 25 idle seconds. The socket reconnects at least every five minutes
to recheck sign-in. Clients also reconcile periodically to recover missed signals.
