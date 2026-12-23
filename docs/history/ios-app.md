# iPhone and iPad design history

## Summary

The [original design](https://github.com/brporter/youdo/blob/1043460e4b9def2df168663b6bf5a488845397ed/docs/history/ios-app.md)
started with a task that survives relaunch without an account. Use the
[FigCraft prototype](ios-app.figcraft) to review the intended experience.
The prototype includes [unfinished sharing flows](../todo/ios-release.md).

## Current app

- The app targets iOS and iPadOS 18 or later
  (`ios/YouDo.xcodeproj/project.pbxproj:245,286`). The relaunch test checks
  that a new task appears once in Inbox (`ios/YouDoUITests/WorkspaceTests.swift:51-74`).
- YouDo keeps device and account data in separate SQLite files
  (`ios/YouDo/GuestStore.swift:9-24`). Data settings supports JSON backup
  and import review (`ios/YouDo/DataSettings.swift:104-112,159-164`).
- The app supports Apple, Google and Microsoft
  (`ios/YouDo/ProviderSignIn.swift:26-54`). It uses [item sync](item-level-updates.md)
  for account data (`ios/YouDo/SyncCoordinator.swift:130-155`).
  Follow the [test guide](../../TESTING.md#iphone-and-ipad) for setup.

## Prototype paths

In FigCraft, choose **Present** and select a starting point. System frames
show where iOS handles a prompt or file selection.

| Page | Representative paths | What to verify |
| --- | --- | --- |
| Start and sign in | `welcome → today → capture → saved → lists → inbox → task` and `returning → apple or microsoft → today` | Guest capture belongs to Inbox and Today. Either identity provider returns to Today. Cancel returns to the sign-in choices. |
| Plan and complete | `empty → capture → today → detail → step → edited` and `today → suggest → suggested → planned` | Set Today and a due date independently. Test steps, list moves, reminder permission and denial, completion, recurrence, and reopening. |
| Lists and search | `today → lists → list → options` | Create and rename lists, group and reorder, search, and choose what happens to tasks before deleting a list. |
| Share a list | Owner `owner → invite → sent → manage`. Recipient `mail → signin → join → shared`. Owner `manage → member → remove → revoked`. | The recipient accepts the invitation using the account shown in the app. Owner management shows invitations and collaborators. Try the expired link and removed access flows. |
| Data settings | `settings → transfer → merged`, `settings → conflict → resolved`, `settings → export → files → saved`, `settings → restore → preview`, and `settings → delete → reauth → finaldelete` | Review a device-task transfer, keep a local or synced version, cancel exports, preview imports, and verify deletion status after reauthentication. |
| iPad and accessibility | `wide → detail`, `wide → add → added`, and the `compact` and `large` starting points | Keep list and task selection across width and rotation changes. Exercise the compact back path and ensure large-text controls remain reachable. |
