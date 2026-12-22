# Item Sync

Signed-in clients use Item Sync under `/api/v2`. Guests store data locally.

For existing installations, stop all replicas and back up the database
before upgrading. Startup drops retired documents without converting them.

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
