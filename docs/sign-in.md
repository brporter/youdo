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

### How the identifiers fit together

YouDo uses one primary App ID for Sign in with Apple. Native iOS uses the
existing Xcode bundle ID as its client ID. Each website uses a Services ID
as its client ID. Associate each Services ID directly with the primary App ID.

```text
com.getyoudo.ios                  Primary App ID (iOS)
├── com.getyoudo.web              Production Services ID
│   └── getyoudo.com
└── com.getyoudo.web.dev          Development Services ID
    └── local.getyoudo.com
```

The Services IDs above are suggestions. Keep existing registrations. Separate
IDs keep development callbacks out of the production registration. Apple also
allows one Services ID to cover both hosts. In that case, register both domains
and both return URLs under that ID and use it in both environments.

Grouping lets the same Apple Account open the same YouDo workspace on web
and iOS within one environment, even with Hide My Email. Development and
production have separate databases. Connecting Google or Microsoft still
requires proof of both sign-ins.

### Register the primary App ID

1. Open [Apple Developer → Certificates, Identifiers & Profiles → Identifiers](https://developer.apple.com/account/resources/identifiers/list)
   under the team that signs YouDo. Select **App IDs** and find `com.getyoudo.ios`.
2. If missing, choose **+ → App IDs → App → Continue**. Enter `YouDo` as the
   description, select **Explicit** and enter `com.getyoudo.ios` as the bundle ID.
3. Enable **Sign in with Apple** and **Associated Domains**. For a new ID,
   choose **Continue → Register**, then reopen it. Under **Sign in with Apple**,
   choose **Edit → Enable as a primary App ID** and save.
4. Select the same team in Xcode and refresh the provisioning profiles.

### Enable Sign in with Apple on the web

Follow [Apple’s web registration steps](https://developer.apple.com/help/account/capabilities/configure-sign-in-with-apple-for-the-web)
for each Services ID.

1. In **Identifiers**, choose **+ → Services IDs → Continue**. Enter a
   description such as `YouDo Web` and the unique identifier from the diagram.
   Choose **Continue → Register**. Skip creation if the ID already exists.
2. Filter **Identifiers** by **Services IDs**, open the registration, select
   **Sign in with Apple**, then choose **Configure**.
3. Select `com.getyoudo.ios` as the **Primary App ID**. Under **Website URLs**, enter
   the hostname alone in the domain field. For the return URL, paste the
   matching full Apple HTTPS callback from section 1, including the developer
   path for the tunnel. For a shared Services ID, separate entries with commas.
4. Choose **Done → Continue → Save**. Reopen the Services ID and
   verify the primary App ID, domains and return URLs.

### Generate credentials and enable the backend

1. Under **Keys**, choose **+**, name the key, enable **Sign in with Apple**
   and choose **Configure**. Select the primary App ID, save and register.
   One key for this group can sign the client secrets for iOS and each website.
   Store the downloaded `.p8` outside the checkout. Record the key ID and team ID.
2. Set `YOUDO_APPLE_TEAM_ID`, `YOUDO_APPLE_KEY_ID`, `YOUDO_APPLE_CLIENT_ID`
   (environment Services ID) and `YOUDO_APPLE_IOS_CLIENT_ID=com.getyoudo.ios`
   in the server environment file. Use separate keys per environment.
3. Mount the key read-only. Both Compose overrides set
   `YOUDO_APPLE_PRIVATE_KEY_PATH=/run/secrets/apple-signin.p8`.

   - For the tunnel, save the key as `~/.config/youdo-local/apple-signin.p8`.
     Restrict access to the developer. Append `-f .devcontainer/compose.apple.yaml`
     after the tunnel file in the [Compose commands](../TESTING.md).
   - On the VM, install the key at `/opt/youdo/secrets/apple-signin.p8`
     with owner `10001:10001` and mode `0400`. Copy
     [compose.apple.yaml](../deploy/vm/compose.apple.yaml) to `/opt/youdo`.
     Include `-f compose.yaml -f compose.apple.yaml` on each Compose command
     using the actual base filename.

The backend loads the key once. It signs a five-minute token per client on
demand and renews on the first request in the last minute or later.
Any signing setting requires the complete configuration. Signing takes
precedence over static tokens. To roll back, remove all three signing settings
and the override, restore valid static credentials and recreate the service.

### Legacy credentials during rollout

Keep existing static credentials until production verification.

1. For static-only deployments, run the helper once per environment. Replace `SERVICES_ID` with the
   matching web identifier, such as `com.getyoudo.web.dev` for the tunnel.
   The helper signs a separate token for each client ID.

   ```sh
   mkdir -p -m 700 ~/.config/youdo-local
   node scripts/apple-secrets.mjs TEAM_ID KEY_ID SERVICES_ID /private/path/AuthKey.p8
   ```

2. For browser sign-in, copy the first two settings below from the generated
   file into the server environment file. Add the other two together for
   native iOS. Keep file permissions at 600. Rotate the tokens before the
   printed 90-day expiry and recreate the container after each change.

   | Variable | Value |
   | --- | --- |
   | `YOUDO_APPLE_CLIENT_ID` | Web Services ID |
   | `YOUDO_APPLE_CLIENT_SECRET` | Signed token for the Services ID |
   | `YOUDO_APPLE_IOS_CLIENT_ID` | `com.getyoudo.ios` |
   | `YOUDO_APPLE_IOS_CLIENT_SECRET` | Signed token for the bundle ID |

### Verify and rotate keys

1. Check `/api/session` under the site's base path. Look for `apple` in
   `providers`, then open **Sign in → Sign in with Apple** in a private
   browser. Confirm the callback returns to YouDo and a task survives logout
   and sign-in. Section 4 covers the tunnel and cross-platform test.

2. For iOS HTTPS callbacks, set `YOUDO_IOS_APP_ID` to the signed application identifier on
   the server that owns the host association file. The [shared host](https://local.getyoudo.com/.well-known/apple-app-site-association)
   currently lists `HKZTL8G4EG.com.getyoudo.ios`. Verify the signed identifier
   matches. Debug uses `webcredentials:local.getyoudo.com` and Release uses
   `webcredentials:getyoudo.com`. The file belongs at the host root.

3. Sign in through the tunnel on web and iOS. Repeat after five minutes
   without restarting the backend. Delete a disposable account and check
   Apple access was revoked. Repeat in production before removing both
   static secret variables.
4. To replace a key, register a new key, replace the mounted file and key ID,
   then force-recreate the service. Verify both clients before revoking the
   old key in Apple Developer. Revoke a compromised key immediately.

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
