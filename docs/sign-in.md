# Apple and Google sign-in checklist

Use development provider registrations and disposable accounts first.
Microsoft browser credentials are independent of these settings.
Keep secrets in `~/.config/youdo-local/local-auth.env` on the Mac and
`/opt/youdo/.env` on the production VM. Never put secrets in Xcode or Git.

## 1. Register the exact web callbacks

| Provider | Development | Production |
| --- | --- | --- |
| Apple | `https://local.getyoudo.com/brporter/auth/apple/callback` | `https://getyoudo.com/auth/apple/callback` |
| Google | `https://local.getyoudo.com/brporter/auth/google/callback` | `https://getyoudo.com/auth/google/callback` |

For a different VM login, replace `brporter` throughout. The VM strips that
prefix before forwarding. Keep the prefix in every public return URL.
The host is shared across developers, including cookies and browser storage.
Use only trusted tunnels and test data. Use separate hosts for isolation.

## 2. Configure Apple

1. In [Apple Developer](https://developer.apple.com/account/resources/identifiers/list), select the explicit App ID for `com.getyoudo.ios`.
   Enable **Sign in with Apple** as the primary App ID and **Associated Domains**.
   Refresh the provisioning profiles. Select the matching team in Xcode.
2. Create or select a [Services ID](https://developer.apple.com/help/account/capabilities/configure-sign-in-with-apple-for-the-web).
   Enable Sign in with Apple, associate the same primary App ID, add
   `local.getyoudo.com` as the domain and register the development Apple
   callback above. Repeat for production with `getyoudo.com`. Keep existing
   production identifiers to preserve users’ identities.
3. Under **Keys**, create a Sign in with Apple key for the primary App ID.
   Store the downloaded `.p8` outside the checkout. Record the key ID and team ID.
4. Generate separate web and iOS client secrets from the repository root.
   Replace the arguments with the real IDs and path.

   ```sh
   mkdir -p -m 700 ~/.config/youdo-local
   node scripts/apple-secrets.mjs TEAM_ID KEY_ID SERVICES_ID /private/path/AuthKey.p8
   ```

   Copy the four entries from the private output file into the environment
   file, replacing earlier Apple values. Keep the file mode at 600. Rotate
   both tokens before the printed 90-day expiry and recreate the container.

   | Variable | Value |
   | --- | --- |
   | `YOUDO_APPLE_CLIENT_ID` | Web Services ID |
   | `YOUDO_APPLE_CLIENT_SECRET` | Signed token for the Services ID |
   | `YOUDO_APPLE_IOS_CLIENT_ID` | `com.getyoudo.ios` |
   | `YOUDO_APPLE_IOS_CLIENT_SECRET` | Signed token for the bundle ID |
5. Set `YOUDO_IOS_APP_ID` to the complete signed application identifier on
   the server that owns the host association file. The [shared host](https://local.getyoudo.com/.well-known/apple-app-site-association)
   currently lists `HKZTL8G4EG.com.getyoudo.ios`. Verify the signed identifier
   matches. Debug uses `webcredentials:local.getyoudo.com` and Release uses
   `webcredentials:getyoudo.com`. The file belongs at the host root.

## 3. Configure Google

1. In [Google Auth Platform](https://console.cloud.google.com/auth/overview), choose a project. Configure Branding, Audience and Data Access. Add
   test users for external testing. YouDo uses identity and email only.
2. Create a **Web application** OAuth client. Register the development
   Google redirect URI from step 1. Copy the ID to `YOUDO_GOOGLE_CLIENT_ID`
   and the secret to `YOUDO_GOOGLE_CLIENT_SECRET`.
3. In the same project, create an **iOS** client for `com.getyoudo.ios`.
   Set `YOUDO_GOOGLE_IOS_CLIENT_ID` to the iOS client ID. The web client ID
   is also the server audience for [native Google sign-in](https://developers.google.com/identity/sign-in/ios/backend-auth).
4. Copy the [reversed iOS client ID](https://developers.google.com/identity/sign-in/ios/start-integrating)
   into the ignored file `ios/SignIn.local.xcconfig`. For example, the iOS ID
   `123-abc.apps.googleusercontent.com` becomes

   ```xcconfig
   GOOGLE_REVERSED_CLIENT_ID = com.googleusercontent.apps.123-abc
   ```

   Rebuild the app. Supply the production value as an Xcode build setting
   when archiving. Missing or mismatched schemes use browser sign-in.
5. Before production, register the production URI, complete any verification
   Google requires and publish the consent configuration.

## 4. Start the tunnel and test

1. Follow [the development tunnel instructions](../TESTING.md#test-a-local-backend-through-an-ssh-tunnel).
   Recreate the Compose workspace after changing credentials. Start Rust,
   then run `./scripts/dev-tunnel.sh brporter`.
2. Check `https://local.getyoudo.com/brporter/api/session` in a private
   browser. The `providers` list shows web sign-ins. The `ios` list shows
   enabled native clients. Only public IDs should appear.
3. Open `ios/YouDo.xcodeproj`. In the Debug scheme add the launch argument
   `-YouDoAccountOrigin https://local.getyoudo.com/brporter` without a trailing
   slash. Run a signed simulator build. Test a physical iPhone for Apple
   account prompts, biometrics, associated domains and Microsoft Authenticator.
4. Sign in on the web, create a task, then sign in with the same provider
   on iOS. Confirm the task syncs both ways. Test Apple Hide My Email,
   repeat sign-in, cancellation, logout, app restart and account switching.
5. Test two separate accounts. Sync every device and export backups first.
   In **Data settings → Manage sign-in methods**, connect a provider,
   verify both identities and review the counts. Cancel once and check both
   workspaces. Repeat and confirm. Verify either sign-in opens the combined
   workspace and an unrelated account cannot read it. Check shared lists
   from a third account. Test removing a method from a different sign-in.
6. Delete only a disposable account. Apple confirmation takes priority when
   linked, so the server can revoke Apple access. Disconnect the tunnel.

## Microsoft native option

Add the iOS platform to the existing Entra registration. Register
`msauth.com.getyoudo.ios://auth` and set `YOUDO_MICROSOFT_IOS_CLIENT_ID`
equal to `YOUDO_MICROSOFT_CLIENT_ID`. Test personal, work and school accounts.
Leave the iOS ID unset to use browser sign-in. See [MSAL setup](https://learn.microsoft.com/en-us/entra/msal/objc/single-sign-on-macos-ios).

## Rollout and recovery

Back up PostgreSQL and drain older server versions before allowing links.
Migration 0009 preserves account IDs and adds one identity per existing account.
Email is learned on later sign-in. Matching verified emails can suggest linking.
Every change still requires both provider proofs and explicit confirmation.

An account accepts one identity per provider. Admin accounts, pending deletions
and overlapping providers block consolidation. Combined workspaces must fit the
existing 1,500,000-byte limit. The current account survives. Other sessions
expire. Offline edits on the retired account need export before merging.
If confirmation is interrupted, retry it within ten minutes or check the
linked methods. A committed merge cannot be undone by disconnecting a method.

To pause two-workspace merges without interrupting sign-in, run
`UPDATE sync_deployment SET account_merges=false WHERE singleton`. Set it
back to true after verification. Avoid running an old single-identity server
against a database that has linked accounts.
