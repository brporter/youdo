# Development and testing

## Summary

Run YouDo locally, test sign-in through HTTPS and reproduce the pull request
checks. Run commands from the repository root. Use disposable data for all
integration tests.

## Local website

Use Docker Compose, Node 26 and Rust 1.99. Start PostgreSQL 17 on port 5433
and the debug server on port 8080 (`.devcontainer/compose.yaml:9-32`).

```sh
docker compose -f .devcontainer/compose.yaml up -d --wait db
npm ci
export DATABASE_URL=postgres://postgres:youdo-dev@127.0.0.1:5433/youdo
YOUDO_DEV_LOGIN=1 YOUDO_BASE_URL=http://127.0.0.1:5173 cargo run --locked --manifest-path backend/Cargo.toml
```

Run `npm run dev:debug` in another terminal. Open `http://127.0.0.1:5173/`
and choose **Sign in as developer**. The script waits for the backend. Vite forwards
API requests, WebSockets and sign-in traffic (`package.json:6-13`,
`vite.config.js:4-9`). The debug server requires a loopback listener and
the host `127.0.0.1` for this shortcut (`backend/src/main.rs:164-179`).

Stop both commands with Ctrl+C. Run
`docker compose -f .devcontainer/compose.yaml down` to keep the data volume.

## RustRover

1. Start Docker. Open the checkout in RustRover and choose **Create Dev
   Container** from `.devcontainer/devcontainer.json:1-20`. Mount the local
   checkout. Setup installs npm packages and fetches Rust dependencies.
2. Attach `backend/Cargo.toml` if prompted. Enable the Node.js and JavaScript
   Debugger plugins, install Chrome locally and debug **YouDo**. The compound
   configuration starts both services (`.run/YouDo.run.xml:1-5`).
3. To trace sign-in, set breakpoints at `src/useSession.js:82` and
   `backend/src/auth.rs:250`. Reload and resume within eight seconds.
   If Chrome cannot connect, check port forwarding for 5173 and the
   **YouDo backend** console.

For a host session, start the local database and install npm packages as
above, then debug **YouDo** directly.

## HTTPS tunnel

Use a VM login with a tunnel directory on `shell.betaporter.dev`. Replace
`brporter` with that login. Developers share the browser origin. Use test
accounts only. Local and tunnel modes reuse the same Compose database by
default (`.devcontainer/compose.yaml:1-17,26-30`).

Store [development credentials](docs/sign-in.md) in
`~/.config/youdo-local/local-auth.env` or point `YOUDO_TUNNEL_AUTH_FILE`
to another private file. The override disables developer login and maps
port 8180 to Rust (`.devcontainer/compose.tunnel.yaml:1-14`).

```sh
export YOUDO_TUNNEL_USER=brporter
export COMPOSE_FILE=.devcontainer/compose.yaml:.devcontainer/compose.tunnel.yaml
# For Apple key signing, also run the next line without the leading #.
# export COMPOSE_FILE="$COMPOSE_FILE:.devcontainer/compose.apple.yaml"
docker compose up -d --wait
docker compose exec workspace npm ci
docker compose exec workspace npm run build -- --outDir backend/target/youdo-tunnel-web --emptyOutDir
docker compose exec workspace cargo run --locked --manifest-path backend/Cargo.toml
```

Alternatively, debug **YouDo tunnel backend** inside the running workspace
instead of the final command. Rebuild after frontend changes. Recreate the
workspace after changing credentials.

In a second terminal run `./scripts/dev-tunnel.sh brporter`. Open
`https://local.getyoudo.com/brporter/`. The script checks readiness and
forwards the VM socket to port 8180 (`scripts/dev-tunnel.sh:4-16,44-46`).
Stop the tunnel and server with Ctrl+C. In the first terminal run
`docker compose down` and `unset COMPOSE_FILE YOUDO_TUNNEL_USER`
before returning to local mode.

## Browser checks

```sh
npm ci
npm run build
npm run coverage
npx playwright install chromium
npm run test:ui
```

Vitest requires 100% line and function coverage. Open `coverage/index.html`.
Playwright builds the site and runs Chromium against port 4175
(`vitest.config.js:5-9`, `playwright.config.js:4-10`).

Select a list, refresh the tab and confirm the same list opens. Select
another list in a second tab and refresh both. Each tab should keep its
own selection (`src/useListView.js:6-36`).

## Rust checks

Run `cargo test --locked --manifest-path backend/Cargo.toml` for the default
suite. To include database tests, export `DATABASE_URL` for a disposable
PostgreSQL 17 instance with permission to create databases. Keep loopback
available for sign-in tests. Match `.github/workflows/verify.yml:83-92`.

```sh
rustup toolchain install 1.99.1 --profile minimal --component llvm-tools-preview,rustfmt,clippy
cargo +1.99.1 fmt --manifest-path backend/Cargo.toml --check
cargo +1.99.1 clippy --locked --manifest-path backend/Cargo.toml --all-targets -- -D warnings
cargo +1.99.1 install cargo-llvm-cov --version 0.9.1 --locked
cargo +1.99.1 llvm-cov --locked --manifest-path backend/Cargo.toml --summary-only \
  --ignore-filename-regex '/(tests/|tests\.rs$|flow_tests\.rs$)' --fail-under-lines 100 -- --include-ignored
```

See [item sync](deploy/vm/ITEM-SYNC.md) for focused tests and benchmarks
and [telemetry](docs/telemetry.md) for export checks.

## iPhone and iPad

Select Xcode with an available iPhone simulator. For a pull request, run
[local verification](docs/local-verification.md) on the pushed commit.
For development, run `bash scripts/test-ios.sh`
or pass a simulator UDID as the first argument. The script checks unit
coverage before running UI tests (`scripts/test-ios.sh:18-35`). It requires
100% line coverage across app Swift files (`scripts/check-ios-coverage.py:6-29`).

Open [YouDo.xcodeproj](ios/YouDo.xcodeproj) for manual testing. Keep signing
enabled for Keychain access. Choose **Use on this device**, add a task to
Today, quit and reopen. Verify it appears once in Inbox
(`ios/YouDoUITests/WorkspaceTests.swift:55-79`). The guest store encrypts
the task data (`ios/YouDo/GuestStore.swift:53-62`).

Select Inbox, quit and reopen the app. Confirm it opens Inbox
(`ios/YouDoUITests/WorkspaceTests.swift:82-98`). Repeat with a custom list.
Search should leave the last list intact.

Debug starts without an account server. Release defaults to
`https://getyoudo.com` (`ios/YouDo/WorkspaceModel.swift:52-74`).
Follow [provider tests](docs/sign-in.md#cross-device-tests) to connect
Debug. Test offline edits, competing edits, session expiry and guest
transfer. Interrupt deletion after the server commits and check recovery
on relaunch. Use disposable accounts. See [release work](docs/todo/ios-release.md).

## Container checks

After installing the browser dependencies, run the packaged app against a
temporary database (`scripts/smoke-image.sh:13-38`).

```sh
docker build --platform linux/amd64 -t youdo:release .
bash scripts/smoke-image.sh youdo:release
```

Wait for **Verify** before merging. GitHub checks commit signatures,
attribution, the container, the application and the signed iOS receipt
(`.github/workflows/verify.yml:43-60,94-117`).
