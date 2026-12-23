# Item Sync

Signed-in clients use Item Sync under `/api/v2`. Guests store data locally.

For existing installations, stop all replicas and back up the database
before upgrading. Startup refuses to drop unconverted workspaces. If it stops, keep the backup
and use the previous release to complete conversion before trying again.
This check runs before maintenance commands too.

## Recovery

After restoring to a different recovery point, block traffic and run these
commands to invalidate old cursors, frozen reads and unfinished uploads.

```sh
docker compose run --rm app sync maintenance
docker compose run --rm app sync reset-generations
docker compose run --rm app sync resume
```

Clients fetch a new snapshot and hold edits from earlier generations for
review. Omit raw URLs and query strings from proxy logs to protect cursors
and page tokens.

## Tests and measurements

Run the integration tests on a disposable PostgreSQL 17 instance with a
role that can create databases.

```sh
DATABASE_URL=postgres://localhost/youdo_test ./scripts/rehearse-item-sync.sh
```

For local benchmarks, set `YOUDO_BENCH_URL`, `YOUDO_BENCH_ACCOUNT` and
`YOUDO_BENCH_TOKEN`. Use a different empty test account for each run.
The script imports a workspace and measures 100 edits after 20 warm-ups.

```sh
node scripts/item-sync-benchmark.mjs 10 10
node scripts/item-sync-benchmark.mjs 100 100
node scripts/item-sync-benchmark.mjs 1 10000
```

`YOUDO_SYNC_METRICS=1` emits request counts and duration buckets by route
without record identifiers or request contents.

## Live updates

Migration 0011 enables Item Sync change signals. Each server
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
