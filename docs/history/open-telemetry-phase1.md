# Telemetry design history

## Summary

The [original proposal](https://github.com/brporter/youdo/blob/1043460e4b9def2df168663b6bf5a488845397ed/docs/history/open-telemetry-phase1.md)
combined application measurements with a private Grafana dashboard.
Use the [telemetry guide](../telemetry.md) to configure what YouDo ships.

## Measurements

The design separated browser attempts from server responses so operators
could distinguish client failures from server errors. YouDo also tracks
committed changes, processing time, payload sizes and invitation mail
(`backend/src/telemetry/metrics.rs:92-116`). PostgreSQL tracks signups
independently of browser reports (`backend/migrations/0008_admin_telemetry.sql:1-18`).

## Dashboard

The proposal assumed a proxy, an authorization endpoint and a monitoring
stack. This repository supplies application export only. The Rust router
returns `404` under `/admin/telemetry` and `/internal`
(`backend/src/main.rs:142-149`). The database admin flag alone grants
no dashboard access. Keep monitoring access controls in the deployment.
