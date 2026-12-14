# Grafana read routes

The pinned provisioning uses Grafana's subpath. Caddy authenticates each
request before forwarding it. The browser path uses these reads.

- Dashboard HTML and the fixed dashboard UID's legacy API and v2 DTO.
- The provisioned folder's metadata, access, and parents.
- Frontend settings, preferences, current user and orgs, read-only stars,
  and discovery manifests.
- Grafana assets and assets/settings for the bundled Prometheus and Tempo
  data sources.
- Grafana alert-state GET to `/api/prometheus/grafana/api/v1/rules` with
  exactly `dashboard_uid=youdo-phase1`.
- GET `/api/annotations` for `dashboardUID=youdo-phase1`, with optional
  time range, limit up to 100, and `matchAny` parameters.
- Tempo proxy GETs for an exact 32-digit hexadecimal trace ID.
- JSON POST to `/api/ds/query` with YouDo's exact origin.

Chromium also requests optional frontend metrics, feature evaluation, avatars
and sidebar history. The gate denies those calls, annotation writes, viewer
edits, arbitrary dashboards, external plugins and WebSocket upgrades.

Caddy has no access log in this container. The proxy removes browser
credentials and organization headers, and supplies the current role-checked
identity. Grafana's response carries no authentication cookies.
