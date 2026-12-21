# Item Sync

New installations use Item Sync immediately. Signed-in web and iOS clients
use the item API under `/api/v2`. Guest workspaces remain on the device.

## Upgrade

Before starting the new image, back up the database and test the upgrade
on a copy. Have users sync or export outstanding edits from old clients.
The new clients do not read old account caches. Reload open tabs and
update installed apps after the upgrade.

Use the **previous release** for these checks. If the pre-account workspace
has unclaimed data, claim it there first. Check the deployment state.

```sql
SELECT mode FROM sync_deployment;
SELECT storage_version, count(*) FROM account_workspaces GROUP BY storage_version;
```

If the deployment uses documents, block public traffic and convert using
the previous image before upgrading.

```sh
docker compose run --rm app sync maintenance
docker compose run --rm app sync dry-run
docker compose run --rm app sync convert
docker compose run --rm app sync verify
docker compose run --rm app sync rows
```

Stop all old replicas before starting the new image. The startup migration
refuses unclaimed data and populated, unconverted workspaces. It removes
obsolete documents, conversion records and the pre-account table. To roll
back, restore the pre-upgrade backup with the previous image.

## Recovery

After restoring to a different recovery point, block traffic and run these
commands to invalidate old cursors, frozen reads and unfinished uploads.

```sh
docker compose run --rm app sync maintenance
docker compose run --rm app sync reset-generations
docker compose run --rm app sync rows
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
