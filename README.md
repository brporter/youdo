# YouDo

## Summary

Use YouDo to manage tasks in a browser, on iPhone or on iPad. Keep work on
one device or sign in to sync it. Use the website to share lists.

## First task

Choose guest access, open **Today** and add a task. Reopen YouDo and look
for it in **Inbox**. Before clearing local data, open **Data settings**
and export a backup. Anyone with the file can read the tasks and notes.

## Development

- [Run and test YouDo](TESTING.md) with PostgreSQL, Rust and Node, or use Xcode for iOS.
- [Sign commits and report iOS results](docs/local-verification.md) before review.
- [Configure sign-in](docs/sign-in.md) to test accounts across devices.
- [Review the mobile design](docs/history/ios-app.md) and [remaining release work](docs/todo/ios-release.md).

## Operations

- [Deploy the container](deploy/vm/README.md) and [configure accounts](deploy/vm/AUTH.md).
- [Check sync and restore data](deploy/vm/ITEM-SYNC.md).
- [Export metrics and traces](docs/telemetry.md).

Read [AGENTS.md](AGENTS.md) before contributing.
