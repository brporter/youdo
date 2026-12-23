# Running the YouDo tests

From the repository root, run `npm ci` with Node 26 and then `npm run coverage`. Vitest runs the task, storage, sync and React component tests. Open `coverage/index.html` for the frontend line and branch breakdown.

For browser layout tests, run `npx playwright install chromium` once and then `npm run test:ui`. Playwright builds and serves the app on port 4175 and supplies an isolated session and workspace. CI runs these checks before publishing.

For the backend, `cargo test --locked --manifest-path backend/Cargo.toml` runs the tests that need no database. For the full suite, set `DATABASE_URL` to a disposable PostgreSQL 17 instance using a role with permission to create databases. SQLx creates isolated databases and applies the migrations. The sign-in tests start an identity provider on loopback and generate an ephemeral signing key.

To reproduce the backend application coverage gate on macOS or Linux with the CI toolchain:

```sh
rustup toolchain install 1.99.1 --profile minimal --component llvm-tools-preview
cargo +1.99.1 install cargo-llvm-cov --version 0.9.1 --locked
cargo +1.99.1 llvm-cov --locked --manifest-path backend/Cargo.toml --summary-only \
  --ignore-filename-regex '/(tests/|tests\.rs$|flow_tests\.rs$)' --fail-under-lines 100 -- --include-ignored
```

The backend line total includes the database, OIDC and server-process integration tests. These exercise transaction rollback, account isolation, signed-token verification, migrations and graceful shutdown. The coverage filter excludes test sources from the denominator.

## Debug the website in RustRover

1. Start Docker and open the repository root in RustRover. Open
   [devcontainer.json](.devcontainer/devcontainer.json) and choose **Create Dev Container**
   from the gutter. Mount the local checkout so the container sees uncommitted edits.
2. Connect to the container and let setup finish. It installs npm dependencies,
   fetches Rust dependencies, and starts PostgreSQL 17. If RustRover asks for a Cargo
   project, attach `backend/Cargo.toml` and keep the repository root open.
3. Select **YouDo** in the run configuration menu and choose **Debug**. Keep the
   bundled Node.js and JavaScript Debugger plugins enabled and Chrome installed
   locally. The project Node interpreter inside the container is `/usr/local/bin/node`.
4. Vite waits for the Rust health check, then RustRover opens Chrome at
   `http://127.0.0.1:5173/`. Keep local ports 5173 and 5433 free.

Vite forwards API and authentication traffic to Rust. **Sign in as developer**
works in the web browser. To check both debuggers, set breakpoints on the session
fetch in `src/main.jsx` and the account lookup in `session_info` in
`backend/src/auth.rs`. Reload the page and resume promptly to avoid the browser
request timeout. If Chrome cannot connect, check that the IDE forwards port 5173
to the same local port. If Vite is waiting, check the **YouDo backend** console.

To debug directly on the Mac with Node 26 and Rust 1.99, run
`docker compose -f .devcontainer/compose.yaml up -d --wait db` and `npm ci` from
the repository root, then debug **YouDo**. To stop the services while keeping
their volumes, run `docker compose -f .devcontainer/compose.yaml down`.

## Local development sign-in

Start the debug backend against a local PostgreSQL database with `DATABASE_URL` set.

```sh
YOUDO_DEV_LOGIN=1 YOUDO_BASE_URL=http://127.0.0.1:5173 cargo run --manifest-path backend/Cargo.toml
```

Run `npm run dev -- --host 127.0.0.1 --port 5173 --strictPort` and open
`http://127.0.0.1:5173/`. Vite forwards authentication and workspace requests to
the backend on port 8080. **Sign in as developer** creates a server-issued session
for a fixed local test account. Its workspace is separate from provider accounts.

The development option requires the local opt-in, a loopback listener, and a
matching browser origin. Release backends omit the endpoint and reject local
developer sessions. Production frontend bundles omit the developer button.

## Test a local backend through an SSH tunnel

`https://local.getyoudo.com/<developer>/` reaches your Mac while your SSH
tunnel is connected. Each developer uses their own PostgreSQL volume. Caddy on
`shell.betaporter.dev` serves HTTPS and routes requests by path. Use test
accounts and data when the tunnel is open.

See the [Apple and Google checklist](docs/sign-in.md) for credentials, callbacks and simulator tests.

1. Set the developer path to your VM login. From the repository root, start the
   tunnel variant of the devcontainer and build the frontend.
   ```sh
   export YOUDO_TUNNEL_USER=brporter
   docker compose -f .devcontainer/compose.yaml -f .devcontainer/compose.tunnel.yaml up -d --wait
   docker compose -f .devcontainer/compose.yaml -f .devcontainer/compose.tunnel.yaml exec workspace npm ci
   docker compose -f .devcontainer/compose.yaml -f .devcontainer/compose.tunnel.yaml exec workspace \
     npm run build -- --outDir backend/target/youdo-tunnel-web --emptyOutDir
   ```
2. Attach RustRover to the running workspace and debug **YouDo tunnel backend**,
   or run the command below in a terminal. Rust serves the built site and API.
   Rebuild the frontend after changing its code. The tunnel configuration
   disables the developer sign-in shortcut.
   ```sh
   docker compose -f .devcontainer/compose.yaml -f .devcontainer/compose.tunnel.yaml exec workspace \
     cargo run --locked --manifest-path backend/Cargo.toml
   ```
3. Run `./scripts/dev-tunnel.sh brporter` in a second terminal. Open
   `https://local.getyoudo.com/brporter/`. Press Ctrl+C to disconnect the tunnel
   when finished. To return to local HTTP mode, stop the backend and run
   `docker compose -f .devcontainer/compose.yaml up -d --wait`.
4. For iOS, set the Debug scheme's launch argument to
   `-YouDoAccountOrigin https://local.getyoudo.com/brporter` without a trailing
   slash. Use a development-signed build whose application identifier is listed
   at `https://local.getyoudo.com/.well-known/apple-app-site-association`. The
   Debug build includes the shared host in its Associated Domains entitlement.

Put OAuth client credentials in `~/.config/youdo-local/local-auth.env` or set
`YOUDO_TUNNEL_AUTH_FILE` to another private file outside the checkout. The tunnel
variant loads it when the workspace is created. Microsoft uses
`YOUDO_MICROSOFT_CLIENT_ID` and `YOUDO_MICROSOFT_CLIENT_SECRET`. For Apple,
follow the [signing key setup](docs/sign-in.md#generate-credentials-and-enable-the-backend).
Use development credentials.

In the Microsoft Entra web app, register
`https://local.getyoudo.com/brporter/auth/microsoft/callback`. In the Apple
development Services ID, add `local.getyoudo.com` under Domains and register
`https://local.getyoudo.com/brporter/auth/apple/callback` under Return URLs. A
developer with a different VM login substitutes their own path. The shared VM
administrator provisions the socket directory for that login. Each iOS build
can use the same host entitlement. [Apple Services ID setup](https://developer.apple.com/help/account/capabilities/configure-sign-in-with-apple-for-the-web)

## iPhone and iPad development

Open [YouDo.xcodeproj](ios/YouDo.xcodeproj) or run the simulator test from the repository root. Use an Xcode-selected developer directory and let Xcode sign the simulator app so Keychain calls work.

```sh
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
xcodebuild -project ios/YouDo.xcodeproj -scheme YouDo \
  -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=26.4' \
  -parallel-testing-enabled NO test
```

The first-run test adds a task to Today, relaunches, and checks that the task appears once in Inbox. To inspect persistence, use `xcrun simctl get_app_container booted com.getyoudo.ios data` and check `Library/Application Support/YouDo/workspace.sqlite` for the seeded task string.

## Native accounts and sync

Debug builds use device-only mode by default. For native sign-in testing, set
`-YouDoAccountOrigin` in the Xcode scheme launch arguments to an HTTPS backend
URL without a trailing slash. Release builds default to `https://getyoudo.com`.

Configure Microsoft, Google or Apple on the test backend and set `YOUDO_IOS_APP_ID` to
the full application identifier from the signed app. The app's signed
`webcredentials` entitlement must include the callback domain. Check that the
backend lists the same app identifier at `/.well-known/apple-app-site-association`.
The web **Sign in as developer** button creates a browser session.
[Apple associated domains](https://developer.apple.com/documentation/xcode/supporting-associated-domains)

Sign in using the same provider identity on the browser and native app. Verify that a new account starts with an empty workspace and an existing account opens its tasks. Create a task in the browser, edit it on iPhone, and read the result on iPad. Repeat while temporarily offline and with two competing edits. Verify cancellation, sign-out, session expiry, and adding device-only tasks. The backend integration test checks that both session types read and write the same workspace, that a stale write returns a conflict, and that a native credential cannot act as a different account.

Test native account deletion only with a disposable account. From **Data settings → Delete account**, confirm the impact and reauthenticate the requested linked identity (Apple takes priority for revocation). The app checks a short-lived receipt before deleting that account's local cache and keys. It can check the receipt again after interrupted authentication. Test wrong-account reauthentication, a cancelled attempt, and process termination after the server commits. Server deletion removes live records and invalidates sessions. Validate historical backup and device-copy retention separately. The server attempts Apple token revocation during the verified callback and the app displays the outcome if Apple access needs to be removed manually. [Apple account-deletion guidance](https://developer.apple.com/documentation/technotes/tn3194-handling-account-deletions-and-revoking-tokens-for-sign-in-with-apple)

The [iOS handoff](docs/todo/ios-release.md) covers the remaining native sharing, TestFlight, and App Store checks.

## Item sync

Use the [item sync rollout guide](deploy/vm/ITEM-SYNC.md) for the disposable
conversion rehearsal, HTTP benchmark, rollout switches, and recovery commands.
The shared completion contract is in `tests/fixtures/sync-v2/completion.json`.
Browser item sync tests run with `npm run test:ui`. The YouDo Xcode scheme
includes both the item sync unit tests and the existing workspace UI tests.

## OpenTelemetry

The server integration tests cover OTLP export and failures. Run
`npm run coverage` for browser telemetry.

## Pull request coverage

The Verify check requires every browser, Rust and native app line to be covered.
Run `npm run coverage` and `npm run test:ui` with the browser dependencies
installed. Use the Rust command in `.github/workflows/verify.yml` with a disposable
PostgreSQL database. With Xcode selected, run `bash scripts/test-ios.sh` or
supply a simulator UDID. The script runs unit tests, checks line coverage, then runs YouDoUITests. Coverage includes every
app Swift file against the Xcode coverage report.
