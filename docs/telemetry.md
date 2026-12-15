# Production telemetry

The app exports OTLP/HTTP metrics to `shell-collector:4318` over `shell-youdo`.
Select Prometheus job `youdo`. The youdo_telemetry_heartbeat_seconds gauge reports the application heartbeat. Only YouDo also exports traces to Tempo. Keep request IDs in traces and out of metric labels.

Update the [dashboard](https://github.com/brporter/shared/tree/main/telemetry/grafana/dashboards/youdo)
and collector attribute filters in shared when changing instruments or label names.
Keep existing series available until the dashboard switches over.

## Release

CI publishes image candidates to GHCR. Copy the digest from the successful
workflow summary into `youdo.app` in [shared/images.json](https://github.com/brporter/shared/blob/main/images.json).
Merge a separate PR there to deploy. Publishing a tag leaves production unchanged.
[Shared](https://github.com/brporter/shared) owns production Compose files, routes and rollback.
