# Item sync design history

## Summary

The [original design](https://github.com/brporter/youdo/blob/1043460e4b9def2df168663b6bf5a488845397ed/docs/history/item-level-updates.md)
aimed to let users complete one task without transferring every other task.
The browser and iOS now use item sync. Follow the [operations guide](../../deploy/vm/ITEM-SYNC.md)
for upgrades, recovery and measurements.

## Reads

Clients start with `GET /api/v2/snapshot` and fetch later changes through
`/api/v2/changes?cursor=…`. Each shared list has its own read paths under
`/api/v2/shares/{share}` (`backend/src/sync/mod.rs:73-111`).
The server checks each cursor against the user, share and workspace
generation. It saves pages so later edits cannot change a read in progress
(`backend/src/sync/read.rs:36-70,205-247,547-570`).

## Writes

- Create an item with `PUT` and `If-None-Match: *`. Send changed fields
  with `PATCH` and the quoted version in `If-Match`. Only tasks support
  direct deletion (`backend/src/sync/write.rs:247-290`, `backend/src/sync/mod.rs:87-107`).
- Send a UUID in `Idempotency-Key` and the workspace generation in
  `X-YouDo-Generation`. Retry the same request with the same key.
  Changing the body or version can produce `idempotency_mismatch`
  (`backend/src/sync/write.rs:70-126`).
- For a competing edit, open **Data settings**. Export a copy before
  choosing **Use current version**. The browser also offers **Keep my edit**
  for a patch when the remote item still exists (`src/DataDialog.jsx:91-99`).
- Upload large imports in parts of up to 1 MiB, with a 64 MiB total limit.
  The server rejects conflicting records with the same ID during the merge
  (`backend/src/sync/uploads.rs:17-18,57-80,214-250`).

## Completion example

For task `t7` at version 42, send `PATCH /api/v2/tasks/t7` with
`If-Match: "42"` and `{"completedAt":1797175504000}`. Include the session,
account, generation and request key. The example response
identifies the affected task and new version. Reopen with a new request key,
the new version and `{"completedAt":null}` (`tests/fixtures/sync-v2/completion.json:1-11`).

## Migration

The original rollout used a conversion stage. The item-only migration
removed that stage, the old workspace documents and the deployment mode
column (`backend/migrations/0010_item_sync_only.sql:9-13,27`). Current
maintenance commands cannot convert a legacy database.
