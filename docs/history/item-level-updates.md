# Item-level updates and incremental sync for YouDo

> Historical design. Both clients now use item sync. See [testing](../../TESTING.md) for current checks.

## 1. Outcome and scope

A signed-in user has 100 lists and 10,000 tasks. They check one ordinary task on their phone. The phone records the edit durably, updates the screen and sends the task ID, expected version, a unique request ID and the completion time. The server changes one task, records enough information for other devices to find it, and replies with a small acknowledgment. The open browser picks up that task on its next sync. Neither client transfers the other 9,999 tasks for this edit.

Use a partial update (HTTP PATCH) for edits, including completion. Use the same server mutation engine for creates, deletes, reorders and changes involving several records. Keep full reads for account setup, explicit recovery, export and older clients. Preserve offline editing and the ability to move from device-only use to a signed-in account.

### Deliverables

- A versioned API rooted at `/api/v2`, with item preconditions, safe retries, paged initial reads, incremental reads and explicit deletion records.
- PostgreSQL rows for groups, lists and tasks. Ordered steps stay inside their task. Preserve user IDs, record IDs, existing order and unknown compatible fields during migration.
- Durable signed-in caches and queues on both clients. Edits survive termination, temporary network loss, token expiry and a lost HTTP reply.
- Incremental reads and writes for the existing browser collaborator view. An owner always edits through their personal workspace. The recipient sees only the granted list. The iOS app currently has personal workspace sync. Provide a reusable scoped transport and server contract for native collaborators. A new native sharing UI is outside this change.
- Compatibility with existing browser tabs and installed clients, a tested data conversion, a rollback route, measurements and a release checklist. Keep guest data on its device until the existing transfer flow is invoked.

### Decisions and boundaries

1. Serialize commits briefly per owner so every committed change gets a trustworthy position. Check **item versions** for ordinary edits. A different task changing never invalidates the user's edit by itself.
2. Use a **current-state delta**. A pull returns the latest value of each changed record or a deletion marker. Intermediate edits between pulls may be coalesced. This meets the task manager's sync needs without retaining a history of notes and titles.
3. Keep **one durable mutation per user action** by default. Queue multiple actions locally. A repeating completion or a list removal is a single atomic action. Independent actions can succeed or fail individually.
4. The server controls versions, permissions, ordering and referential integrity. The client supplies the user's intent, IDs and local-calendar inputs. Treat times as data, never as a way to choose the winner of concurrent edits.
5. Keep the current polling and foreground triggers for the first release. Push notifications, live sockets, a new identity system and a redesign of the task UI are separate projects.
6. This is a plan for a staged rollout. Suggested page sizes, retention windows and performance budgets below are initial engineering choices. Validate them on real devices and representative staging data before release.

## 2. Read the existing code before changing it

Start from the working tree containing the iOS app, native sessions, account deletion and path-based development routes. Check the latest migration number again when implementation starts. Keep existing unrelated work intact.

| Area | Starting points | Behavior to preserve or replace |
| --- | --- | --- |
| Rust server | [main.rs](../../backend/src/main.rs), [workspace.rs](../../backend/src/workspace.rs) | GET and PUT `/api/workspace`, global `baseRevision`, 1,500,000-byte request limit, legacy claim, validators, response headers, health and readiness |
| Database | [0001](../../backend/migrations/0001_workspace.sql), [0002](../../backend/migrations/0002_accounts.sql), [0003](../../backend/migrations/0003_list_shares.sql), [0004](../../backend/migrations/0004_native_sessions.sql), [0005](../../backend/migrations/0005_account_deletion.sql) | Singleton legacy document, account document, share cleanup trigger, browser and native credentials, deletion receipts |
| Identity | [auth.rs](../../backend/src/auth.rs), [native.rs](../../backend/src/auth/native.rs), [deletion.rs](../../backend/src/auth/deletion.rs) | Account creation initializes a workspace. Browser origin and account checks differ from native bearer authentication. Deletion also handles claimed legacy data. |
| Sharing | [sharing.rs](../../backend/src/sharing.rs), [sharing.jsx](../../src/sharing.jsx) | Catalog, invitation, acceptance, revocation, projected task arrays, hidden recurrence links, owner and recipient permissions |
| Browser persistence | [tasks.js](../../src/tasks.js), [main.jsx](../../src/main.jsx), [sync.js](../../src/sync.js), [useSync.js](../../src/useSync.js) | Synchronous localStorage document, baseline, guest transfer, undo, reconciliation, account switches, 450 ms debounce and 10 s polling |
| Browser paths and editing | [app-path.js](../../src/app-path.js), [panels.jsx](../../src/panels.jsx), [validation.js](../../src/validation.js) | Application path and storage namespace, step editing, import/export, legacy claim, validation |
| iOS | [AccountService.swift](../../ios/YouDo/AccountService.swift), [YouDoApp.swift](../../ios/YouDo/YouDoApp.swift), [GuestStore.swift](../../ios/YouDo/GuestStore.swift) | Full-snapshot read and save, protected SQLite blob, Keychain identity, pendingWorkspace, lifecycle, reminders and cancellation |
| iOS model | [Workspace.swift](../../ios/YouDo/Workspace.swift), [WorkspaceMerge.swift](../../ios/YouDo/WorkspaceMerge.swift), [GuestTransfer.swift](../../ios/YouDo/GuestTransfer.swift) | Calendar math, ordering, legacy three-way merge, deterministic guest copies |
| Product and verification | [DESIGN.md](../../DESIGN.md), [TESTING.md](../../TESTING.md), [iOS plan](ios-app.md), [CI](../../.github/workflows/deploy.yml) | Task behavior, UI language, accessibility, tests, release constraints |

Before coding, capture a baseline trace for initial load, idle poll, completion, reorder, recurrence and collaborator edit. Count encoded request and response bytes, database rows read and written, browser storage calls and SQLite bytes written. Use synthetic data. Record where a large save hits the old limit. The old flow reads the full document, writes the full document when changed, and returns it again on success. Optimizing only the upload leaves two large reads.

## 3. End-to-end behavior

### 3.1 Ordinary completion

~~~mermaid
sequenceDiagram
    actor User
    participant App as iPhone
    participant Local as Local store
    participant API as Rust API
    participant DB as PostgreSQL
    participant Web as Browser
    User->>App: Complete task t7
    App->>Local: Save pending edit and visible task in one transaction
    Local-->>App: Durable
    App-->>User: Show completed task and Undo
    App->>API: PATCH tasks/t7, version 42, mutation M
    API->>DB: Lock owner, check receipt and task version
    API->>DB: Commit task, change index, head 108 and receipt M
    API-->>App: Accepted M, task version 108
    App->>Local: Mark M acknowledged, retain overlay until pull
    App->>API: GET changes after last applied cursor 105
    API-->>App: Changes 106 through 108, including t7
    App->>Local: Apply rows, clear M, advance cursor atomically
    Web->>API: GET changes after 107
    API-->>Web: One changed task, cursor 108
    Web->>Web: Update task in every visible view
~~~

The iPhone may have missed revisions 106 and 107 before sending M. **Never set the local pull cursor from a write response.** Advance it only after incorporating all changes through that boundary. A successful write that is immediately superseded may arrive in a pull as a newer version of the same record. Do not restore the earlier value over it.

### 3.2 Data ownership

~~~mermaid
flowchart LR
    UI[Web or SwiftUI] --> Store[Confirmed records and pending local actions]
    Store --> Worker[One sync worker per account and scope]
    Worker -->|PATCH or command| Auth[Existing account authentication]
    Worker -->|Snapshot or changes| Auth
    Auth --> Access[Resolve owner and enforce share access]
    Access --> Writer[Transactional mutation engine]
    Access --> Reader[Consistent scope reader]
    Writer --> Rows[(Task, list and group rows)]
    Writer --> Changes[(Change indexes and counters)]
    Writer --> Receipts[(Mutation receipts)]
    Reader --> Rows
    Reader --> Changes
    Reader -->|Filtered records| Worker
    Legacy[Legacy workspace and share routes] --> Access
~~~

A **scope** is a personal workspace or one accepted share. A **cursor** bookmarks a successfully applied read in one scope. A **version** identifies the latest change to one item. A **receipt** lets the server recognize an already committed request. An **outbox** is a durable local queue of pending actions. A **tombstone** tells another client a previously visible item has gone away.

## 4. Protocol specification

### 4.1 Common rules

- Build URLs with the existing application prefix. In production use `/api/v2/tasks/t7`. Through the tunnel use `/brporter/api/v2/tasks/t7`. Caddy strips the first segment before Rust routing. The browser Origin is the scheme and host, without the path. Never take an owner or database name from the path prefix.
- All examples below are relative to the application base. Use JSON UTF-8 and camelCase. Preserve existing backup field names. Treat entity IDs as case-sensitive opaque strings. Treat account IDs, share IDs, revisions, positions and versions as decimal strings at the v2 wire boundary. Decode counters as checked signed 64-bit nonnegative values. Positions alone may be negative. Use BigInt or a decimal comparator on web, Int64 on Swift. Never sort numeric strings lexically. Unix milliseconds remain JSON integers.
- Authenticate with the existing browser cookie or native bearer token plus `X-YouDo-Account`. Apply `auth::native::authenticate` to personal and scoped v2 data routes. Preserve cookie-origin checks for browser writes, native rejection of mixed cookie/origin and bearer requests, and the account header check. Keep authenticated responses `Cache-Control: no-store`. Reject redirects on API requests. Keep secrets out of URLs.
- Require `Idempotency-Key` and the latest baseline’s `X-YouDo-Generation` on every v2 write. Generate a fresh random UUID per logical mutation and persist it before transmission. Require a single quoted strong `If-Match` version on single-item edits and deletes. Reject weak tags, wildcard matches, lists of tags and unquoted values. Use the JSON versions inside compound commands where multiple records are involved.
- Require `If-None-Match: *` for PUT creates. A known, previously deleted identity needs an explicit restore action. Never turn an edit of a missing row into a create.
- Reject unknown command fields, duplicate object keys, invalid IDs, extra operations and writes to server-managed metadata. Keep compatible extension fields already stored on an item. A partial update omits unchanged fields. Explicit null clears only nullable fields. Empty string has its existing meaning on due date, selected date, repeat and group ID. Define a typed patch that distinguishes missing, null and value in Rust and Swift.
- Keep the existing 1,500,000-byte limit per normal JSON request. Apply it at the route before parsing. Remove aggregate workspace size checks from v2. Preserve support for a historically valid large single item by testing maximum encoded sizes including wrappers. Use the staged upload path in section 8 when a valid action exceeds the transport limit. Reject an individual record over the supported record limit with a specific error. Never silently truncate notes or steps.

### 4.2 Routes

| Method and path | Request | Result |
| --- | --- | --- |
| GET `/api/v2/snapshot` | No cursor | First page of current groups, lists and tasks |
| GET `/api/v2/changes?cursor=…` | Last applied opaque cursor | Latest visible changes since that cursor, including removals, or empty result |
| GET `/api/v2/pages/{pageToken}` | Short-lived random token from previous page | Next frozen page. Tokens are bound to the authenticated actor and scope. Redact them from logs. |
| GET `/api/v2/{collection}/{id}` | One ID | Current item envelope and ETag for conflict details |
| PUT `/api/v2/{collection}/{id}` | New record plus optional insertion anchor | 201 and acknowledgment |
| PATCH `/api/v2/{collection}/{id}` | Changed fields, expected version in header | 200 and acknowledgment |
| DELETE `/api/v2/tasks/{id}` | Expected version in header | 200 and deletion acknowledgment |
| POST `/api/v2/commands` | One typed compound action | 200 and acknowledgment |
| POST `/api/v2/uploads`, PUT `/api/v2/uploads/{id}/parts/{n}`, POST `/api/v2/uploads/{id}/commit` | Large imports and oversized transactions | Staged metadata, part acknowledgment, final atomic commit |
| GET `/api/v2/shares` | Conditional catalog fetch | Visible invitations and accepted shares, or 304 |
| `/api/v2/shares/{shareId}/…` | Scoped snapshot, changes, pages, task reads, creates, edits, deletes and allowed commands | Same wire shapes filtered to the granted list |

`collection` is exactly `tasks`, `lists` or `groups`. Register explicit Axum routes to avoid generic matches swallowing `shares`, `pages` or `uploads`. Register the owner-only claim route from section 13.1. Use the existing invitation, acceptance and revocation routes for the browser during transition. Move their database code to the normalized service. Keep account deletion and sign-in endpoints separate. Define method-specific allowed operations. Lists and groups require explicit removal commands with a policy for their children.

### 4.3 Exact example for one task

Assume a browser with account 17, task t7 at version 42 and a personal cursor covering revision 105. The user finishes a non-repeating task. The server's current head is already 107 because unrelated changes arrived from another device.

~~~http
PATCH /api/v2/tasks/t7 HTTP/1.1
Host: getyoudo.com
Origin: https://getyoudo.com
Cookie: __Host-youdo-session=<session>
X-YouDo-Account: 17
X-YouDo-Generation: 0619fc95-e7dc-4353-b69d-8ffdf2e1a77a
Idempotency-Key: 18cdb7dc-6148-48aa-adb1-35a22f2f6e50
If-Match: "42"
Content-Type: application/json

{"completedAt":1797175504000}
~~~

For the native client, substitute `Authorization: Bearer <credential>` for the Cookie and omit Origin. The server validates the existing task, changes only the completion timestamp, increments the head once and stamps the task with version 108. An ordinary reopen sets `completedAt` to null. A linked occurrence must use the compound command.

~~~http
HTTP/1.1 200 OK
Content-Type: application/json
Cache-Control: no-store
ETag: "108"

{
  "mutationId":"18cdb7dc-6148-48aa-adb1-35a22f2f6e50",
  "committedThrough":"108",
  "affected":[{"kind":"task","id":"t7","version":"108","deleted":false}]
}
~~~

`committedThrough` is the revision in the write's scope. The pull cursor is an opaque string returned only by the read protocol. Acknowledgments contain metadata only. For a large operation, return the primary records and `affectedCount` with `moreAffected:true` instead of enumerating thousands of children. A duplicate successful request returns the same status, body and ETag after reauthorization. A no-op with a matching precondition returns the current version and head, stores the receipt, and emits no change.

### 4.4 Read envelope

Use the same envelope for initial reads and deltas. This pull from 105 includes an Inbox deletion, a group rename and the Inbox completion. Cursors below are illustrative opaque values.

~~~json
{
  "mode":"changes",
  "generation":"0619fc95-e7dc-4353-b69d-8ffdf2e1a77a",
  "scope":{"type":"personal"},
  "readId":"675f88da-02c8-483e-a97a-678ddfc15425",
  "pageIndex":0,
  "metadata":[
    {"kind":"order","collection":"tasks","scopeId":"inbox","section":"open","version":"108"},
    {"kind":"order","collection":"tasks","scopeId":"inbox","section":"done","version":"108"}
  ],
  "through":"108",
  "changes":[
    {"kind":"task","id":"t4","version":"106","deleted":true},
    {"kind":"group","id":"g2","version":"107","deleted":false,"position":"1024",
     "value":{"id":"g2","name":"Errands"}},
    {"kind":"task","id":"t7","version":"108","deleted":false,"position":"4096",
     "value":{"id":"t7","title":"Buy coffee","listId":"inbox","due":"","selectedDate":"",
              "repeat":"","priority":false,"notes":"","steps":[],"reminder":null,
              "reminderDelivered":false,"completedAt":1797175504000}}
  ],
  "nextPage":null,
  "cursor":"opaque-cursor-through-108"
}
~~~

- `value` is a whole changed **item**. First version of incremental reads can return all fields of that item. A large notes field affects only reads of the changed task. A PATCH never echoes unchanged notes. A tombstone omits content and position. A snapshot only includes live items.
- `metadata` is an array of tagged entries. Examples include `{"kind":"order","collection":"tasks","scopeId":"work","section":"open","version":"108"}` and `{"kind":"content","listId":"work","version":"108"}`. Use `done` for the other task section, `all` for groups and lists. Group order has empty scope ID and list order has its group ID or empty string. Use `inbox` for Inbox tasks. Read changed counters via indexes on owner and version. Missing entries on a delta mean unchanged. On snapshots start from zero. Discard a container’s counters on deletion. For shares include only that list’s task orders and a projected `{"kind":"listInfo","id":"work","name":"Work","sort":"manual","version":"84"}` when needed.
- A partial page has a `nextPage` and null `cursor`. Only the final page carries the cursor covering the complete result. All pages share one mode, scope, generation and upper bound. The no-change response is 200, empty changes, current cursor and no page token.
- A server may return a newer snapshot boundary for a retry of the first page. Discard unfinished staging rows for the old traversal. Never combine pages from separate traversals.
- Avoid surprising order dependencies within a page. Stage all pages, then apply deletes and upserts to a candidate view before checking links. An item can refer to a list on a later page.

### 4.5 Error contract

Use stable codes, with optional field name, kind, ID, current visible item/version and retry information. A client controls the human-facing message. A stale edit receives the following error.

~~~json
{"error":{"code":"version_conflict","kind":"task","id":"t7","currentVersion":"108"}}
~~~

| HTTP status | Code and required behavior |
| --- | --- |
| 400 | `invalid_request`, `invalid_cursor` or `invalid_precondition`. Preserve the edit for diagnosis. Never spin on malformed data. |
| 401 | `session_expired`. Stop the worker. Reauthenticate the same account before resuming its queue. |
| 403 | `forbidden`. Stop unauthorized operations and check account, route and auth mode. |
| 404 | `unavailable`. Conceal inaccessible records and revoked shares. Refresh catalog before showing a share error. |
| 409 | `structural_conflict`, `already_exists`, `idempotency_mismatch` or legacy revision conflict. Handle the specific code. Never reissue an altered request under a used key. |
| 410 | `cursor_expired`, `generation_changed`, `page_expired` or `upload_expired`. Recover as specified below. |
| 412 | `version_conflict` or `deleted` for an authorized known item. Pull and rebase. Redact all fields outside the caller's scope. |
| 413 | `request_too_large` or `record_too_large`. Split independent work, stage a large import, or offer correction/export of the affected item. |
| 422 | `invalid_record`, `invalid_reference`, `invalid_recurrence`. Pin the error to the affected editor or queue entry. |
| 428 | `precondition_required`. Treat as a client bug. |
| 429, 5xx or connection loss | Honor Retry-After when supplied. Otherwise retry the exact request with jittered backoff. Treat a missing response as an unknown outcome. |

## 5. PostgreSQL design

Add new SQLx migrations after `0005_account_deletion.sql`. Never edit an applied migration. Use one additive migration for the new structures, a later one for switching writers, and a separate cleanup release. Keep the old document column until cutover is verified. The names below form the proposed repository contract.

### 5.1 Canonical tables

Use one owner ID on every record key. Account A and account B may both have a task named t7. A task and a list may also share an ID. Match the existing ASCII identifier rule and use deterministic text collation for tie-breaking.

| Table | Key and columns | Indexes and constraints |
| --- | --- | --- |
| `account_workspaces` | Preserve `account_id` and bigint `revision`. Add `storage_version`, random `generation`, `floor_revision` and `group_order_version`. | Primary key on account. The row is the lock and head. Keep the existing account deletion cascade. After cutover the document is retired. |
| `workspace_groups` | PK `(owner_id,id)`, bigint `version,position`, JSONB `value` | FK owner to workspace with cascade. Unique deferrable `(owner_id,position)`. |
| `workspace_lists` | Same base fields, nullable `group_id`, bigint `content_version`, random `incarnation` | FK `(owner_id,group_id)` to groups. Index group membership. Unique deferrable global position per owner. |
| `workspace_tasks` | Same base fields, nullable `list_id`, nullable `successor_id`, Boolean `completed` | FK `(owner_id,list_id)` to lists. Index `(owner_id,list_id,completed,position)` and `(owner_id,successor_id)`. Unique deferrable global position per owner. |
| `workspace_changes` | PK `(owner_id,kind,id)`, bigint `revision`, Boolean `deleted`, timestamp `changed_at` | Index `(owner_id,revision,kind,id)`. One latest pointer or tombstone per record. No copies of the content. |
| `list_changes` | PK `(owner_id,list_id,task_id)`, bigint `revision`, Boolean `removed`, timestamp | Composite list FK with cascade. Index `(owner_id,list_id,revision,task_id)`. Covers membership exits and visible changes for recipients. |
| `order_scopes` | PK `(owner_id,kind,scope_id,section)`, bigint `version` | Current ordering precondition for a logical section, including Inbox and ungrouped lists. Missing row means version zero. |
| `mutation_receipts` | PK `(actor_id,mutation_id)`, `owner_id`, nullable `share_id`, request hash, scope generation, status, compact response JSON, created time | Cascade on actor, owner and applicable share deletion. Limit each receipt to bounded metadata. |
| `sync_reads` and `sync_pages` | Random read ID, actor, owner, optional share, generation, boundary, expiry, page number, random page token hash, payload | Unique token hash, expiry index, cascade pages when read or account is removed. Store only frozen responses that require pagination. |
| `sync_uploads` and `sync_upload_parts` | Actor, owner, generation, operation, manifest hash, part count, byte total, expiry, numbered parts and digests | Unique upload plus part number. Cascade on account deletion. Index expiry. Stage independently of visible rows. |

### 5.1.1 Constraints and retention

- Use existing bigint account keys. For server-assigned UUIDs use PostgreSQL’s UUID generator. Store timestamps as timestamptz. Enforce nonnegative revisions and fixed sets of kinds and section names. Add a constraint to ensure each JSONB value is an object with the same string ID as the row key.
- Store the **original per-item JSON** in `value`. Preserve unknown members. Use stored generated columns or write-time checks to keep `group_id = NULLIF(value->>'groupId','')`, `list_id = NULLIF(value->>'listId','inbox')`, successor and completion metadata in agreement with it. Treat JSON null and absent optional timestamps consistently. Keep empty strings and Inbox on the wire. Use deferred parent constraints so a transaction can move children before removing parents. Keep parent deletion restrictive until all children have an explicit outcome.
- A historical successor can be missing or moved to a different list. Current validation permits this. Index the link and preserve it. Avoid a mandatory successor FK that would reject old data. Newly generated links must point to an open, distinct task created by that command. Imported links receive the existing workspace checks. Group, list and task order are independent.
- Add `list_shares(owner_id,list_id)` FK to lists with cascade only **after** every document is converted and existing shares have been checked. Index that pair. Keep invitation tokens, expiry, unique constraints and recipient indexes. List deletion must also clear the list change index and order metadata. Remove the old document trigger at cutover.
- A live item stores the owner revision of its last change. `content_version` on a list is the most recent revision affecting its metadata, tasks or visible membership. Use it for destructive list preconditions and share pull boundaries. Keep it separate from the list's own editable version so a title change and an unrelated task edit can both succeed. Include current list content versions as small metadata updates on owner reads. Do the same for order counters. Send metadata changed after the requested revision, including scopes that became empty. Clear metadata for deleted containers on the client.
- Reuse the existing owner revision as the per-list sequence with gaps. Readers see only their list’s eligible rows and the last change to that list. As with the current protocol a gap can indicate other activity. Keep owner-wide counts, identifiers of private tasks, private list metadata and receipt contents out of share responses. If hiding even gaps becomes a requirement, introduce independent list counters before freezing the protocol.
- Add a cursor floor per list as well as per owner. Retain tombstones for at least 90 days initially. Advance the corresponding floor and remove expired change entries atomically under the owner lock. An older cursor must rebootstrap. Keep a compact identity registry for deleted records after pruning if IDs remain reserved. For example `retired_items(owner_id,kind,id,last_version)` with account cascade. Reuse only via explicit owner restore with a matching tombstone version. A fresh version always comes from the current head. A restored list gets a fresh incarnation and no previous shares.
- All transient reads, uploads and receipts must be covered by account erasure. Start with 15-minute read expiry, 24-hour unfinished uploads and compact receipts kept for account lifetime. Use per-actor storage quotas and bounded background cleanup in the Rust service, including on startup. Multiple replicas claim cleanup batches with database locks. No machine-specific scheduled job. Measure receipt growth. Shortening retention later requires an explicit maximum retry age plus a reconciliation protocol for older queues.

### 5.2 Write transaction

Implement one repository function for every writer, including compatibility routes, guest transfers and shared collaborators. The receipt and generation header steps in this pseudocode apply to v2. Keep v1 preconditions as specified in section 12.3. Use a stable lock order. Never hold the database transaction during HTTP calls, mail delivery or user interaction.

~~~text
authenticate request, parse bounded body, check path/header syntax
derive actor and candidate owner from the session or accepted grant
BEGIN
  lock account_workspaces row for owner FOR UPDATE
  if shared, re-read and lock grant for actor, owner and list
  verify scope and generation, then look up actor + idempotency key
  if matching receipt exists, return its result without another edit
  if key was used with different request data, fail with 409
  load only touched rows, parent rows, neighboring slots and affected links
  verify all expected versions and caller permissions
  derive resulting records, validate final relationships and command semantics
  if changed, increment owner head once with UPDATE ... RETURNING
  persist changed rows and matching latest-change entries at that revision
  update affected list versions, list indexes and order versions
  store receipt in this same transaction
COMMIT
return acknowledgment
~~~

- Use READ COMMITTED plus the owner lock for writers. Re-check the share after acquiring that lock. Keep grants, revocation, claim, old PUT and destructive commands in a consistent lock order. For cross-account operations lock owners in increasing numeric ID order. Deletion must coordinate with in-flight changes and account FK locks. Handle deadlock or serialization errors by rolling back and retrying the entire transaction with a bounded retry count.
- Fingerprint method, logical resource path including scope, actor, relevant version headers, exact body and operation type. Use SHA-256 on a length-prefixed sequence of these fields. Require byte-identical retries and persist those bytes in the outbox, subject to the claim exception in section 13.1. Never include bearer secrets in the hash or receipt. Retry exact committed requests before evaluating stale item preconditions. A unique-key race rolls back the losing transaction, then reads and compares the committed receipt.
- Authorize before returning any receipt or conflict information. If access was revoked, deny even a duplicate. A receipt carries the original success metadata, never a task title or the latest record. A duplicate after a later edit cannot overwrite it.
- Normalize JSON patches with explicit allowed fields. Lock item rows in a deterministic kind/ID order where needed. Use SQL parameters and conditional predicates on owner, ID and version. Restrict raw SQL updates to the repository. For ordinary writes there must be no query over every task and no legacy document read or rewrite.
- If a task leaves a list, write a removal in the old list index and an upsert in the new one. If a successor enters, leaves or disappears, use the predecessor index to invalidate affected projections even if the predecessor's own JSON did not change. Stamp any resulting projected change with a fresh version and include the appropriate update in owner deltas. Cover dangling links becoming visible on restore.
- Use database uniqueness and the commit lock to prevent two creators claiming an ID. Return generic conflicts for IDs already used outside a share. Never echo private record contents. Audit every return before commit for rollback safety.

## 6. Read algorithm, pagination and consistency

### 6.1 Cursor semantics

Define a versioned opaque cursor containing the scope type, the authenticated account, grant ID when applicable, generation and last applied boundary. Encode a strict, size-bounded structure as base64url. Treat every field as untrusted. Derive authorization from the authenticated request, compare scope and generation, and reject invalid counters. A cursor grants no read access. Use unsigned cursors initially. Every read must be independently authorized and every valid position in the allowed window must be safe to request.

- For an owner, the generation is the workspace generation and the high-water mark is its revision.
- For a recipient, bind the cursor to the actor, grant, current list incarnation and workspace generation. Use list content version as the upper bound. Reject cursors from a different grant even if they refer to the same list.
- If a generation differs, the cursor precedes the retained floor, or its revision exceeds the current head, return 410. This covers cleanup and rollback. An absent initial cursor means the client must request a snapshot. An empty workspace can have a nonzero revision.
- A restored database can have a matching head but different data. The disaster recovery runbook must rotate affected generations, invalidate frozen pages and require fresh baselines before accepting writes. Include the generation from the last read in all v2 mutations via `X-YouDo-Generation`. Reject mismatches before executing or replaying an operation. After a reset, reconcile old pending actions against the restored records and require explicit confirmation for uncertain destructive operations.

### 6.2 Consistent read

1. Start a PostgreSQL REPEATABLE READ transaction before reading the grant, counters and rows. Set a statement timeout and a total response construction budget. For an ordinary pull, query only the appropriate head. If unchanged, return the same cursor without scanning content.
2. Capture high-water H. Select change rows with revision greater than the cursor and at most H using the covering index. Order by revision, kind and ID. Join each batch of IDs to the matching canonical table by owner and ID, using at most one query per kind per batch. Include tombstones. For snapshots scan live rows by kind, position and ID. Explicitly order every SQL result.
3. For shares use only the list change index. Read live tasks constrained to that owner and list. Project hidden links on the server. Include visible list name, sort and ordering metadata for snapshots and subsequent relevant changes. A move out or deletion yields only a removal ID. Never return an item that moved to a private list. Check the grant on every request including later pages.
4. Package record envelopes and metadata. Use a maximum of 250 records or 256 KiB of encoded JSON per page, whichever comes first. Permit one historically valid larger record in a page by itself, with a hard response limit that accommodates its envelope. Metadata is paged too. Bound process memory by streaming database batches into page-sized buffers. Do not collect a whole workspace solely to split it afterwards.
5. If one page suffices, commit the read and send it. For multiple pages, materialize a short-lived frozen result under the same snapshot. Persist the pending pages, random traversal ID, generation, H, mode, scope, expiry and final cursor. Create all page records in one transaction. Only expose the first page once persistence succeeds. A page token references exactly one page. Store token digests and provide a stable next token for replays, e.g. store the next token within the protected previous page response. A failed creation must release all staging rows. Read requests never hold a transaction open across HTTP calls.
6. A page retry must return identical data. Bind page reads to the same account, scope, generation and active grant. For a share, invalidate a frozen result if its list content version has changed, including a task moving out. Return 410 and restart the original pull. On revocation return 404 and purge the recipient cache. Rate-limit traversals and cap total frozen data per actor. Prefer dropping older expired results over rejecting an active user. Measure how often shared reads restart under load.
7. On the client persist pages under a staging generation, outside the visible cache. Verify the page sequence and upper bound and validate the final candidate. Install the result and cursor in one local commit. A crash before installation leaves the old cursor intact. A snapshot replaces confirmed data only. Preserve the pending outbox and reapply it. A delta deletes or replaces just its listed rows.
8. Schedule another pull after installing a multi-page result to catch writes above H. If a record changed at revisions 106 and 108, a pull from 105 may contain only its value at 108. A pull whose snapshot ended at 107 sees its earlier value and receives the later update next time. Test both.

**Why freeze multiple pages?** A query such as `WHERE version > cursor ORDER BY version LIMIT 100` can split a list deletion or skip a row that moved while pages were fetched. Staging a consistent result costs temporary space during initial sync or large catch-up. Ordinary single-item pulls incur no page writes.

### 6.3 Share catalog and permission changes

- Compute a stable ETag over the sorted authorized catalog on each poll. Include visible list names, sort settings, grants and currently valid pending invitations. Exclude expired invitations before hashing. Query indexed grants and list rows only. Return 304 when If-None-Match matches. A task completion must leave this tag unchanged. Never include task bodies.
- On disconnect retain owner edits locally. For a revoked shared list stop polling, disable pending writes immediately and remove its data, cached pages, thumbnails if added later, selection state and reminders. Do not copy revoked list contents to another account or guest workspace. A new acceptance produces a new scope and snapshot.
- Preserve the existing behavior for invitation links, token redemption, owner-only permissions and email delivery failures. Revalidate acceptance and revocation under lock. Do not keep a database lock open while waiting for an external provider in new sync code. Treat any refactor to the existing mail delivery transaction as a separate change with its own delivery tests.

## 7. Mutation rules and side effects

### 7.1 Common record operations

| Action | Client sends | Server checks and records |
| --- | --- | --- |
| Create group | New ID, name and optional insertion anchor | ID availability, valid name, position and changed group order |
| Create list | New ID, name, group ID, sort, anchor | Reserved IDs, group ownership, list order, incarnation and content version |
| Create task | New ID and validated task including steps | List membership, no fabricated successor, new position, item and affected list changes |
| Edit task | Only changed scalar fields and, if edited, the task’s ordered steps | Existing validator on the resulting task, valid parent, permission, expected version |
| Move task | PATCH containing `listId`, with expected task version | Owner-only, valid target or Inbox. Mark source and destination, update section versions and links. |
| Change list group or sort | PATCH `groupId` or `sort` | Owner-only, parent exists, group and order metadata change as applicable. Derived display order does not rewrite tasks. |
| Complete or reopen ordinary task | PATCH `completedAt` with integer or null | Expected version, current state and recurrence constraints. Keep manual position, change section counters, cancel or recalculate reminders on clients. |
| Delete task | DELETE with matching version | Remove only that task. Record owner and list tombstones. Preserve existing recurrence restrictions on its predecessor. |
| Change a reminder | PATCH related reminder fields together | Validate timestamp and flag combinations. A notification delivery update must leave concurrent title/notes edits intact. |
| Edit checklist | PATCH ordered `steps` array of that task | Unique step IDs, valid titles and flags. Preserve unknown fields of retained steps. Three-way merge independent step changes if stale. |

Define the create body as `{"value":{...},"afterId":"optional-existing-id"}`. An omitted anchor appends. An explicit null inserts at the beginning. Validate the path ID matches the record ID. The server picks a new position at commit. Reject an absent requested anchor with a structural conflict. A recipient can name only a visible anchor. Use only record IDs and kind-specific endpoints. The API never accepts arbitrary JSON paths or SQL fields.

Preserve all scalar validations in `backend/src/workspace.rs`, `src/validation.js` and `Workspace.validated()`. Extract Rust validators shared by v1 document imports and v2 individual records. Resolve parents by indexed lookups instead of constructing a temporary account document. Cover the following rules in fixtures.

- Valid IDs use 1–80 ASCII letters, digits, underscores or hyphens. Task IDs are unique per owner, step IDs per task. A list cannot take `today`, `inbox`, `upcoming`, `priority`, `completed` or `search`.
- Accepted sorts are manual, date, priority and title. Names and titles must contain visible text by the existing whitespace rules. Notes may be empty. Preserve Unicode.
- Due dates and selected dates are local YYYY-MM-DD strings or empty. A reminder and completion time are optional integer milliseconds in the supported date range. Repeat is empty, daily, weekdays, weekly or monthly. A repeating task has a due date. An anchor day is 1 through 31.
- Preserve omitted optional fields when untouched. Treat omitted and null optional values equivalently for three-way comparisons where current validators do. Reject null for mandatory flags. The updates to `successorId` are restricted to recurrence operations, validated import and compatibility adapters.

### 7.2 Repeating completion

Use `POST /api/v2/commands`. All examples of commands require the same account, generation and idempotency headers as PATCH.

~~~json
{
  "type":"completeRecurring",
  "taskId":"t7",
  "expectedVersion":"42",
  "completedAt":1797175504000,
  "timeZone":"America/Chicago",
  "successorId":"t8"
}
~~~

1. Allocate t8 once when creating the offline action. Capture the completion instant and the device’s IANA time zone. Store both even if the user travels before reconnecting. Render the provisional successor using the existing client calendar logic.
2. Lock and validate the original. It must be open, repeating, dated and accessible in this scope. Check t8 is available and valid. If an identical request committed earlier return its receipt. A separate competing completion with a different key must fail its version check before inserting another successor.
3. Derive the completion's local day using the supplied zone. Use a time-zone-aware Rust implementation with pinned data and matching fixtures. The next due date is strictly after both the old due date and local completion day. Daily increments one day, weekdays skip Saturday and Sunday, weekly uses the next whole seven-day interval from the original date. Monthly preserves the anchor day and clamps it to the month's last valid day. Test Jan 31, leap years, late completion and the last representable day. For the boundary where no successor date can be represented, preserve the existing completion-only behavior and acknowledge that no successor was created.
4. Copy the title, list, notes, priority, recurrence, anchor and ordered step titles and IDs. Reset step completion, selected date, completion, reminder delivery, dismissal and successor link. Shift the reminder by the calendar day difference in the captured zone. Specify in fixtures how a skipped hour advances to the next valid corresponding local time and how a repeated hour selects the earlier instant. Test those rules on all platforms. The server result is canonical.
5. Place the successor immediately after the original in the global task sequence. Set original completion and successor ID. Write both rows, counters, change entries and one receipt atomically. Return both IDs and versions. Reconcile any difference between the provisional and canonical due dates before scheduling the next reminder.
6. If another device already won, pull the winning successor. Remove the losing provisional successor only if it has no further local edits. Preserve edits to the losing successor in a conflict draft. Never silently publish two copies or discard notes.

### 7.3 Undo and reopen

~~~json
{
  "type":"reopenRecurring",
  "taskId":"t7",
  "expectedVersion":"108",
  "successorId":"t8",
  "expectedSuccessorVersion":"108"
}
~~~

- The client names the successor in the existing confirmation UI. The server verifies the original still points to that successor, both versions match, the successor remains open, and the caller can change both. Clear the original completion and link, delete the successor, record the deletion, and commit once. Return 409 if the occurrence is no longer the latest. A recipient cannot reopen a task whose successor is hidden.
- Undo of an untransmitted action may cancel its local effect and remove its queue entry in one transaction if there are no dependent edits. If sent or acknowledged, queue a compensating operation. Wait for the first operation’s outcome and use confirmed versions. A lost completion reply followed by Undo must resolve in this order.
- Store undo as affected identities, prior field values and positions, plus dependency versions. Applying a whole cached workspace for Undo could erase unrelated incoming edits. A task restore requires the known deletion version, the prior record and a valid destination. Restore a deleted list and its task membership atomically from the client’s retained undo data. Previous grants stay revoked. Never grant access as a side effect of undo.
- For an undo that would overwrite newer edits, pause and show the changed item. For an ordinary completed task with a dangling successor, preserve the existing refusal to reopen an older recurrence. Include the hidden-successor case in both owner and collaborator tests.

### 7.4 Ordering and moves

The existing flat arrays are significant even when a view filters them. In particular, `reorderListTask` moves matching tasks among their current slots while preserving unrelated tasks and the opposite completion section. A per-list array appended in arbitrary order will change smart views and exports.

- On migration assign positions 1024, 2048, 3072 and so on independently to each of the three existing arrays. Use signed 64-bit positions and a checked midpoint for inserting into a gap. Clients sort by position then ID. Preserve the exact array order in exports. On creation at the front or end allocate a new slot with space. If a gap or integer range is exhausted, renumber a bounded window under the owner lock, widening it only when necessary. Record each actual position change. A rare full rebalance must be measurable and covered by the paged read protocol.
- Reordering is an intentional operation, e.g. `{"type":"moveBefore","kind":"task","id":"t7","beforeId":"t3","expectedVersion":"42","orderVersion":"61","listId":"work","section":"open"}`. A null target means end of section. For groups scope is all groups. For lists scope is the group, including the empty group. Tasks require manual sort, same home list and matching completion section. Use section versions for reorders, independent of note and title edits. A membership, completion or order change bumps the affected sections. Order versions are returned with snapshots and deltas.
- The client sends a target neighbor, never a numeric array index. Translate drop-after and keyboard moves to the intended neighbor using the local section after removing the dragged item. Lock affected slots and rotate the IDs among the same positions between source and destination. Use deferrable unique constraints. Record only rows that moved, with one revision. For long-distance moves this can involve many items. Normal task completion never reorders an entire section.
- A list’s sort setting changes rendering only. Keep task positions for switching back to manual. Keep existing behavior for moving between lists and ungrouping. Prevent a stale reorder from moving an item to another list or resurrecting a deleted one. If the context changed while offline, re-evaluate the anchor and ask for a new position when ambiguous.
- Fixture: `[A1,B1,A2,A-done,A3]` moved A3 before A1 must become `[A3,B1,A1,A-done,A2]`. Verify on web, iOS and an old-client export.

### 7.5 Removing lists and groups

~~~json
{
  "type":"removeList",
  "listId":"work",
  "expectedVersion":"84",
  "expectedContentVersion":"107",
  "disposition":"move",
  "destinationId":"inbox"
}
~~~

- Use `disposition:"delete"` with no destination only after confirmation. A move requires an existing destination owned by the caller, different from the source. Include the list version and content version the user confirmed. Reject a changed list before processing, especially a collaborator’s new task. Show updated counts and ask again. Reject deleting built-in views.
- Perform set-based updates or deletes for members, then clean up grants and the list, update related projections and section versions, write changes and commit once. A caller cannot delete another owner's task by passing its ID. The entire operation must roll back if one constraint fails. Large affected sets are delivered in paged deltas.
- Removing a group means ungrouping its current lists and deleting the group. Require the group's version and its current member order version. Preserve list order and task data. If memberships changed, reload the group before another destructive decision.
- Ensure list deletion removes pending invitations and accepted grants on every code path, including legacy PUT, bulk import where applicable and account deletion. A subsequently restored list with the same ID starts with no shares.

## 8. Bulk operations, legacy data and exceptional sizes

### 8.1 Import contract

Preserve the existing JSON backup shape `{tasks,lists,groups}`. Exclude server metadata, session data, cursors, receipts and outbox internals. Export the user's locally visible state, including pending edits where safe. Keep unresolved alternatives available separately before destructive resolution.

1. Parse, validate and preview the entire input before writing. For signed-in backup import keep the current merge semantics. Identical records are skipped. Conflicting IDs surface an error unless the caller is the guest-transfer flow, which already creates copies. Avoid replacing existing server content by default.
2. Build a stable transfer manifest with a unique transfer ID, expected workspace head, generation, ordered counts of records, hashes of the encoded parts and operation type. Persist the mapping from incoming IDs to destination IDs before upload. Preserve group references, task home lists, recurrence chains and order. Reuse mappings after restart. Copy conflicting chains together as `mergeGuestWorkspace` and `addingGuestWorkspace` do today.
3. Small independent creates can use normal PUT requests when partial visibility is acceptable. Guest transfers, backup import and compound undo that promise one visible operation must use staged commit. Use one part even for small transfers. Never emulate atomic import by committing part 1 before part 2 has been validated.
4. Start an upload with the manifest. Each part is an indexed chunk of the UTF-8 encoded transaction, carried as raw bytes with its digest. Limit each chunk to 1 MiB. Split at arbitrary byte offsets and reassemble before JSON decoding. An exact part retry is safe. A mismatched second part at that index returns 409. Constrain outstanding uploads by actor, count, total bytes and lifetime. Start with 64 MiB per import, measured separately from the size of an existing workspace. Reject oversized manifests before reading parts. Stream large inputs through bounded staging and validate against realistic memory limits.
5. On commit authenticate, verify every byte count and digest, parse and validate all references, recheck the expected head under lock, and apply the entire change as a single owner revision. A changed head requires re-planning against fresh data. Preserve staged parts for retry until expiry. Never allow an arbitrary uploaded document to bypass item preconditions, hidden-share rules or owner checks. Restrict initial bulk operations to owners. For a permitted oversized collaborator operation return a clear per-item size error. Keep the local draft available while the user shortens it.
6. Store the final receipt before deleting staged parts. Final commit retries must locate the receipt even if the upload rows are gone. For expired staging, regenerate the upload from the preserved source, first resolving any uncertain final commit. Acknowledge transfer completion only after a pull proves the committed revision is incorporated. Clear just the guest source version transferred. Preserve new guest edits made after capture.
7. A historical oversized workspace already on the server must remain readable through paged snapshots even if it exceeds a new import quota. Provide a recovery export for unusually large unsynced local data. Only require partitioning imports at the documented bulk limit. Test import, edit and a second-device read of a workspace larger than 1.5 MB.

### 8.2 Existing one-time claim

Keep the constant-time key check and one-owner semantics of `/api/workspace/claim`. Lock the unclaimed singleton and destination workspace in the documented transaction order. Require the existing revision-zero condition and also verify there are no destination records. A populated revision-zero account must never be overwritten. Validate the legacy document. Convert its contents to rows and record changes before setting `claimed_by` in the same transaction. On failure ensure another eligible claim can proceed. Preserve the response for old callers. New callers can use a v2 claim action with a small acknowledgment and pull. Avoid persisting the access key in receipts, logs or the queue. Preserve the deletion cleanup of the claimed singleton.

## 9. One sync algorithm for both clients

Implement equivalent state machines in JavaScript and Swift. Share examples and expected transitions as JSON fixtures. Avoid two subtly different conflict policies. Local changes must survive a killed tab or app, a response lost after commit, an expired login and a failed second page.

### 9.1 Durable state

Partition by deployment origin including base path, authenticated account, and scope (personal or specific grant). Use a session epoch in memory to invalidate outstanding work. Persist these logical records in each platform's store.

| Record | Minimum fields and invariant |
| --- | --- |
| Baseline | Generation, opaque cursor, numeric through, active dataset ID, schema version and local commit number. A cursor describes exactly the confirmed rows in this dataset. |
| Entity | Dataset, kind, ID, server version, signed position and complete value. Keep confirmed data separate from optimistic edits. Index parent, section and position for affected views. |
| Metadata | Keys from `metadata` in section 4. Include share catalog validator and scope mapping separately. |
| Action | Local sequence, UUID, scope, intent, affected IDs, dependency IDs, original versions and original values needed for conflict checks, desired fields, status, created time, attempts, next retry, last safe error code. Save generated IDs, clock and time zone once. |
| Frozen request | Action ID, method, route relative to scope, exact body bytes, preconditions, generation and fingerprint. No credentials. Immutable from first dispatch. |
| Receipt | Action ID, through, affected IDs and versions, truncation marker. Keep until incorporated. |
| Staging | Traversal or transfer ID, generation, next page, boundary, parts, verification state and expiry. Never render partially installed data. |
| Conflict | Action ID, relevant original, local and latest remote values, remote version and reason. Retain through restart until resolved or access is lost. |

The visible model is the confirmed state plus pending actions in sequence. Use an index from record key to pending action IDs. Recompute only the affected records and view indexes after each local commit. Do not copy a 10,000-task baseline per pending action. A large destructive command may need a separate set of affected records for Undo. Keep such sets bounded by the affected collection and persist them separately.

~~~mermaid
stateDiagram-v2
    [*] --> Queued: local transaction committed
    Queued --> Frozen: dependencies resolved
    Frozen --> Frozen: timeout or temporary failure
    Frozen --> Accepted: matching receipt
    Accepted --> Applied: pull covers receipt
    Applied --> [*]
    Frozen --> Review: failed precondition
    Queued --> Review: changed dependency
    Review --> Queued: replacement intent with new UUID
    Review --> [*]: choose current server value
    Frozen --> Paused: authentication required
    Paused --> Frozen: same account resumes
~~~

### 9.2 Queue and pull loop

1. Capture user intent at the command boundary before changing the rendered model. In one local transaction read the affected rows and pending tails, append the action and dependency edges, and advance the local commit number. Render immediately as pending or after local commit. If persistence fails, preserve the draft, undo the tentative projection and make the error visible. A successful click cannot depend on a later debounce timer to save it.
2. Give each operation dependencies on the preceding actions for every touched item, required parent, generated successor and relevant order section. A create followed by an offline edit must use the version eventually assigned to the create. A move to a new list waits for that list. A task edit in a list pending deletion cannot bypass the deletion. Order by local sequence and never form cycles. First release can keep all actions separate. Coalesce typing only in a draft or before dispatch of an independent unsent scalar patch with the same baseline. Keep Undo boundaries.
3. Allow one network writer and one serialized apply loop per scope. On cold start show durable data for a verified matching identity. When online, resolve uncertain frozen requests by exact replay, pull missing changes, then send eligible queued actions. If this is the first sign-in, install a snapshot before producing versioned writes. Keep guest changes separate during bootstrap. When already caught up, dispatch a new edit directly without a mandatory preflight read.
4. For each ready action compare its recorded expectations against confirmed data and previously incorporated dependencies. If still applicable persist the frozen request in a transaction **before** opening the network connection. Attach current credentials at send time. On restart a frozen record is potentially committed, even if its attempt count is zero. Never generate new bytes or a new key for an uncertain result.
5. Validate response status, mutation ID, scope, versions and monotonic bound. Save the receipt and mark accepted together. Keep its optimistic effect until a successful pull through at least that boundary. If confirmed through already covers it, reconcile immediately. If an earlier pull saw an action before its acknowledgment, projection must be idempotent. Apply absolute desired values and upsert the same successor ID. Never toggle a Boolean a second time.
6. Pull from the last installed cursor. Verify account, epoch, generation, dataset, original cursor and local writer ownership again at install. Reject a late response if another transaction advanced the cursor. Apply changes, metadata, cursor and covered receipt removal together. Re-evaluate pending overlays against the newest committed queue inside the transaction. A user may have typed while the network was busy. Notify views and other processes only after commit.
7. A covered receipt proves the write happened. Its result may already have been superseded or deleted. Accept that newer value. A dependent edit may inherit the receipt version only if no intervening edit invalidates its assumptions. For truncated receipts compare the intended effects with the actual pulled rows. Stop on ambiguity. Wake the next independent action even if a different item needs review.
8. Default to a pull after each success. Once correct, allow a bounded burst of independent writes followed by one pull to the highest accepted boundary. Flush on queue drain, conflict or a short timer. Never delay incorporation indefinitely during continuous input. An empty poll must leave optimistic actions untouched.
9. Retry network timeouts, 429 and temporary 5xx with jittered exponential delays starting near one second, capped at one minute, honoring a longer Retry-After. Pause offline and wake on connectivity or foreground. A malformed success is uncertain. Retry safely, then surface a persistent protocol error. A 401 pauses the account, preserving actions for the same identity. A 403 requires a session or policy check. A scoped 404 on the **grant** purges it. A missing task by itself requires a scoped pull. Never infer revocation from a timeout.
10. On page expiry drop staging and resume from the installed cursor. On cursor expiry keep local actions, install a fresh snapshot and reconcile them. On generation change quarantine old requests, including accepted ones. Verify effects against a new snapshot before creating any replacement. A restored database can have lost receipts. Do not blindly resubmit imports or deletes. On sign-out cancel requests and discard in-memory views. Follow explicit discard, export and deletion rules below.

### 9.3 Deterministic conflict behavior

For a 412 or a current-state conflict, fetch the scoped delta and, if needed, the single current item. A point read supplies evidence for conflict display only. It cannot move the cursor. A confirmed rejection permits a new action ID. Never reinterpret an idempotency mismatch as a version conflict.

| Comparison for an intended change | Decision |
| --- | --- |
| Remote still equals original on all intended fields | Preserve all other remote fields and submit the intended patch against the new version with a new key. |
| Remote already equals desired | Mark that field satisfied. If nothing remains, retire the action locally and re-evaluate dependents. |
| Both independently changed the same field | Save both alternatives. Ask the user to keep their edit or use the current value. Recheck the displayed version on submission. |
| Remote deleted an item being edited | Preserve a personal draft. Offer discard or create a new copy in a valid list. Never silently restore a deleted ID or its grants. |
| Delete versus remote changes | Show current item and require renewed confirmation. An already absent item satisfies a plain delete only after verifying access. |
| Missing parent, changed order or stale destructive count | Refresh the available choices. Require a valid destination, neighbor or fresh confirmation. |
| Create collides with an existing ID | Check the original receipt. For an unrelated collision regenerate the unsent ID and update dependent references atomically. Never retarget frozen actions. |

Treat reminder time and delivery state as a unit. Treat recurrence, completion, scheduling inputs and successor as a unit for recurring commands. Never combine two independently generated successors. For steps compare by stable step ID. Merge disjoint step edits, preserve untouched fields, reject delete-versus-edit and ask about incompatible ordering. A first implementation may conservatively ask about any concurrent structural step change. Avoid concatenating notes automatically. Bound automatic rebases to two attempts per action before presenting review.

Example test sequence. Alice edits the title of t7 from “Coffee” to “Buy coffee” at version 42 while Bob marks it complete at 43. Alice's PATCH receives 412. Her pull shows the unchanged title and new completion. A new title-only PATCH uses 43. Both edits survive. If Bob changed the title to “Tea”, show both titles. If Bob deleted t7, offer a copy. If Alice's first edit actually committed and the response was lost, replaying the same request returns its receipt. Skip conflict resolution for that already accepted write.

## 10. Browser implementation

### 10.1 Persistence and transition

1. Add `src/sync/store.js` for IndexedDB transactions, `protocol.js` for HTTP and validation, `actions.js` for intent construction, `project.js` for pure overlays, `conflicts.js` for rebase decisions and `runner.js` for scheduling. Keep existing `src/sync.js` as a compatibility facade while switching call sites. Put legacy-only reconciliation in a named module. Use `appStorageKey` to namespace the database, lock and broadcast channel. Test two development prefixes on one origin.
2. Use stores for scopes, entities, metadata, actions, staging and conflicts with compound keys as in section 9. Index actions by scope and sequence. Put receipt and frozen bytes on the action record. Use an active dataset pointer for snapshot swaps. Clean abandoned datasets later in bounded batches. For a normal delta update only named keys. Resolve a write promise on transaction completion, including failure on abort. Do network, hashing and lengthy parsing outside IndexedDB transactions.
3. For each account read the old `youdo.workspace.account.<id>` key through the existing prefix helper. Validate its workspace and `sync.base` and `sync.revision`. Keep the original until conversion is verified. A missing local workspace means bootstrap. A malformed one requires a recovery download and clear error. Never treat corruption as an intentional empty workspace.
4. Load the new snapshot separately. Compare the old local state to its saved base once. Derive edits by stable IDs, including deletions, moves, order and relationships. Reconcile those differences with the snapshot using section 9. Where the old state cannot prove intent, retain both alternatives. In particular a missing base does not authorize deletion of remote records. Preserve historical pending recurring pairs together. Reuse existing merge helpers only where their behavior matches this rule.
5. Write the dataset pointer, cursor, converted pending work, conflicts, source digest and migration marker atomically. A crash before commit restarts conversion. A crash after commit must find exactly one copy of every action. Re-read the source before conditional cleanup. If another tab changed it, retain that version and request review. Keep a storage-event listener for writes from older tabs during the transition. Prompt for reload and re-import their unsynced changes explicitly. Never resume automatic legacy uploads in a converted tab.
6. Keep guest storage and guest editing local. Do not enqueue guest actions against the last authenticated account. Read the separate account key ending in `.guest-transfer` via `pendingTransfer()` even if the account cache is absent. Preserve its ID and payload. Replay the existing deterministic guest mapping once against the local and confirmed state to detect previously incorporated records. Avoid enqueueing the same guest items both as legacy edits and as a transfer. Call `forgetTransfer()` only for the same verified transfer after incorporation. Convert the signed-in side of guest transfer and backup merge to section 8. Keep backups readable by existing validators. Never remove the guest copy on an interrupted upload or on an account switch.

### 10.2 UI and scheduling changes

- Trace every call to `commit` in `src/main.jsx` and every shared-list callback. Replace generic “persist next workspace” calls with typed intents. Reuse pure transforms to preview affected records. Make the changed IDs explicit at the call site. Do not implement a generic whole-workspace JSON diff on every change. Keep full-array adapters for existing view selectors while moving hot paths to indexed lookups.
- Map checkbox, keyboard, context menu, swipe where present, detail editor, quick add, priority, date, reminder, checklist, move, reorder, rename, group, removal and Undo to the same action factories. Hold a stable draft with original version during editing. A background pull must leave focused input and caret intact. Flush draft changes at the existing commit points. Do not submit an entire stale editor object on blur.
- Change `useSync.js` to subscribe to the store and start or stop the runner on account changes. Keep the existing 450 ms batching opportunity for outbound edits and 10 s polling while active. Local durability is immediate. Coalesce focus, online, timer and manual triggers into one requested rerun. Cancel fetches and timers on account change and unmount. Cover React Strict Mode double startup.
- Use a short Web Lock per deployment/account/scope for runner ownership. Re-read durable actions after acquisition. Release in finally. In environments without Web Locks, claim a renewable lease in IndexedDB with a monotonically increasing fencing number. Check that number in every runner transaction. A late former writer cannot install a response. An overlapping retry carries the same frozen bytes. Use BroadcastChannel after commit to announce changed keys and commit number only. On missed numbers or wake reread durable state. A storage-event wake signal can substitute for the channel.
- In `sharing.jsx` separate catalog refresh from the selected list's task pull. Stop full-array saves and refreshes. Use grant-scoped keys even when two owners chose the same task ID. Poll the catalog and active list, refresh others on selection. Close the editor and clear sensitive derived state on revocation. Keep owner edits on the personal stream. Update `panels.jsx` for transfer progress and claim outcomes.
- Recompute affected reminders after hydration, commit, conflict resolution and deletion. Suppress duplicate delivery across tabs using a transactional claim keyed by account, scope, task and reminder instant. Acknowledge delivery only for that same reminder. Verify behavior if a second device reschedules it.
- Follow [DESIGN.md](../../DESIGN.md) and the project's UI instructions. Keep routine successful sync quiet. Place actionable messages near the affected task. Use plain text such as “You’re offline. Changes are saved on this device.” only after a durable write. On storage failure use “Couldn’t save this edit. Copy your changes before closing.” For conflicts show the relevant values with “Keep my edit” and “Use current version”. Preserve keyboard navigation, accessible names, focus return, reduced motion and narrow layouts. Avoid technical revision labels in the task list.

## 11. Native iOS implementation

### 11.1 Transport and models

1. Keep interactive sign-in, deletion presentation and Keychain session management in `AccountService.swift`. Extract the authenticated request builder so an injected URLSession can exercise it. Move non-UI sync work into a `SyncCoordinator` actor. Give it an immutable deployment URL, account identity, session epoch, transport, store, clock and retry scheduler. Never send an entire app model across an actor boundary.
2. Add `SyncProtocol.swift` with Codable envelope, item, metadata, error, receipt, command and patch types. Decode wire counters from decimal strings and reject overflow. Preserve milliseconds as Int64. Distinguish omit, clear and set with a custom keyed encoder. Test that a reopen encodes an explicit JSON null. Preserve unknown compatible fields in the confirmed record and backup conversion. A typed Codable round-trip can silently drop such fields. Store the original value representation alongside the typed view where needed.
3. Build paths from `origin.appending(path:)` using validated segments, with URLComponents query items for cursors. Keep the existing ephemeral session, disabled cookies/cache, redirect rejection, account header, bearer token and timeout behavior. Add a method accepting exact saved Data, preconditions, generation and UUID. Handle 201, 304 and typed error bodies before generic status handling. Check HTTP status before decoding success. Test both root and developer-prefixed URLs. Leave native callback paths unchanged.
4. Encode a request once and save Data before dispatch. Swift key order, optional fields and timezone calculations must never vary on retry. Do not write credentials to SQLite. Discard late callbacks on account or deployment changes, including after any actor suspension.

### 11.2 Local data and migration

- Add `AccountSyncStore.swift` using SQLite and prepared statements. Reuse the existing account-specific location and device key facilities from `GuestStore.swift`. Keep the guest path unchanged. Preserve current file protection and authenticated local storage. Seal sensitive row values, pending payloads, conflict alternatives and staged pages with a fresh nonce per write. Bind the account, table, record key and format version as authenticated context. Use opaque or keyed lookup IDs for indexes. Keep titles and notes out of indexes, logs, temporary files and diagnostics. Test missing device key and row substitution failures. Never regenerate a missing key over an existing store.
- Serialize SQL access in a store actor. Implement `enqueue`, `freeze`, `recordReceipt`, `stagePage`, `installPull`, `resolveConflict` and `purge` as short transactions. Use BEGIN IMMEDIATE for mutations, rollback on any bind, step, protection or commit error, and finalize statements. Never hold a transaction across an await. Check disk-full failures and concurrent scene access. Include journal and sidecar files in deletion.
- On first open detect the legacy `guest_workspace` account blob with `AccountCache`. Read revision, base, workspace and optional pendingWorkspace using the original decoder. Validate all present documents. Preserve the original blob while staging. A pendingWorkspace may already be on the server. Compare it to the new snapshot, original base and latest local workspace. If it matches the remote, derive only subsequent local edits. If remote equals base, derive the net local actions. If neither matches, reconcile by original field values and IDs, preserving ambiguous edits for review. Never resubmit a legacy workspace as one PUT to resolve uncertainty.
- Support an offline upgrade by displaying the old validated local state and recording new local intent durably against it until the first snapshot. At conversion, include those intents exactly once. In a single transaction mark the account converted, select the active dataset and save outstanding actions. Verify a fresh reopen before retiring the legacy blob. Crash-test before and after the marker. Never run the guest migration on a signed-in file.

### 11.3 Application integration

1. In `YouDoApp.swift` replace the signed-in branch of `change(undoable:_:)` with typed action submission. Update every caller that currently depends on a synchronous Bool for dismissal. Close the editor only after local acceptance. Retain guest behavior. Publish small committed changes on MainActor, preserve selection and drafts across iPhone navigation and iPad split views. Replace signed-in whole-workspace Undo with inverse actions.
2. Replace `syncAccount` and `scheduleSync` internals with coordinator wakeups. Trigger on valid sign-in, successful local save, active scene, restored connectivity and foreground refresh. Coalesce simultaneous events. Do not rely on background execution to persist an action. If suspended mid-request, resume by replaying frozen bytes. Prevent a cancelled old task's cleanup from clearing the new runner.
3. Update reminder scheduling from the visible state. Cancel requests for deleted, completed, revoked or rescheduled items. Preserve in-app reminders when notifications are declined. A notification tap must select the correct account and task only after hydration. Handle a missing task gracefully. Do not schedule another alert just because a receipt was incorporated.
4. On both platforms warn before voluntary sign-out with local-only changes. Allow sync first, cancel or explicitly discard local changes. Resolve uncertain writes where possible and explain that discarding a local copy cannot undo a committed server write. On involuntary expiration isolate durable personal data for the same returning identity. Clear visible state, undo, timers, subscriptions and notifications. Never upload it to another login. Purge signed-in data on confirmed account deletion, including staging, local key material scoped to that account and old backups under app control. Preserve the existing pending deletion receipt until confirmation.
5. Add source files to the Xcode target and create a unit-test target and shared scheme test entry if missing. Inject fake transport, temporary account stores, deterministic time and UUID sources. Keep production credentials and real notification delivery out of tests. Keep the existing UI suite as separate end-to-end validation.

## 12. Database conversion and compatibility

### 12.1 Versioned deployment strategy

There must be exactly one authoritative representation per owner at every step. Do not mix writers that directly update `document` with writers that only update item rows. Prefer a rehearsed maintenance window for the first conversion. Size that window from a staging run. If it cannot fit, stop and plan an online backfill with change capture separately.

~~~mermaid
flowchart TD
    A[Existing v1 server and documents] --> B[Additive schema and bridge server]
    B --> C[Drain requests and pause writes]
    C --> D[Convert and verify owners in batches]
    D -->|Mismatch| E[Keep documents and discard incomplete conversion]
    E --> B
    D -->|Verified| F[Switch bridge to row storage and v1 adapters]
    F --> G[Enable v2 clients in stages]
    G -->|Client regression| H[Keep row service and repair clients]
    G --> I[Retire old document storage after observation]
~~~

1. Inventory all references to `account_workspaces`, `document`, `workspace`, `list_shares` and `claimed_by` in backend source, migrations, fixtures, scripts and tests. Include login initialization, mail invitations, deletion and health checks. Confirm PostgreSQL version, schema owner, free disk, backups and recovery point. Rehearse restore on a disposable database. Record image digests for the bridge and previous compatible releases.
2. Add the next SQLx migration for new tables and columns with old-compatible defaults. Keep `storage_version=1` initially. Add a singleton deployment state with explicit modes `documents`, `maintenance` and `rows`. Bridge handlers read it inside their transactions with a shared lock. Mode transitions take an exclusive lock. In document mode keep original v1 behavior and withhold v2. Migration DDL alone must never activate new writers. Avoid destructive DDL on normal startup.
3. Deploy the bridge everywhere and prove the old process has stopped. Drain existing writes, including sign-in creation, legacy claim, account deletion, sharing and invitations. Block user traffic for conversion with a temporary unavailable response and Retry-After. Keep operational health available. Pause cleanup jobs that mutate related data. Check there are no other jobs writing the old schema. Never allow a half-converted public snapshot.
4. Run a bounded, restartable conversion tool with dry-run and verify-only options. Persist progress by owner with source revision, counts, digest, phase and timestamp. Use one owner transaction at a time initially. Avoid printing document content. Abort on invalid input, unknown top-level fields that would be lost, duplicate IDs, stale grants, mismatched counts or unexpected relationships. Preserve source data for investigation. No silent repairs.
5. After all owners pass, switch the global mode to rows under exclusive lock. Set new account defaults to row mode and update creation in `auth.rs`. Disable the legacy document share trigger and add the validated list-share FK. Enforce that direct updates of retired documents cannot occur. Clear stale document payloads to the schema's empty value only after verification and a verified backup, with the old trigger disabled. Do this in a controlled maintenance step. Test a populated list's shares survive clearing. Make any subsequent column drop a separately scheduled migration after bridge support is no longer needed.
6. Validate row-mode v1 and v2 reads with a synthetic account before reopening. Check readiness verifies schema and mode. Enable the web client first for a test cohort, then other web users, then signed iOS builds through TestFlight and release. Use deployment controls separate from sign-in. Do not make authenticated calls fall back to legacy PUT automatically after a timeout or error. Keep already converted local queues usable through any release pause.

### 12.2 Per-owner conversion algorithm

- Lock the workspace. Validate the current raw JSON using the existing validator. Compare the expected revision against the locked source. Read arrays with `jsonb_array_elements(...) WITH ORDINALITY`. Use the original JSONB objects to avoid dropping extension fields through typed serialization. Insert groups, then lists, then tasks. Map empty group and Inbox to nullable relational parents while preserving their wire values. Derive completed, successor and membership columns. Use checked ordinality times 1024 for positions.
- Preserve the owner's exact existing revision R even if zero with data. Set versions of imported records, list content and existing order sections to R. Assign generation and list incarnations once. Seed the latest change indexes at R and set floors to R. Every v2 client needs an initial snapshot. Never derive a v2 cursor from a v1 revision. Verify unchanged v1 clients can still submit the same base revision.
- Reconstruct arrays with explicit ORDER BY position and ID and empty-array defaults. Compare JSONB equality to the source, including array order, null vs absent fields and unknown keys. Compare counts and per-list projections including hidden links, pending invites, recipients and expiry. Verify indexes reference the same rows. Record verified status in the same transaction. Re-running a verified owner checks its source digest and skips inserts. A failed owner leaves no partial rows.
- Cover empty accounts, dangling successors, legacy claims, users with no workspace, and accounts created immediately after the switch. Treat a missing required workspace as an exception to investigate. Do not infer that a claimed singleton is a second live workspace. Ensure deletion still removes claimed data and every new related record.

### 12.3 v1 adapters after cutover

| Existing operation | Row-mode behavior |
| --- | --- |
| GET workspace | Assemble ordered arrays under one consistent read. Preserve the old numeric revision and response shape. |
| PUT workspace | Authenticate and validate the original request. Lock owner, require exact baseRevision or return the original 409. Compute additions, edits, removals and order changes against the current rows. Apply the difference via the same repository transaction and emit all required metadata. Preserve historical success response and revision increment, even on identical saves. |
| Shared GET | Resolve grant, project only visible tasks in global slot order, preserve hidden-successor handling and return the legacy owner revision. |
| Shared PUT | Lock and recheck grant and exact owner revision. Validate each task belongs to that list. Restore hidden links and reject invalid completion changes. Replace visible slots using the existing algorithm in `sharing.rs`, append extras, preserve unrelated slots and validate the result. Feed its difference through the same engine. |
| Catalog, invite, accept, revoke and claim | Read normalized list metadata, preserve existing permissions, token handling, rate limits and response shapes. Apply claim as section 8 specifies. |

Keep old request size and validation behavior. An old client can read a workspace that it cannot upload. Return 413 for unrepresentable saves and provide upgrade guidance in the bridge browser release. Preserve local edits for migration. Never truncate a workspace to make v1 succeed. Explain that already-installed old builds may only show a generic save error. Measure v1 usage by client family before any retirement.

For a legacy PUT that reintroduces an ID, require an exact current revision, validate the entire resulting structure and treat it as an explicit compatibility restore for the owner. Give restored lists fresh incarnations. Reject a recipient reusing retired or private IDs. Preserve unchanged versions and positions wherever possible. Compare old and new membership projections as well as raw JSON. V1 work may scan a workspace. Ensure no v2 single-item handler calls this adapter.

### 12.4 Failure and rollback

- Before row writes start, keep the mode in maintenance on failure. If documents remain intact, verify their checksums, reverse any cutover constraints safely, reset staged rows and return to document mode with the bridge. Rehearse this path. Never modify a migration that has already run.
- After the first row write, the old documents are stale. Keep a tested row-capable bridge image available. Disable new client rollout, continue serving both protocols from rows where safe, and fix forward. If data integrity is uncertain, pause writes and take a forensic snapshot. Do not deploy an old binary against newer SQLx migrations.
- An emergency reverse conversion must rebuild documents from current rows, compare every array and share projection, preserve heads and current grants, check old size limits and account for queued v2 work. Block reversal if any current account cannot be represented or a client would lose acknowledged data. Prefer keeping the bridge. A backup restore requires a deliberate recovery-point decision, generation rotation, frozen page invalidation, receipt review and client reconciliation. Test restoring a database to the same head with different data.

## 13. Implementation sequence for the receiving engineer

Keep each stage buildable. Add tests with each change. Use the names below as proposed module boundaries. Check existing conventions before creating files. Keep the production routes serving their previous behavior until all required components are ready.

| Stage | Work in dependency order | Evidence required to proceed |
| --- | --- | --- |
| A. Baseline | Capture current requests, add deterministic workspace generator, enumerate call sites for save, sync, import, Undo, share and delete. Record expected v1 responses. | Reproducible small and large traces and passing baseline tests. Distinguish existing failures from new ones. |
| B. Contract | Create `tests/fixtures/sync-v2/` with valid and invalid examples. Define `backend/src/sync/protocol.rs`, web validators and Swift DTOs. Specify enum names, nulls and version strings before database code. | All three runtimes decode the same examples and reject malformed input. |
| C. Schema | Add expansion migration, `sync/repository.rs`, `sync/conversion.rs` and an explicit operator entry point for conversion. Keep server binary selection stable in Docker and CI. | Fresh install, upgrade from existing migrations, interrupted conversion and round-trip tests pass. |
| D. Reads | Add `sync/access.rs`, `sync/read.rs`, `sync/pages.rs` and catalog projection. Implement repeatable snapshot, delta, expiration and revocation. | Paging and authorization tests pass under concurrent writes. Idle read plan uses the head only. |
| E. Single edits | Add `sync/write.rs`, `sync/receipts.rs` and reusable validators. Implement PATCH completion first, then scalar edits, PUT create and task DELETE. Register routes in `main.rs` behind deployment mode. | Browser and bearer requests pass. Lost-response replay produces one update. The 10,000-task completion test passes at the server boundary. |
| F. Structural changes | Add `sync/commands.rs`, `sync/ordering.rs`, `sync/recurrence.rs` and `sync/uploads.rs`. Implement side effects, grants, staged transfers, undo and cleanup. | Shared, order, import and calendar fixtures pass with transaction failure injection. |
| G. Bridge | Move old handlers to `sync/legacy.rs` adapters. Replace document access in sharing, authentication initialization, deletion and claim. Add maintenance switch and recovery runbook. | Mix v1 and v2 writers on the same test owner. Verify normalized rows, assembled document and recipient projection after each action. |
| H. Browser | Build IndexedDB and runner first. Wire one checkbox end-to-end in tests, then all remaining actions and storage migration. Convert collaborator UI and import. Remove routine account snapshot code from the new path. | Reload, two-tab, offline, conflict, storage failure, account change, existing UI and performance checks pass. |
| I. iOS | Implement transport, SQLite and coordinator with tests before SwiftUI. Wire all actions, migration, notification and lifecycle paths. | Relaunch, cancellation, unknown outcomes, origin isolation and browser interoperability pass on simulators and a physical device. |
| J. Release | Rehearse conversion and rollback, run mixed versions and capacity tests, document upgrade messages and operator checks. | Gates in sections 14 and 15 pass. A deployable bridge exists independently of client releases. |

Build a vertical test as soon as stage E is ready. Seed t7, fetch the baseline, submit the exact example from section 4, issue the identical request a second time, fetch changes and compare the assembled result. Keep this test when expanding the implementation. Do not temporarily route unsupported actions through a full workspace save from a converted client.

### 13.1 Contract details to freeze in fixtures

- Define top-level `changes` and `metadata` arrays on every page. Include `scope` as `{"type":"personal"}` or `{"type":"share","shareId":"31"}`, a random `readId` and zero-based `pageIndex`. Match all pages to their initial scope, read ID, through and generation. The nextPage value is an opaque token, never a caller-supplied URL. Encode as one path segment. Use a new traversal for each first-page request.
- For group removal use `{"type":"removeGroup","groupId":"g1","expectedVersion":"9","memberOrderVersion":"12"}`. Verify membership version for the group's list scope. For simple Undo of deletion use `{"type":"restoreTask","deletedVersion":"108","value":{...},"afterId":null}`. Require owner access, a retired identity at exactly 108 and valid current references. For compound Undo use a staged `restoreSelection` with prior values, insertion neighbors, deleted versions, and expected current versions of children moved by the action. Reject a missing neighbor, changed child or invalid link atomically. Restore no grants.
- Add `POST /api/v2/claim` accepting only `{"key":"…"}`. Use the live user-provided key and verify it again on retry. Store only the claim action ID and result with the authorized account. Exclude the key from request fingerprint material. On a lost reply pull first and check the claim receipt by resubmitting with the same ID if needed. This is a foreground-only exception to freezing request secrets.
- For uploads define manifest `{"operation":"mergeBackup","transferId":"…","expectedHead":"107","bytes":512,"parts":[{"index":0,"bytes":512,"sha256":"…"}],"counts":{"groups":0,"lists":0,"tasks":1}}`. Hash raw part bytes with SHA-256 and encode lowercase hex. Return `uploadId` and `expiresAt`. Number parts from zero and send application/octet-stream. Return accepted index and digest. Commit with an empty JSON object. Give start, each part and commit distinct stable idempotency keys. Keep staging acknowledgments only until expiry, keyed to the upload. Replaying an expired staging step requires a fresh start. Keep the successful final receipt independently. Restrict operations to mergeBackup, mergeGuest, restoreSelection and a validated oversized owner command.
- Define a hard individual JSON value limit after measuring existing rows and the largest valid legacy input including escaping. Start testing at 1,500,000 bytes of compact UTF-8 per value, with a 2 MiB single-record page ceiling. If preflight finds a larger historical value, increase both limits consistently or stop the release and provide a tested compatibility path. Do not strand existing records. Count page bytes after encoding.
- Disallow completion and simultaneous changes to the recurrence rule in a single scalar patch. Save the rule first, then complete using its resulting version. Include explicit reminder delivery and dismissal field handling. Use a zero-based step array in the wire format with stable IDs and `done` flags. Missing optional flags must survive unrelated edits.

## 14. Verification matrix

### 14.1 Shared fixtures and invariants

Create cases with separate `initial`, `actions`, expected wire results, expected final arrays, expected visible scope projections and expected local queue states. Freeze time, UUIDs and zones in tests. Compare JSON structurally except where replay requires byte identity. Allow implementation-specific opaque token values but assert their scope, continuity and rejection behavior.

| Fixture | Setup and action | Required result |
| --- | --- | --- |
| One completion | Head 107, original t7 version 42, last pull 105. Delete Inbox task t4 at 106 and rename group g2 at 107. Complete t7. | Receipt 108, one t7 write. Pull contains all three distinct changes, including 107. Subsequent poll empty. |
| Coalesced history | Edit t7 twice, delete it, then pull from before either edit. | One t7 tombstone, no stale title. Restore and pull again returns a live record with higher version. |
| Unrelated concurrency | Release two simultaneous writes to different tasks from the same snapshot. | Both succeed with distinct sequential commit boundaries regardless of acquisition order. |
| Same-row race | Two edits with identical expected version, distinct keys. | One succeeds. One receives 412. Only a disjoint-field rebase can auto-submit. |
| Lost success | Drop connection after database COMMIT. Replay exact bytes after another edit. | Same receipt and ETag, no extra head increase or overwritten edit. Altering body or path with the key yields 409 for an authorized request. |
| Rollback | Fail after canonical write, after index update and before receipt insertion. | Every failed attempt leaves head, items, grants, indexes and receipts unchanged. Subsequent retry succeeds once. |
| Paging | Force pages of two. Change, move and delete items during an owner traversal. Restart after page two. | Complete consistent first boundary. Next pull converges. Replaying a page is safe. No cursor advancement on a partial result. |
| Retention | Seed tombstones on both sides of retention threshold. Pull at floor and below it. | At floor returns correct delta. Older cursor receives 410. Snapshot preserves pending local edits. Retired IDs stay protected. |
| Sharing | Grant list A, move a task from A to private B, then back. Change visibility of a linked successor. | Old share sees removal or latest visible record as appropriate. Hidden link never leaks. Valid edits preserve private data. |
| Access loss | Revoke while a page, receipt retry and local edit are outstanding. Reinvite later. | Old grant cannot read, replay or write. Cache is purged on confirmed revocation. New grant starts fresh. |
| Recurrence | Two devices complete the same recurring task, then one edits the successor during reopen. | One successor. Stale reopen does not remove edited work. Lost-response Undo performs exactly one compensation. |
| Ordering | Interleave open, done and unrelated list slots. Move before first, after last and across a dense gap. | Exact expected task order and section counters. Unrelated notes do not invalidate reorder. New section membership does. |
| Bulk import | Duplicate, omit, corrupt, reorder and expire parts. Lose commit response. Edit an unrelated item during upload. | No partial visibility. Digest mismatch rejected. Changed head requires fresh planning. Successful retries never duplicate a guest copy. |
| Mixed versions | Old client reads, new client edits, old client PUTs old revision. Then old client refreshes and changes one record. | Stale v1 write gets 409. Valid v1 change becomes a v2 delta. No v1 request wipes another task. |
| Account lifecycle | Switch accounts during a pull, expire auth while offline, then delete owner or recipient. | No cross-account writes or display. Expiry preserves personal work. Erasure removes all related rows, grants, staged data and device records on confirmation. |

Add generated operation sequences with a fixed logged seed. Compare a simple full in-memory reference model with paged replica state after each synchronization barrier. Assert uniqueness, parent validity, version monotonicity, row/index agreement, exact manual ordering and replica convergence after queues drain. Include empty, single-item and highly skewed lists. A second test should rebuild a fresh snapshot and compare it to the replica that applied only deltas.

### 14.2 Platform-specific tests

- Rust. Extend `backend/src/tests.rs`, `workspace/tests.rs`, `sharing/tests.rs`, `auth/tests.rs`, `oidc/flow_tests.rs` and `backend/tests/server.rs` where relevant. Add focused sync module tests. Use independent Postgres connections and barriers to force races. Test duplicate JSON keys, weak tags, malformed cursors, negative counters, signed positions, versions above JavaScript's safe integer, foreign account, mixed credentials, invalid Origin, bearer access, missing headers, oversized bodies, redacted failures and cache headers. Include direct SQL constraint failures, lock timeout, cleanup interrupted by a writer and restart after sealing pages.
- Browser. Preserve `tests/reconcile.test.js`, `sync.test.js`, `sharing.test.jsx`, `workspace-contract.test.js`, `workspace-storage.test.js` and `workflows.test.jsx`. Add isolated IndexedDB tests with deterministic clocks plus real multi-tab Playwright tests. Kill the leader after freezing a request. Open two tabs with overlapping edits. Force quota error, page abort, rejected migration, old-tab update, revoked list and stale session. Verify recovery text, keyboard access, Undo and caret stability. Intercept all network traffic and fail a normal v2 completion if any v1 workspace read or save occurs.
- iOS. Add XCTest or Swift Testing cases for protocol decoding, explicit null, cancellation at each await, SQLite transactions, tampered payloads, missing key, app kill after each queue transition and legacy pendingWorkspace reconciliation. Exercise `ios/YouDoUITests/WorkspaceTests.swift` on iPhone and iPad. Test foreground reactivation, permission denied, reminder tap after deletion, sign-out with queued work, restore after session expiry and no duplicate successor after launch.
- Cross-client. Use a disposable backend and real database. Sign in on web and iOS with the same test account, and a second browser as a collaborator. Run create on web, edit on iOS, complete as collaborator, reopen as owner, revoke and delete. Check guest transfer in both directions of client origin, prefixed developer paths, cold-start snapshot and offline conflict recovery. Verify another account with the same entity IDs remains unchanged.

### 14.3 Performance acceptance test

Generate fixtures outside production with fixed IDs, one group per ten lists and tasks distributed evenly. Include 100 lists with 100 tasks each, a 10,000-task single list and a control of 100 tasks. Use identical short target t7 in all three, plus separate long-notes and many-step records. Ensure the large encoded workspace exceeds the v1 limit. Seed via conversion or staged import and finish initial sync before measuring. Repeat with a recipient of the large list.

1. Capture the old flow's raw bytes and failure status. Record a failed oversize save as a failure. For v2 run 20 warm-up edits, then 100 alternating ordinary completes and reopens, waiting for convergence each time. Measure initial bootstrap and idle poll separately. Disable unrelated changes for the bounded-size test. Run another trace with live concurrent edits.
2. Count uncompressed application body bytes, request count, p50 and p95 time to local durable display, server time, owner lock wait, pull time and time to visibility on a second active client. Record device, OS, build type, database version and network conditions. Compare across sizes on the same hardware. Distinguish the polling interval from processing time.
3. For the short task target require one PATCH with body under 100 bytes, acknowledgment below 1 KiB and a single catch-up GET below 4 KiB for the isolated edit. No workspace snapshot, catalog task array or list replacement. Empty changes below 1 KiB. Measure headers separately. For long notes, request and receipt remain small, the delta may include that one large record. Capture exact byte totals in a test artifact.
4. Use EXPLAIN (ANALYZE, BUFFERS) on the disposable database for task lookup, owner and list deltas, predecessors, metadata and idle check. Inspect row counts and plans on the large fixtures after ANALYZE. A simple completion changes one canonical task and bounded counters, indexes and receipt. No full task scan, unrelated task update, whole document fetch or per-task SQL loop. Count actual queries per operation and detect regressions. Run mutating diagnostics inside rolled-back transactions.
5. Instrument IndexedDB puts and SQLite statement counts. Verify ordinary change writes only affected rows, action and sync metadata. No full signed-in localStorage serialization or whole AccountCache encode. Profile view work separately from sync. Flag any main-thread stall over 50 ms on the agreed reference devices. Investigate a greater than twofold increase in p95 isolated server processing between control and large fixtures. These are proposed investigation thresholds, not measured results.
6. Measure page staging disk consumption, tombstone cleanup time, growth per thousand receipts, long reorder, deleting a large list, shared read restarts and concurrent writers on one owner. Establish storage alerts and throughput limits from the results. Test a fast-changing large share for starvation. If repeated page invalidation prevents completion, replace the coarse invalidation with a visibility-specific epoch before shipping.

### 14.4 Commands and evidence

Use [TESTING.md](../../TESTING.md) and CI as the source of truth if versions change. From the repository root use Node 26 and a disposable PostgreSQL 17 DATABASE_URL whose role can create test databases. Never point integration tests at live accounts. Install the pinned Rust coverage tool as documented. Select an available simulator UDID for each device class.

~~~sh
npm ci
npm run coverage
npx playwright install chromium
npm run test:ui
cargo fmt --manifest-path backend/Cargo.toml --check
cargo test --locked --manifest-path backend/Cargo.toml -- --include-ignored
cargo +1.99.1 llvm-cov --locked --manifest-path backend/Cargo.toml --summary-only \
  --ignore-filename-regex '/(tests/|tests\.rs$|flow_tests\.rs$)' --fail-under-lines 100 -- --include-ignored
xcrun simctl list devices available
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer xcodebuild \
  -project ios/YouDo.xcodeproj -scheme YouDo \
  -destination "platform=iOS Simulator,id=${SIMULATOR_UDID}" \
  -parallel-testing-enabled NO test
~~~

Run the new benchmark and migration rehearsal through documented scripts added by the implementer. Record exact invocation, random seeds, pass counts, coverage reports, representative traces, query plans, conversion duration and rollback verification. Keep the existing coverage thresholds. Never exclude new production modules to silence a coverage failure. Report skipped device or integration tests explicitly.

## 15. Operational checks and definition of done

Add structured counts and latency histograms by route template, protocol version, operation, scope type and outcome. Count retries, duplicate receipts, version conflicts, rebase success, stale cursors, stage expiry, page restarts, queue age, unresolved conflicts, 413s, v1 traffic, database lock waits and cleanup failures. Limit dimensions to bounded categories. Keep account IDs, task IDs, list names, emails, request bodies, cursors, page tokens, invitation keys, credentials and notes out of telemetry. Review reverse-proxy access logs for token-bearing paths and queries as well as application logs.

Review [the deployment workflow](../../.github/workflows/deploy.yml) before merging. A production image publication must not trigger an unplanned schema cutover. Rehearse the bridge, maintenance response, conversion, rollback and release controls in isolation. Assign an operator and record how to pause new writes, resume a failed batch, inspect counts and switch back to the known-good bridge. Halt expansion on any unauthorized disclosure, missing acknowledged edit, migration mismatch, duplicate successor or unrecoverable queue. Pause rollout for repeated sync failures or performance regressions until diagnosed.

- [ ] Every existing signed-in task, list, group, ordering, reminder and sharing edit has a documented item or compound action. Guest edits send no network writes.
- [ ] The 100-list, 10,000-task trace proves bounded ordinary edit traffic and bounded persistence work on both platforms. Second-device reads include only affected items and metadata.
- [ ] Partial pages, duplicate writes, network loss, offline relaunch, two tabs, two devices, mixed versions and revocation pass the expected outcomes.
- [ ] All legacy documents, shares, unknown compatible fields, manual order and pending local edits survive rehearsed conversion. Ambiguities are surfaced explicitly.
- [ ] Imports, Undo, recurring tasks, account deletion and recovery paths are covered. No unreviewed fallback can overwrite a remote workspace.
- [ ] CI, platform tests, migration verification, load measurements, monitoring and rollback runbook are complete. Document remaining v1 usage and a separate decision date for retiring it.
