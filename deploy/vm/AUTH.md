# YouDo sign-in and workspace security

Visitors can use YouDo with browser-local storage. Signing in opens a private
synced workspace. Each account owns its lists, tasks, and groups. When a visitor signs in from the app, lists and tasks from that browser are
added to the authenticated account. Identical items are imported once, and
different versions of the same item are kept as copies. Workspaces
belonging to different providers stay separate, even when those accounts have
the same email address, until the user proves both identities and confirms
the change in Data settings. See the [configuration checklist](../../docs/sign-in.md).

## Register YouDo with Microsoft Entra

1. In the Microsoft Entra admin center, open **App registrations** and select
   **New registration**. Name the application **YouDo**.
2. For public sign-in with personal Microsoft accounts and work or school
   accounts, select **Accounts in any organizational directory and personal
   Microsoft accounts**. Use **Web** as the platform and enter the exact
   redirect URI `https://getyoudo.com/auth/microsoft/callback`.
3. Copy the **Application (client) ID** from the registration overview. Under
   **Certificates & secrets**, create a client secret. Copy the secret
   **Value** when it is displayed and record its expiration.
4. Keep implicit and public-client flows disabled. YouDo requests the
   OpenID Connect `openid` and `email` scopes. YouDo makes no Graph calls.
5. Set the following in the root-only `/opt/youdo/.env` on the VM. Copy the
   updated production Compose file before recreating the application container.

   ```dotenv
   YOUDO_BASE_URL=https://getyoudo.com
   YOUDO_MICROSOFT_TENANT=common
   YOUDO_MICROSOFT_CLIENT_ID=<application-client-id>
   YOUDO_MICROSOFT_CLIENT_SECRET=<client-secret-value>
   ```

6. Deploy the auth build and recreate the app so it picks up the environment.
   Select **Sign in** in the upper-right corner, then **Sign in with Microsoft**.
   Complete a round trip from the public site. Use two separate browser profiles to confirm
   that an item created under one identity is absent under the other.

If you want only personal accounts, select the personal-accounts registration
option and set `YOUDO_MICROSOFT_TENANT=consumers`. For one organization, set its
directory GUID and select the corresponding single-tenant registration option.
An organization's user consent or conditional access policy can still restrict
sign-in.

[Microsoft Entra app registration](https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app) · [Microsoft authorization-code flow](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow)

## Move the pre-account workspace

Before replacing the access-key release, export a JSON backup if a device has
unsynced edits. The database migration retains the original workspace. Sign in
to the account that should own it, then open
`https://getyoudo.com/#move-data` directly. Enter the existing
`YOUDO_ACCESS_KEY` in **Data settings**. This can succeed once, into an account
that has never saved to the server. Use a fresh browser profile without guest
lists for this migration to avoid importing guest items first.
Import any exported local edits into that account separately. Remove the old
key from the VM environment and recreate the container after the move.

## Optional providers

Each provider appears in the sign-in dialog only when both its client ID and
secret are configured. Preserve the existing provider's issuer and registration
after launch to keep its subject identifiers stable.

| Provider | Web callback | VM settings |
| --- | --- | --- |
| Google | `https://getyoudo.com/auth/google/callback` | `YOUDO_GOOGLE_CLIENT_ID` and `YOUDO_GOOGLE_CLIENT_SECRET` from a Google Web OAuth client |
| Apple | `https://getyoudo.com/auth/apple/callback` | `YOUDO_APPLE_CLIENT_ID` is the Services ID associated with a Sign in with Apple App ID. `YOUDO_APPLE_CLIENT_SECRET` is the client-secret JWT signed with the team's Sign in with Apple key. |

For Apple, register the site domain and return URL in the Services ID settings
and rotate the client-secret JWT before its expiration. The server accepts the
Apple cross-site form callback with a short-lived attempt cookie. Use the
confidential web client settings for each provider.

[Google OpenID Connect](https://developers.google.com/identity/openid-connect/openid-connect) · [Sign in with Apple for the web](https://developer.apple.com/help/account/capabilities/configure-sign-in-with-apple-for-the-web)

## Native iOS sign-in

With native client IDs configured, YouDo uses AuthenticationServices, Google Sign-In and MSAL. Browser fallback uses the existing web callbacks. HTTPS handoffs use `/auth/native/complete`, `/auth/link/complete` and `/auth/delete/complete`.

Set `YOUDO_IOS_APP_ID` to the signed app’s full application identifier, such as `ABCDE12345.com.getyoudo.ios`. The server uses it to serve the association at `https://getyoudo.com/.well-known/apple-app-site-association`. Include `webcredentials:getyoudo.com` in the signed app’s Associated Domains entitlement. [Apple’s HTTPS callback API](https://developer.apple.com/documentation/authenticationservices/aswebauthenticationsession/callback/https%28host%3Apath%3A%29) · [Apple’s associated domains setup](https://developer.apple.com/documentation/xcode/supporting-associated-domains) · [HTTPS callback association requirements](https://support.auth0.com/center/s/article/auth0-https-scheme-does-not-work-for-ios-universal-link)

## Security review

| Risk | Control |
| --- | --- |
| Provider JWT substitution or forged identity | The Rust server exchanges authorization codes or verifies challenge-bound native ID tokens. OIDC verification checks the signature, RS256, issuer, client audience, expiration and nonce. Microsoft tenant-independent authorities require an exact tenant issuer and issuer-scoped signing keys. Accepted identity is keyed by provider, issuer and subject. |
| Callback CSRF, replay or provider mix-up | A host-only browser cookie binds the state to a matching, expiring PostgreSQL attempt. The callback consumes it atomically and must use the intended provider. Microsoft and Google use S256 PKCE. Apple uses the confidential-client exchange and a one-time state and nonce with its cross-site form callback. |
| Using provider tokens against the app API | The API accepts a random 256-bit YouDo session token in a Secure, HttpOnly, host-only cookie. PostgreSQL stores its hash and expiry. Only the native sign-in endpoint accepts provider ID tokens. Workspace requests require the YouDo session. Sessions expire after seven days and logout revokes the server-side session. |
| Viewing or replacing another user's lists | SQL reads and writes select the account from the authenticated session. No caller-supplied account identifier grants access. The additional expected-account header catches stale browser tabs after someone changes the active account. Revision checks still protect simultaneous edits. |
| Cross-origin writes and accidental exposure | Workspace mutations and logout require the configured HTTPS `Origin`. Browser caches use distinct keys for guests and each account. The API sends `Cache-Control: no-store`. Keep the provider secrets out of images and logs. Avoid proxy access logs with OAuth callback query strings. |
| Login load and provider outages | Provider requests have timeouts, signing keys are refreshed after five minutes, and PostgreSQL bounds the number of pending attempts. A provider outage or recent unrecognized signing key can delay sign-in. Add an ingress per-IP rate limit if login traffic begins to affect capacity. |

Browser-local work is readable by someone with access to that browser profile.
The app does not automatically link identities across providers. An active
YouDo session lasts until logout or its own expiry even if a user signs out of
the provider. Google and Apple require configured credentials and their own
end-to-end acceptance checks before enabling either in production.

[Microsoft token validation](https://learn.microsoft.com/en-us/entra/identity-platform/access-tokens#validate-tokens) · [Microsoft identity claims validation](https://learn.microsoft.com/en-us/entra/identity-platform/claims-validation) · [OAuth 2.0 Security Best Current Practice](https://www.rfc-editor.org/rfc/rfc9700)
