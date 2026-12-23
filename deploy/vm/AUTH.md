# Accounts and access

## Summary

Configure sign-in for the website and iOS, then verify that each account
can access only its own data and lists others share with it.

## Provider setup

Use the [provider checklist](../../docs/sign-in.md) for callbacks, credentials
and native clients. Pass settings through the app service and recreate it.
The server skips providers without credentials and rejects incomplete web
credentials (`backend/src/oidc.rs:225-235`). Apple supports a mounted signing
key or static secrets (`backend/src/oidc.rs:157-185`).

Keep the issuer and registration stable. The server identifies people by
provider, issuer and subject (`backend/src/auth.rs:144-163`). Matching email
addresses alone never combine accounts.

## Session checks

- Check `/api/session` in a fresh browser profile. Verify the provider
  list and sign in. Repeat in another profile with a different account.
  Create a private task and confirm only its owner sees it.
- Browser sign-in can queue local tasks for transfer (`src/useSession.js:34-40`).
  Check **Data settings → Add device tasks to account** for a manual
  transfer (`src/DataDialog.jsx:24-40`). Anyone with access to the browser
  profile may see local data.
- Sign out of YouDo on shared devices. Browser and native sessions last
  seven days unless YouDo revokes them sooner (`backend/src/auth.rs:182-195`,
  `backend/src/auth/native.rs:108-123`). Provider logout alone leaves the
  YouDo session intact.

## Request checks

The server checks the browser cookie and compares `X-YouDo-Account` with
the session account to catch stale tabs. Protected browser writes also
require the configured origin (`backend/src/auth.rs:214-243`). Native sync
uses a YouDo bearer token and the same account check
(`backend/src/auth/native.rs:135-163`).

The browser callback consumes a short-lived sign-in attempt
(`backend/src/auth.rs:365-379,431-451`). Keep secrets, cookies, authorization
headers and callback query strings out of logs. Forward the original
`Origin` and [WebSocket headers](ITEM-SYNC.md#live-updates).

## Account changes

Before [linking accounts](../../docs/sign-in.md#account-merges), sync each
device and export a backup. Disconnecting a provider cannot split merged
data. Test deletion with a disposable account. Confirm that old sessions
lose access, then check any exports and backups separately.
