# iOS sharing and release

## Summary

Add native list sharing and verify the app on physical devices before
distribution. Use the [prototype](../history/ios-app.md) for the intended
flows and the [test guide](../../TESTING.md#iphone-and-ipad) for current checks.

## List sharing

- Let owners invite collaborators, cancel invitations and remove access.
  Show accepted lists and sync edits within each list. The invitation
  routes currently require a browser session (`backend/src/sharing.rs:42-48`,
  `backend/src/auth.rs:228-242`). Add native session support and test both paths.
- Open invitations from Mail before and after sign-in. Show the receiving
  account before acceptance. Keep the website as a fallback.
- Test expiration, repeated acceptance, access removal and edits that
  reference another list. Check delivery and edits in both directions
  against [website sharing](../../deploy/vm/README.md#invitation-mail).

## Device tests

- Use TestFlight with new, returning and device-only users. Verify Apple,
  Google and Microsoft sign-in, JSON restore and interrupted deletion.
- Check reminders with the app closed. Test VoiceOver, Dynamic Type,
  keyboard navigation and narrow iPad windows.

## App Store

Confirm signing and distribution settings. Prepare privacy disclosures,
account deletion instructions, reviewer access and screenshots.
