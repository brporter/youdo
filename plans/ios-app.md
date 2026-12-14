# YouDo for iPhone and iPad

Build a native, local-first SwiftUI task manager for iOS and iPadOS 18 and later. The first milestone is to choose **Use on this device**, add “Buy coffee” to Today, quit the app, and find the task again in Today and Inbox. The public release also includes cross-device sync, sign-in with Apple and Microsoft, list sharing, optional notifications, and account deletion. [Open the editable FigCraft prototype](ios-app.figcraft)

## Starting points

The website is the reference for task behavior, offline reconciliation, guest import, invitation redemption, and revision-checked workspace saves. Both clients use the same account and workspace API. Native sign-in uses the configured Apple and Microsoft providers. Native list sharing, invitation links from Mail, and public distribution are implementation and release milestones. [Product behavior](../DESIGN.md) · [Server routes](../backend/src/main.rs) · [Test instructions](../TESTING.md)

Use the Xcode project under `ios/` with an app target and UI test target. Keep domain operations separate from SwiftUI views so the same fixtures can exercise the site's and app's task behavior. On this development machine set `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer` for Xcode commands. Choose an installed simulator with `xcrun simctl list devices available`. Use the Apple Developer team's registered bundle ID when testing associated domains. Store signing and App Store credentials outside the repository. [Xcode project](../ios/YouDo.xcodeproj)

## Walk the wireframes

Open `ios-app.figcraft` in FigCraft. Each page has named prototype starting points. Use Present and select the matching starting point. The letter or word before the dot in a frame name identifies it below. System sign-in, keyboard, notification, and Files frames show where iOS takes over.

| Page | Representative paths | What to verify |
| --- | --- | --- |
| Start and sign in | `welcome → today → capture → saved → lists → inbox → task` and `returning → apple or microsoft → today` | Guest capture belongs to Inbox and Today. Either identity provider returns to Today. Cancel returns to the sign-in choices. |
| Plan and complete | `empty → capture → today → detail → step → edited` and `today → suggest → suggested → planned` | Set Today and a due date independently. Test steps, list moves, reminder permission and denial, completion, recurrence, and reopening. |
| Lists and search | `today → lists → list → options` | Create and rename lists, group and reorder, search, and choose what happens to tasks before deleting a list. |
| Share a list | Owner `owner → invite → sent → manage`. Recipient `mail → signin → join → shared`. Owner `manage → member → remove → revoked`. | The recipient accepts the invitation using the account shown in the app. Owner management shows invitations and collaborators. Try the expired link and removed access flows. |
| Data settings | `settings → transfer → merged`, `settings → conflict → resolved`, `settings → export → files → saved`, `settings → restore → preview`, and `settings → delete → reauth → finaldelete` | Review a device-task transfer, keep a local or synced version, cancel exports, preview imports, and verify deletion status after reauthentication. |
| iPad and accessibility | `wide → detail`, `wide → add → added`, and the `compact` and `large` starting points | Keep list and task selection across width and rotation changes. Exercise the compact back path and ensure large-text controls remain reachable. |

## Navigation and screen behavior

On iPhone, start in Today. **Lists** opens the sidebar and selecting a list returns to the task view. Open tasks in a navigation stack and present creation, list options, and settings as sheets or dialogs when the scope is temporary. On iPad, use an adaptive `NavigationSplitView` with a sidebar and task view. Keep the selected list and task ID when the window narrows or returns to regular width. Use stable IDs for selection and clear a selection when its record is removed.

| Screen | Normal behavior | Cancellation and failures |
| --- | --- | --- |
| Welcome and sign-in | Offer **Use on this device**, **Continue with Apple**, and **Continue with Microsoft** when account features are configured. On successful sign-in open the account workspace. | Cancelling returns to the initiating screen. Preserve guest edits and any pending invitation. Restore focus to the initiating button. |
| Today and capture | Save titles quickly. Use Inbox for the home list when capturing in Today. Show the saved task immediately in its projections. | Keep entered text when saving fails. Display the next available action beside the error. |
| Task detail and planning | Edit titles, notes, steps, list, priority, Today selection, due date, reminders, and recurrence. Confirm when reopening a recurring task would remove an untouched successor. | Keep independent edits made elsewhere. Surface a conflict when both versions change the same field. Return focus to the edited row after save. |
| Lists, groups, and search | Create, rename, sort, regroup, and reorder using stable IDs. Ungrouping retains lists. Search local titles, notes, and steps. | Offer move up and down actions alongside drag. Retain the query after opening a result. Confirm a task destination or deletion before deleting a list. |
| Sharing | Owners send email invitations for custom lists and manage existing invitations and collaborators. Recipients sign in, review the current account, and choose **Accept invitation**. Open the shared list only after the server confirms access. | Keep the email or task draft on failure. Explain expired invitations and removed access. Preserve a user's unsent draft for deliberate copying if access is removed. |
| Data settings | Offer device-task import, JSON import and export, sign-out, and account deletion. Keep the original device-only workspace after adding its tasks to an account. | Preview import before writing. Ask for confirmation before irreversible actions. Wait for server confirmation before showing account deletion success. |

Follow the owner's **Global agent instructions / UI design defaults** and the site's established typography, spacing, restrained color, and copy. Use the deep teal accent for primary actions and native controls where they carry platform meaning. Keep the task list the main surface. Use a divider or spacing to group related items. Show statuses that identify an action or an exception. [YouDo design guidance](../DESIGN.md) · [Owner's UI reference](https://gist.github.com/birep/bb865b2799d3f86d55fde62d7911afbb)

Give the checkbox, title, and priority control distinct VoiceOver labels and actions. Use a minimum 44 × 44 pt target. At larger Dynamic Type sizes, wrap metadata and put secondary actions below the title. Restore accessibility focus after dialogs. Announce completion and Undo, support keyboard navigation and Escape, and respect Reduce Motion. Keep status copy concrete, such as “Couldn’t sync. Your edits are saved on this device.”

## Task behavior and persistence

1. **Local saves.** Write the workspace before reporting success. Keep device-only data and each account's data separate. Reopen the saved workspace on launch and use the latest local account copy when the server is unavailable. Retain a failed composer's draft.
2. **Task semantics.** Today includes tasks explicitly selected for Today and tasks due today. A Today selection and a due date stay independent. Match the website's sorting, overdue grouping, list moves, completion, and recurrence. Preserve task IDs, step IDs, successor links, and manual order.
3. **Account sync.** Read the server revision and workspace. Keep the last confirmed server copy as the merge base. Merge independent local and remote changes. Save against the current revision. After a conflict or a lost response, fetch again and determine which edits the server has already received. Maintain edits made during a save. For incompatible changes, offer **Keep this device version** and **Use synced version**. Recheck for changes before saving the chosen version.
4. **Guest import.** Open the destination account first. Preview task and list counts and ask before adding them. Keep duplicate imports from creating duplicate tasks and preserve conflicting versions as copies. Leave the device-only workspace available if the user cancels or signs out.
5. **Reminders.** Request notification permission when the user first saves a reminder. Schedule pending local notifications with generic lock-screen text. Recalculate on foreground, date changes, edits, completion, undo, deletion, and sign-out. If permission is declined, save the reminder and show it in the app. A notification tap opens the task after the workspace loads, provided the task still exists and belongs to an accessible list.
6. **JSON interchange.** Use the same workspace shape as the website. Validate IDs, dates, links, and task shape, and show a count preview before import. Export through Files with a clear filename. Keep imports reversible where the existing Undo behavior allows.

Keep shared task examples in the workspace contract fixtures. Check results in both clients before adding new branches to the mobile behavior. [Task operations](../src/tasks.js) · [Web reconciliation](../src/sync.js) · [Swift workspace model](../ios/YouDo/Workspace.swift) · [Contract fixtures](../tests/fixtures/workspace-contract.json)

## Architecture and network contract

| Component | Responsibility |
| --- | --- |
| SwiftUI views | Present task projections, drafts, confirmations, and error states. Send typed intents to the model. Preserve selection and drafts through changes of layout. |
| Workspace model and local store | Validate and save state, preserve the last synced base and pending edits, run reconciliation, and isolate account and device workspaces. Make changes visible after the local write succeeds. |
| Native account service | Start the platform authentication session, validate callback host, path, and state, exchange the short-lived code once, and keep the resulting YouDo session in Keychain. Use the existing revision-checked workspace contract. Cancel work when a session ends. |
| YouDo server | Map the verified provider, issuer, and subject to the same account used on the web. Validate the session and expected account on every request. Enforce ownership and revisions on writes. Manage invitations and account deletion. |
| Platform adapters | Handle notifications, Files, links, and system sign-in. Validate links and resume the original action after sign-in. Keep credentials, invitation links, task contents, and exported data out of diagnostics. |

| Capability | API and behavior |
| --- | --- |
| Sign in | Start at `/auth/native/{provider}` and receive the approved HTTPS callback at `/auth/native/complete`. Exchange the one-time code with its verifier at `POST /api/v1/native-session`. Handle a cancelled browser sheet separately from a failed exchange. |
| Fetch and save | Use `GET /api/workspace` to fetch `{ revision, workspace }`. Use `PUT /api/workspace` with `{ baseRevision, workspace }`. Send the native session and expected account ID on both. On `401` ask the user to sign in again. On `409` fetch and compare the latest revision. On an outage keep the saved local edits. |
| Share and join | Use the existing `/api/shares` operations for catalog, invitation, acceptance, shared-list updates, and removal when native access is added. An invitation is usable once, expires after seven days, and grants access to the signed-in account that accepts it. Keep collaborator writes scoped to their shared list and apply the server's revision and permission checks. Use the address the owner invited in the management list. |
| Sign out and account deletion | Revoke the native session. For deletion, verify the same provider identity through `/auth/delete/complete` and confirm the server outcome with the stored receipt. Remove the local account cache and credentials after confirmation. Handle interrupted confirmation, expired receipts, and Apple credential-revocation results. |

Use a staging host for the native account feature. Configure the claimed HTTPS completion paths and verify the associated-domain file on the canonical host. Keep the existing web provider callback paths registered. Test that the same Apple or Microsoft identity resolves to one account across platforms. Account matching uses the provider identity. For invitations from Mail, validate the YouDo link before presenting acceptance and keep a browser fallback for people without the app. Publish and test the associated-domain rules before enabling native link handling.

## Implementation order and release checks

| Milestone | Work and completion criteria |
| --- | --- |
| 1. Review the wireframes | Walk the paths on a compact phone and regular-width iPad. Confirm screen copy, cancellation destinations, accessibility focus, and which screens are provided by iOS. |
| 2. Verify device-only tasks | Capture a task, terminate, and relaunch. Verify it appears once in Today and Inbox. Simulate a failed save and confirm the composer retains the title. |
| 3. Match web task behavior | Exercise recurring tasks, reopening, suggestions, independent dates, steps, search, lists, groups, and reminders. Compare results with the shared workspace fixtures. |
| 4. Verify account sync in staging | Create an account on iPhone and reopen it on the web. Edit offline on iPhone and sync to iPad. Interrupt a save before and after the server commit. Verify account switching, session expiry, conflict choices, and guest import. |
| 5. Add and test native sharing | Walk invitation delivery, acceptance, edits, expiration, and removal across website and app. Test links from Mail before and after sign-in. Verify browser fallback and rejection of another list's IDs or a revoked collaborator's edit. Exercise JSON backup restore and interrupted account deletion. |
| 6. Pilot and publish | Use TestFlight with new, returning, and device-only users. Verify Apple and Microsoft provider flows, notifications while the app is closed, VoiceOver, Dynamic Type, keyboard navigation, and compact iPad widths on physical devices. Prepare App Store privacy information, account-deletion instructions, review access, screenshots, and signing and distribution settings. |

Keep the minimum OS, current OS, compact iPhone, regular iPad, and narrow iPad test results with the release handoff. Record any staging checks that still need a real provider account, configured domains, or physical devices.
