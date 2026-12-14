#!/usr/bin/env sh
set -eu

: "${DATABASE_URL:?Use a disposable PostgreSQL 17 URL with permission to create test databases}"
cargo test --locked --manifest-path backend/Cargo.toml sync::tests -- --include-ignored --test-threads=1
