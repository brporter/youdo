# Automate Sign in with Apple client secret renewal

Keep web and native iOS sign-in working without scheduled credential updates,
container restarts or app releases.

## Current behavior

[`scripts/apple-secrets.mjs`](../../scripts/apple-secrets.mjs) signs two client
secrets. The helper sets a 90-day lifetime. Today an operator must replace both
tokens and recreate the backend before they expire. Missing that step breaks
Apple sign-in. The client IDs and signing key do not expire with those tokens.

## Proposed backend configuration

| Setting | Value |
| --- | --- |
| `YOUDO_APPLE_TEAM_ID` | Apple Developer team ID |
| `YOUDO_APPLE_KEY_ID` | Sign in with Apple signing key ID |
| `YOUDO_APPLE_PRIVATE_KEY_PATH` | Read-only file such as `/run/secrets/apple-signin.p8` |
| `YOUDO_APPLE_CLIENT_ID` | Web Services ID for this environment |
| `YOUDO_APPLE_IOS_CLIENT_ID` | Native bundle ID, currently `com.getyoudo.ios` |

The backend would hold a long-lived signing key. Mount the `.p8` as a read-only
secret in the development and production Compose configurations. Keep it out
of Git, images, logs and client apps. Document key replacement and revocation
separately from routine token renewal.

## Implementation

1. Validate the signing configuration and load the key at startup. Reject
   partial configuration with an error that identifies the missing setting.
2. In Rust, sign a short-lived ES256 JWT on demand for each client ID. Use
   the key ID in the header, the team ID as issuer, the client ID as subject
   and `https://appleid.apple.com` as audience. Follow Apple's
   [token validation requirements](https://developer.apple.com/documentation/signinwithapplerestapi/generate-and-validate-tokens).
3. Cache tokens in memory by client ID. Refresh before expiry, coordinate
   concurrent requests and never serve an expired token. Report signing
   failures without logging keys or tokens.
4. Use the matching client ID and secret for web and native code exchanges
   and token revocation. Keep Google and Microsoft unchanged.

## Verification and rollout

- Test with a controlled clock and a test key. Check signatures, claims,
  separate web and iOS caches, concurrent renewal, expiry and invalid keys.
- Support the existing static secrets during rollout. Test web and native
  sign-in through the tunnel across a renewal boundary without restarting
  the backend. Verify revocation with a disposable account.
- After production verification, retire `YOUDO_APPLE_CLIENT_SECRET` and
  `YOUDO_APPLE_IOS_CLIENT_SECRET` and replace the manual renewal steps in
  [the sign-in guide](../sign-in.md).
