# Running the YouDo tests

From the repository root, run `npm ci` with Node 26 and then `npm run coverage`. Vitest runs the task, storage, sync and React component tests. Open `coverage/index.html` for the frontend line and branch breakdown.

For the backend, `cargo test --locked --manifest-path backend/Cargo.toml` runs the tests that need no database. For the full suite, set `DATABASE_URL` to a disposable PostgreSQL 17 instance using a role with permission to create databases. SQLx creates isolated databases and applies the migrations. The sign-in tests start an identity provider on loopback and generate an ephemeral signing key.

To reproduce the backend application coverage gate on macOS or Linux with the CI toolchain:

```sh
rustup toolchain install 1.99.1 --profile minimal --component llvm-tools-preview
cargo +1.99.1 install cargo-llvm-cov --version 0.9.1 --locked
cargo +1.99.1 llvm-cov --locked --manifest-path backend/Cargo.toml --summary-only \
  --ignore-filename-regex '/(tests/|tests\.rs$|flow_tests\.rs$)' --fail-under-lines 100 -- --include-ignored
```

The backend line total includes the database, OIDC and server-process integration tests. These exercise transaction rollback, account isolation, signed-token verification, migrations and graceful shutdown. The coverage filter excludes test sources from the denominator.
