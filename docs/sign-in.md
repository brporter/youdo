# Provider sign-in

## Summary

Configure each provider separately, then verify that the same identity
opens the same workspace on the web and iOS. Start with development
registrations and disposable accounts.
Keep secrets in `~/.config/youdo-local/local-auth.env` on the Mac and
`/opt/youdo/.env` on the production VM. Never put secrets in Xcode or Git.

## Web callbacks

| Provider | Development | Production |
| --- | --- | --- |
| Apple | `https://local.getyoudo.com/brporter/auth/apple/callback` | `https://getyoudo.com/auth/apple/callback` |
| Google | `https://local.getyoudo.com/brporter/auth/google/callback` | `https://getyoudo.com/auth/google/callback` |
| Microsoft | `https://local.getyoudo.com/brporter/auth/microsoft/callback` | `https://getyoudo.com/auth/microsoft/callback` |

YouDo builds each callback from the origin, optional developer path and
provider name (`backend/src/main.rs:180-196`, `backend/src/oidc.rs:252-253`).
For a different VM login, replace `brporter` throughout. Configure the proxy to
strip that prefix before forwarding. Keep the prefix in every public return URL.
Developers share one origin, including cookies and browser storage.
Use only trusted tunnels and test data. Use separate hosts for isolation.

## Apple

### App and website IDs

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

### Web registration

Follow [Apple’s web registration steps](https://developer.apple.com/help/account/capabilities/configure-sign-in-with-apple-for-the-web)
for each Services ID.

1. In **Identifiers**, choose **+ → Services IDs → Continue**. Enter a
   description such as `YouDo Web` and the unique identifier from the diagram.
   Choose **Continue → Register**. Skip creation if the ID already exists.
2. Filter **Identifiers** by **Services IDs**, open the registration, select
   **Sign in with Apple**, then choose **Configure**.
3. Select `com.getyoudo.ios` as the **Primary App ID**. Under **Website URLs**, enter
   the hostname alone in the domain field. For the return URL, paste the
   matching URL from [Web callbacks](#web-callbacks), including the developer
   path for the tunnel. For a shared Services ID, separate entries with commas.
4. Choose **Done → Continue → Save**. Reopen the Services ID and
   verify the primary App ID, domains and return URLs.

### Signing key

1. Under **Keys**, choose **+**, name the key, enable **Sign in with Apple**
   and choose **Configure**. Select the primary App ID, save and register.
   One key for this group can sign the client secrets for iOS and each website.
   Store the downloaded `.p8` outside the checkout. Record the key ID and team ID.
2. Set `YOUDO_APPLE_TEAM_ID`, `YOUDO_APPLE_KEY_ID`, `YOUDO_APPLE_CLIENT_ID`
   (environment Services ID) and `YOUDO_APPLE_IOS_CLIENT_ID=com.getyoudo.ios`
   in the server environment file. Use separate keys per environment.
3. Mount the key read-only. The Compose overrides set
   `YOUDO_APPLE_PRIVATE_KEY_PATH=/run/secrets/apple-signin.p8`.

   - For the tunnel, save the key as `~/.config/youdo-local/apple-signin.p8`.
     Restrict access to the developer. Add `.devcontainer/compose.apple.yaml`
     to the [tunnel configuration](../TESTING.md#https-tunnel) via `COMPOSE_FILE`.
   - On the VM, install the key at `/opt/youdo/secrets/apple-signin.p8`
     with owner `10001:10001` and mode `0400`. Copy
     [compose.apple.yaml](../deploy/vm/compose.apple.yaml) to `/opt/youdo`.
     Include `-f compose.yaml -f compose.apple.yaml` on each Compose command
     using the actual base filename.

The overrides mount the key (`.devcontainer/compose.apple.yaml:1-9`,
`deploy/vm/compose.apple.yaml:1-14`). The backend loads the key once
(`backend/src/oidc/apple.rs:53-85`). It signs a five-minute token per client on
demand and renews on the first request in the last minute or later (`backend/src/oidc/apple.rs:10-12,95-104`).
Any signing setting requires the complete configuration. Signing takes
precedence over static tokens. To roll back, remove all three signing settings
and the override, restore valid static credentials and recreate the service.

### Static secrets

Keep existing static credentials until production verification.

1. For static-only deployments, run the helper once per environment. Replace `SERVICES_ID` with the
   matching web identifier, such as `com.getyoudo.web.dev` for the tunnel.
   The helper signs a separate token for each client ID
   (`scripts/apple-secrets.mjs:18-39`).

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
   and sign-in. Follow [Cross-device tests](#cross-device-tests).

2. Browser sign-in needs an HTTPS callback on the `YouDoAccountOrigin` host.
   Debug supports `local.getyoudo.com`. Release supports
   `getyoudo.com` (`ios/YouDo/Debug.entitlements:12-14`,
   `ios/YouDo/Release.entitlements:12-14`).

   The VM override sets `YOUDO_IOS_APP_ID` to the Apple team ID followed
   by a dot and the iOS bundle ID (`deploy/vm/compose.apple.yaml:4-8`).
   If the signed app uses a different prefix, set `YOUDO_IOS_APP_ID` in
   the Compose environment to the full signed application identifier.
   Other deployments must pass this setting directly to the app container.

   Recreate the container. YouDo serves the file when this setting has a value
   (`backend/src/main.rs:150-158,240-242`). If another server serves the
   file, update it there. Verify that the [production file](https://getyoudo.com/.well-known/apple-app-site-association)
   or [tunnel file](https://local.getyoudo.com/.well-known/apple-app-site-association)
   returns HTTP 200 and lists the identifier under `webcredentials.apps`.
   Native providers can still work when this file is missing.
3. Sign in through the tunnel on web and iOS. Repeat after five minutes
   without restarting the backend. Delete a disposable account and check
   whether YouDo revoked Apple access. Repeat in production before removing both
   static secret variables.
4. To replace a key, register a new key, replace the mounted file and key ID,
   then force-recreate the service. Verify both clients before revoking the
   old key in Apple Developer. Revoke a compromised key immediately.

## Google

1. In [Google Auth Platform](https://console.cloud.google.com/auth/overview), choose a project. Configure Branding, Audience and Data Access. Add
   test users for external testing. YouDo uses identity and email only.
2. Create a **Web application** OAuth client. Register the development
   Google URL from [Web callbacks](#web-callbacks). Copy the ID to `YOUDO_GOOGLE_CLIENT_ID`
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
   when archiving. The app checks the scheme before using Google
   (`ios/SignIn.xcconfig:1-3`, `ios/YouDo/ProviderSignIn.swift:48-54`).
5. Before production, register the production URI, complete any verification
   Google requires and publish the consent configuration.

## Microsoft

Create a [Microsoft Entra registration](https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app)
with a **Web** redirect from [Web callbacks](#web-callbacks). For work,
school and personal accounts choose the multi-tenant option that includes
personal accounts. Set `YOUDO_MICROSOFT_CLIENT_ID` to the application ID
and `YOUDO_MICROSOFT_CLIENT_SECRET` to the secret value. Record its expiry.

Match `YOUDO_MICROSOFT_TENANT` to the registration. Use `common` (default),
`consumers` for personal accounts, `organizations` for work or school,
or one directory GUID (`backend/src/oidc.rs:237-247`).

Add the iOS platform to the existing Entra registration. Register
`msauth.com.getyoudo.ios://auth` and set `YOUDO_MICROSOFT_IOS_CLIENT_ID`
equal to `YOUDO_MICROSOFT_CLIENT_ID`. Test personal, work and school accounts.
Leave the iOS ID unset to use browser sign-in. Check the host association
in [Verify and rotate keys](#verify-and-rotate-keys) before testing the browser flow.
See [MSAL setup](https://learn.microsoft.com/en-us/entra/msal/objc/single-sign-on-macos-ios).
The server rejects different Microsoft IDs (`backend/src/oidc.rs:191-201`).

## Cross-device tests

1. Follow [the development tunnel instructions](../TESTING.md#https-tunnel).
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
   the account includes Apple, so the server can revoke access. Check the deletion result and any
   manual revocation instructions (`backend/src/auth/deletion.rs:126-169`).
   Disconnect the tunnel.

## Account merges

Sync every device and export both workspaces before confirming. YouDo
blocks merges for admin accounts, pending deletions and overlapping
providers (`backend/migrations/0009_sign_in_methods.sql:48-60`).
The combined data must fit 1,500,000 bytes (`backend/src/main.rs:25`,
`backend/src/auth/merge.rs:71-73`).

The current account survives. YouDo moves identities and shares, removes
the incoming account and revokes other sessions
(`backend/migrations/0010_item_sync_only.sql:15-25`,
`backend/src/auth/links.rs:164-191`). If confirmation stops, check linked
methods before retrying. Removing a method cannot undo a merge.

To pause two-account merges, run
`UPDATE sync_deployment SET account_merges=false WHERE singleton`.
Restore `true` after verification
(`backend/migrations/0009_sign_in_methods.sql:46-55`).
