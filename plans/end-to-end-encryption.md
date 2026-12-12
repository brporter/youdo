# End-to-end encryption for YouDo

**Proposed design.** After a workspace migrates, YouDo should be technically unable to produce the readable contents of its new encrypted records, even with access to the production API, database, VM backups, identity configuration, application source, and mail provider. This document describes the intended behavior and the tests required before making that claim in production.

## High-level description

Your approved devices hold the keys to your workspace. Your browser encrypts edits before saving them locally or syncing them to YouDo. Microsoft sign-in identifies the account whose encrypted records you may retrieve. To open them on a new device, approve it from an existing device or enter your saved recovery code. If you lose every approved device and the code, YouDo cannot recover your tasks.

Sharing gives another account access to one list. The invitation email lets its recipient request access. An owner opens YouDo and approves the request before the recipient receives an encrypted copy of the list key. Removing someone prevents them from reading future edits once the key changes. They may retain content they already opened.

### What YouDo could supply in response to a request

| Information | What an operator could retrieve |
| --- | --- |
| Encrypted workspace content | Ciphertext and wrapped keys. Titles, notes, steps, dates, completion and reminder state, list and group names, and personal workspace organization are readable on authorized endpoints. |
| Account and delivery records | Provider and account identifiers, public keys, invitation addresses, sharing relationships, opaque record identifiers, revisions, event times, and ciphertext sizes. SMTP2GO can see the recipient, generic message, and request link. |
| Historical content | Plaintext for owners who have yet to migrate, and historical copies that survive migration in backups, logs, snapshots, dumps, or earlier invitation emails. Previous YouDo invitation emails included list names. |
| Copies held by people | A readable export, a collaborator’s saved copy, or an unlocked browser can expose the content available to that person. |

**Trust boundary.** The design trusts the YouDo application delivered to the browser and the endpoint running it. A compromised web host that serves modified JavaScript could capture a future unlock. The key directory is trusted for first contact between accounts. These limits belong in user-facing and support descriptions of what YouDo can disclose. [W3C Web Cryptography security considerations](https://www.w3.org/TR/WebCryptoAPI/#security-considerations)

```mermaid
flowchart LR
    subgraph Endpoint["Approved device · trusted browser application"]
        View["Readable workspace in memory"]
        Keys["Device keys and unlocked account keys"]
        Crypto["Validate, encrypt, sign, and decrypt"]
        Cache["Encrypted IndexedDB cache"]
        View <--> Crypto
        Keys --> Crypto
        Crypto <--> Cache
    end
    Host["YouDo web host"] -->|Delivers application code| Endpoint
    IdP["Microsoft sign-in"] -->|Identity assertion| API
    Crypto <-->|Ciphertext, signatures, wrapped keys| API["YouDo API"]
    API <--> DB["PostgreSQL · encrypted records and access metadata"]
    DB --> Backup["Backups · historical plaintext may remain"]
    API -->|Address and generic request link| Mail["SMTP2GO"]
    Mail --> Inbox["Recipient inbox"]
```

## Detailed implementation design

### Account keys, devices, and recovery

At enrollment, the browser creates an account key bundle with separate encryption and signing keys. Each device creates its own encryption and writer-signing key pairs. The account signing key certifies device keys. Generate an independent random content key for the private workspace and for each shareable list. Encrypt these keys for their authorized account recipients. A recipient who can open one list gains no key for other lists or the owner's workspace.

Use AES-256-GCM for content encryption. For every encryption attempt, generate a fresh random salt and derive a per-write subkey with HKDF-SHA-256. Generate a fresh 96-bit nonce with the browser cryptographic random generator. Retries of an identical committed operation reuse its serialized envelope; fresh encryption always generates fresh inputs. Bind format version, purpose, opaque document ID, key generation, revision, and author key ID as authenticated data. Sign the complete envelope with the authorized writer key. Specify a single canonical encoding, field lengths, and domain-separation labels in a versioned wire specification. Publish known-answer vectors before enabling interoperable clients.

Use a maintained implementation of RFC 9180 HPKE to deliver key bundles to approved public keys. Pin the library version and cipher suite during protocol review. Bind account, recipient fingerprint, purpose, list ID where applicable, and key generation to each delivery. Verify its approving signature and expected context before installation. Enforce replay and downgrade checks in YouDo. [RFC 9180](https://www.rfc-editor.org/rfc/rfc9180.html)

```mermaid
sequenceDiagram
    actor User
    participant New as New browser
    participant API as YouDo API
    participant Trusted as Approved browser
    User->>New: Sign in and create device keys
    alt Approve with an existing device
        New->>API: Register expiring pairing request and public keys
        Trusted->>API: Retrieve pairing request
        User->>Trusted: Compare codes on both devices and approve
        Trusted->>API: Signed enrollment and bundle encrypted for new device
        API-->>New: Signed enrollment and encrypted bundle
        New->>New: Verify pairing, decrypt bundle, store device keys
    else Use saved recovery code
        API-->>New: Encrypted recovery bundle and account identity
        User->>New: Enter saved recovery code locally
        New->>New: Unlock bundle and authorize new device
        New->>API: Publish signed device enrollment
    end
```

- **Pairing.** Bind the comparison code to the session and both devices' keys. Require an explicit match and approval, expire the request, consume it once, and rate-limit attempts. An authenticated session alone cannot enroll a device or replace a key.
- **Recovery.** Generate a high-entropy recovery code with a transcription checksum. Derive a wrapping key locally and upload only the encrypted recovery bundle with its public derivation parameters. Confirm the user saved the code before migration. Support can help a user explicitly start an empty workspace if every recovery path is lost. The original workspace stays unreadable.
- **Local persistence.** Store encrypted documents, sync bases, and pending edits in IndexedDB. Protect persistent device key material with a non-exportable device wrapping key. Clear unlocked application state on sign-out and account switch. Offer **Forget this device** to remove enrolled local keys and caches after resolving pending edits. Someone controlling the browser profile or running application may still use its keys.
- **Lost devices.** Revoke sessions, enrollment, and future deliveries. Treat any account keys available to a lost device as potentially copied. Reauthorize remaining devices with fresh account material, replace the recovery bundle, and rotate affected content keys. For lists owned by others, indicate which rotations need the owner's approval. Do not report rotation complete while an affected list still uses its previous generation.

### Encrypted workspace and sync

Today the browser keeps readable workspace, merge-base, and guest-transfer JSON in local storage. PostgreSQL stores an account-wide JSON document. The Rust API validates tasks, projects shared lists, and merges collaborator edits into the owner's document. Encryption moves those content operations into authorized browsers. [Browser storage](../src/tasks.js) · [Sync and conflict resolution](../src/sync.js) · [Current sharing implementation](../backend/src/sharing.rs)

Keep a private encrypted manifest for groups, personal ordering, the Inbox, private list references, and links between recurring tasks that cross list boundaries. Store each shareable list as its own encrypted document containing its name and the task fields collaborators may read. Keep the owner's cross-list links in the private manifest. Define an owner-side merge rule that preserves those links when a collaborator edits a list. Namespace list-local task identities during assembly so one collaborator's chosen identifier cannot overwrite a private task.

```mermaid
sequenceDiagram
    actor User
    participant App as Unlocked browser
    participant Local as Encrypted local store
    participant API as YouDo sync API
    participant DB as PostgreSQL
    User->>App: Edit a task
    App->>Local: Save encrypted draft and last verified base
    App->>API: Signed encrypted update with expected revision
    API->>DB: Check grant and generation, compare revision, commit
    alt Update committed
        API-->>App: Acknowledge revision and operation ID
        App->>Local: Advance verified base and clear pending edit
    else Revision conflict
        API-->>App: Return current encrypted revision
        App->>App: Authenticate, decrypt, validate, and merge
        alt Compatible edits
            App->>API: Submit newly encrypted merge at current revision
        else Conflicting edits
            App-->>User: Ask which version to keep
            App->>Local: Retain encrypted draft until resolved
        end
    end
```

Expose a versioned API for account key setup, device enrollment, recovery bundles, encrypted document reads and writes, and membership grants. Use opaque public identifiers. Preserve current origin, session, and expected-account checks. For every write check membership, role, writer authorization, signature, key generation, revision preconditions, request size, and quota. The browser verifies authenticated records and applies the workspace validator after decryption. Budget encoded payload overhead separately from the existing 1.5 MB workspace limit.

Commit related edits as a single revision-checked batch, including moving tasks between lists, deleting a list with active grants, and changing membership during rotation. Bind an idempotency identifier to the caller and request contents. Replaying a completed request returns its original result. Reject reuse with different contents. On failure, keep the local draft. Remember each device's latest verified revision and flag an older restored snapshot. A fresh device needs a trusted checkpoint to detect a consistent replay of old records.

Search, sorting, suggestions, and in-app reminders operate on unlocked local data. Keep a locked workspace's pending edits encrypted. Encrypt guest data locally with its own device key. Following sign-in, unlock the target account before merging the guest workspace. Default exports to an encrypted backup that can be restored using the owner's recovery material. Keep **Export readable JSON** as an explicit portability choice, and explain who can read that file. Continue accepting existing readable JSON through local import and validation.

### Encrypted sharing

```mermaid
sequenceDiagram
    participant O as Owner browser
    participant API as YouDo API and key directory
    participant Mail as Mail provider
    participant R as Recipient browser
    O->>API: Invite address to opaque list ID
    API->>Mail: Generic message and single-use request link
    Mail-->>R: Request access
    R->>API: Redeem request token and bind requesting account key
    API-->>O: Pending account, invited address, and public key
    O->>O: Owner approves account and pins key
    O->>API: Signed grant and list key encrypted for recipient
    API-->>R: Grant, encrypted list key, and encrypted list
    R->>R: Verify grant, unwrap key, and open list
    O->>O: On removal, generate new key and encrypt current list
    O->>API: Atomically revoke, advance generation, deliver remaining grants
    API-->>R: Deny removed member future reads and writes
```

1. **Invite.** Use the existing provider interface and sender. Keep the subject, body, preview text, and URL generic. Send an expiring, single-use request token. Never include the list name, task preview, or decryption material. Preserve cancellation, expiry, and invitation rate limits.
2. **Request.** Require the recipient to sign in, enroll or unlock, and prove possession of the requesting key. Bind the request to the invited address record, account, and fingerprint. The current account model identifies a provider, issuer, and subject. It does not verify ownership of the invitation address. Show the invited address and requesting account as distinct facts.
3. **Approve.** Display the requesting account in the owner's unlocked app. On approval, pin its public key and commit the signed grant and wrapped list key together. An expired, cancelled, superseded, or forwarded request alone cannot decrypt the list. Require explicit approval for an unexpected account key change.
4. **Remove.** Re-encrypt the current list with a new random key and wrap that key for remaining members. Atomically commit the replacement content, key deliveries, and membership. Deny stale-generation writes, including queued offline edits. A remaining collaborator can fetch the new generation and rebase authorized edits. A removed collaborator may retain previously received content.

### Migration, backup retention, and operations

New accounts start encrypted. Existing owners migrate on their next supported sign-in. Dormant owners keep their legacy workspaces until they return. An existing collaborator requests access again after the owner migrates.

```mermaid
flowchart TD
    Legacy["Existing plaintext workspace"] -->|Owner remains inactive| Dormant["Retain legacy account and report exception"]
    Dormant -->|Owner returns| Prepare
    Legacy -->|Owner signs in| Prepare["Save recovery code and reconcile local edits"]
    Prepare --> Stage["Encrypt locally and stage at source revision"]
    Stage --> Check{"Read-back matches and source revision is current?"}
    Check -->|Retry or reconcile| Prepare
    Check -->|Verified| Cutover["Atomic cutover to encrypted records"]
    Cutover --> Live["Block plaintext APIs, retire legacy grants, clean live copies"]
    Live --> Ledger["Record live migration complete"]
    History["Backups, WAL, dumps, snapshots, prior mail"] --> Inventory["Inventory copies and retention"]
    Inventory -->|Copies remain or disposition unknown| Exception["Report historical exposure"]
    Inventory -->|Known copies expire or are removed| Closed["Record historical copy disposition"]
```

- **Stage and verify.** Reconcile pending local work, encrypt on the owner's device, read back the staged records, decrypt, and compare the reconstructed workspace to the source. Persist migration progress so an interruption can resume. Finalize against the original server revision and grant state; retry on concurrent changes.
- **Cut over atomically.** Switch account format, retire old tokens and grants, and remove live plaintext. Fence old clients from legacy writes and reads. Replace the SQL trigger that inspects readable list JSON with explicit list deletion and grant cleanup. Handle the legacy singleton claim and any duplicate plaintext left after a prior claim. [Legacy workspace schema](../backend/migrations/0001_workspace.sql) · [Account schema](../backend/migrations/0002_accounts.sql) · [Sharing schema](../backend/migrations/0003_list_shares.sql)
- **Protect offline edits.** Clear a browser's readable cache, merge base, and pending guest transfer only after verified conversion. When an older offline device returns, require an upgrade and offer a local import of unique edits into the unlocked account before removing its plaintext.
- **Track historical exposure.** Inventory PostgreSQL backups and write-ahead logs, VM and disk snapshots, manual dumps, and earlier mail records. Record actual retention and whether each copy is managed, expired, or of unknown disposition. Report live migration and historical plaintext disposition separately. Do not infer erasure of delivered email or user-held exports.
- **Restore safely.** Keep an independently recoverable migration ledger outside the database restore point. Before exposing a restored service, reconcile its format and revision with the ledger and fence migrated accounts from plaintext endpoints. Exercise a restore containing both encrypted and dormant legacy accounts. Maintain an operator disclosure inventory listing available metadata and ciphertext, retained plaintext exceptions, and content for which YouDo holds no decryption key.

## Communication and interface design

Apply the owner's **Global agent instructions / UI design defaults** and the established YouDo design guidance. Write for the user's decision: describe the action, explain its consequence, and give the next available step. Reserve cryptographic terminology for the engineering document and support details where it changes a decision. Use stable action labels, descriptive headings, and short sentences. [YouDo product design](../DESIGN.md) · [UI design reference cited in the owner's instructions](https://gist.github.com/birep/bb865b2799d3f86d55fde62d7911afbb)

Keep the task list as the main workspace. Put device and recovery controls in **Data settings** and access requests in the existing sharing dialog. Use YouDo's slate text, deep teal accent, existing modal and focus patterns, and accessible contrast. Announce actionable status to assistive technology. Animate only while work is running. Use space and dividers to group controls, and use icons only when they clarify an action.

| Decision | User-facing language |
| --- | --- |
| Save recovery material | **Save your recovery code.** “Use this code if you lose access to your devices. If you lose the code and every approved device, your tasks cannot be recovered.” |
| Open on a new device | **Unlock your workspace.** Offer **Approve from another device** and **Use recovery code**. |
| Approve a request | **Approve access.** “This account will be able to read and edit this list.” Identify the requesting account beside the action. |
| Remove a member | **Remove access.** “They’ll lose access to future changes. They may have saved an earlier copy.” |
| Handle failed verification | **Couldn’t open this update.** “Your saved edits are still on this device.” Offer **Try again** and retain the last verified copy. |

## Acceptance tests and rollout

1. **Test the disclosure claim.** Seed staging with unique markers in every content field. Sync, share, edit, export a server backup, and restore it. Inspect network payloads, PostgreSQL, logs, SMTP2GO requests, and restored backups for those markers and usable decryption keys. Attempt to decrypt using the collected operator material. Repeat with a known legacy account as a positive control for the search. Record all metadata actually recovered.
2. **Test cryptographic and account boundaries.** Cover protocol vectors, corrupted records, wrong recipients, cross-account substitutions, unexpected key changes, stale revisions and generations, and a session without an approved device. Exercise enrollment, recovery after losing all devices, mistyped recovery codes, revoked-device writes, and failure during rotation.
3. **Test collaboration and compatibility.** Cover forwarded and expired invitations, duplicate approvals, revocation during an offline edit, and removal followed by another collaborator’s successful edit. Run the shared workspace fixtures through an encryption round trip. Exercise conflicting steps, cross-list recurrence, task moves, search, reminders, guest import, readable and encrypted exports, account switching, and a valid workspace near the size limit.
4. **Test migration and recovery operations.** Interrupt each migration phase, introduce concurrent edits, restart an old client, return from an offline browser with unique changes, and restore a backup older than cutover. Verify that legacy exceptions remain visible to operators and that restored plaintext is inaccessible through migrated accounts. Test the unlock, migration, and approval screens using keyboard navigation, a screen reader, and a narrow viewport.
5. **Release in stages.** Obtain independent review of the protocol, selected libraries, recovery path, and migration. Pilot with test accounts and perform the restore drill before enabling new accounts, followed by owner-driven migration. If rollout pauses, preserve the encrypted read and recovery path for migrated accounts. Report migration progress and failures using counts and error categories that contain no workspace content, request tokens, or secrets.
