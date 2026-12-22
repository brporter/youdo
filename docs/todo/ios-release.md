# Native sharing and release

See the [original design](../history/ios-app.md) and [testing instructions](../../TESTING.md).

- Walk invitation delivery, acceptance, edits, expiration, and removal across website and app. Test links from Mail before and after sign-in. Verify browser fallback and rejection of another list's IDs or a revoked collaborator's edit. Exercise JSON backup restore and interrupted account deletion.

- Use TestFlight with new, returning, and device-only users. Verify Apple and Microsoft provider flows, notifications while the app is closed, VoiceOver, Dynamic Type, keyboard navigation, and compact iPad widths on physical devices. Prepare App Store privacy information, account-deletion instructions, review access, screenshots, and signing and distribution settings.
