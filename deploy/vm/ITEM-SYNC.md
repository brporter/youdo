# Item sync operations

## Summary

Protect existing workspaces during upgrades, reset sync after a restore
and check that edits reach other devices. Signed-in clients use
[the item API](../../docs/history/item-level-updates.md). Guests keep data locally.

## Upgrade checks

Stop every app replica and [back up PostgreSQL](README.md#backups-and-updates).
Startup checks for unclaimed shared data and account documents that still
need conversion before it runs migrations or maintenance commands
(`backend/src/preflight.sql:1-20`, `backend/src/main.rs:204-215`).

If the check fails, keep traffic blocked and preserve the backup. Use a
conversion-capable release on a copy first. Confirm account and shared
data before upgrading the original. This release drops legacy documents
and has no conversion command (`backend/migrations/0010_item_sync_only.sql:9-13,27`).

## Recovery

After restoring an earlier backup, keep traffic blocked. From the VM
Compose directory, start the database and run each command only after
the previous one succeeds. Include your usual Compose overrides.

```sh
sudo docker compose up -d --wait db
sudo docker compose run --rm app sync maintenance
sudo docker compose run --rm app sync reset-generations
sudo docker compose run --rm app sync resume
```

The reset requires maintenance mode. It changes every workspace generation
and clears saved reads and unfinished uploads (`backend/src/sync/bulk.rs:133-170`).
Restart the app and run the [startup checks](README.md#startup). Clients
need fresh snapshots. Review pending edits from before the restore.
Keep raw URLs and query strings out of proxy logs to protect page tokens
and cursors.

## Live updates

Allow a persistent PostgreSQL session for each server’s `LISTEN` connection.
The server opens it on first subscription (`backend/src/sync/live.rs:48-64`).

Forward WebSocket upgrades at `/api/v2/live`. Preserve `Origin`, cookies
and `Sec-WebSocket-Protocol` for browsers and `Authorization` and
`X-YouDo-Account` for native clients (`backend/src/sync/live.rs:29-45`).
Allow more than 25 seconds of idle time on the socket and `GET /api/v2/wait`.
Preserve the developer prefix in public URLs when using a tunnel.

1. Open one account in two browser profiles. Add a task in one.
   The other should receive `changed` and fetch the update.
2. Block the socket and repeat. A pending wait returns `200` on change
   or `204` after 25 idle seconds. The server closes sockets after five
   minutes to prompt another session check (`backend/src/sync/live.rs:8-9,98-115,130-149`).
3. Check periodic refresh. The browser schedules checks every minute
   after socket messages and every ten seconds during fallback
   (`src/sync/live.js:8-9,56-89`).

## Tests and measurements

Set `DATABASE_URL` to a disposable PostgreSQL 17 database with permission
to create databases. Run `./scripts/rehearse-item-sync.sh`. This runs
sync tests serially, including ignored tests (`scripts/rehearse-item-sync.sh:1-5`).

For each benchmark, supply a fresh empty account on a loopback server.
Set `YOUDO_BENCH_URL`, `YOUDO_BENCH_ACCOUNT` and a native session token in
`YOUDO_BENCH_TOKEN`. The arguments specify lists and tasks per list.
The script measures 100 edits after 20 warm-ups
(`scripts/item-sync-benchmark.mjs:6-21,79-100`).

```sh
node scripts/item-sync-benchmark.mjs 10 10
node scripts/item-sync-benchmark.mjs 100 100
node scripts/item-sync-benchmark.mjs 1 10000
```

Set `YOUDO_SYNC_METRICS=1` for request counts and duration buckets on
standard error (`backend/src/sync/metrics.rs:21-46,71-82`).
