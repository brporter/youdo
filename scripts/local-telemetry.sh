#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

project=youdo-observe
state=.devcontainer/telemetry/state

compose() {
  docker compose --project-name "$project" -f .devcontainer/compose.yaml -f .devcontainer/compose.telemetry.yaml "$@"
}
database() {
  compose exec -T db psql -XqAt -h 127.0.0.1 -p 5433 -U postgres -d youdo -v ON_ERROR_STOP=1 "$@"
}
verify_db() {
  local id
  id=$(compose ps -q db)
  [[ -n "$id" ]] && [[ "$(docker inspect -f '{{index .Config.Labels "com.docker.compose.project"}}' "$id")" == "$project" ]] &&
    [[ "$(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/var/lib/postgresql/data"}}{{.Name}}{{end}}{{end}}' "$id")" == "${project}_pgdata" ]]
}
sync_command() {
  compose exec -T workspace cargo run --locked --manifest-path backend/Cargo.toml -- sync "$1"
}

case "${1:-}" in
  up)
    mode=${YOUDO_LOCAL_SYNC_MODE:-rows}
    [[ "$mode" == rows || "$mode" == documents ]]
    umask 077
    mkdir -p "$state/dashboards"
    install -d -m 0755 "$state/container-stats"
    if [[ ! -f "$state/grafana.key" ]]; then
      openssl rand -hex 32 > "$state/grafana.key"
    fi
    # The private directory restricts the host file. The Grafana UID can read
    # the mounted file even when its UID differs from the developer's.
    chmod 0444 "$state/grafana.key"
    sed 's/scrape_interval: 15s/scrape_interval: 5s/' deploy/vm/telemetry/prometheus.yaml > "$state/prometheus.yaml"
    chmod 0644 "$state/prometheus.yaml"
    node --input-type=module - "$state" <<'JS'
import { readFileSync, writeFileSync } from 'node:fs';
const state = process.argv[2];
const dashboard = JSON.parse(readFileSync('deploy/vm/telemetry/grafana/dashboards/youdo-operations.json', 'utf8'));
dashboard.refresh = '5s';
dashboard.time.from = 'now-15m';
dashboard.tags = ['Local development'];
dashboard.timepicker.refresh_intervals.unshift('5s');
writeFileSync(state + '/dashboards/youdo-operations.json', JSON.stringify(dashboard), { mode: 0o644 });
JS
    chmod 0755 "$state/dashboards"
    [[ -f "$state/rollout.env" ]] || printf 'YOUDO_SYNC_V2_WEB=0\nYOUDO_SYNC_V2_NATIVE=0\n' > "$state/rollout.env"
    compose config --quiet
    compose up -d --build --wait
    verify_db
    current=
    if [[ "$(database -c "SELECT to_regclass('public.sync_deployment') IS NOT NULL")" == t ]]; then
      current=$(database -c 'SELECT mode FROM sync_deployment WHERE singleton')
    fi
    if [[ "$mode" == rows && "$current" != rows ]]; then
      if [[ -n "$current" && "$(database -c 'SELECT EXISTS (SELECT 1 FROM accounts) OR EXISTS (SELECT 1 FROM account_workspaces)')" != f ]]; then
        printf 'Refusing automatic conversion of a populated %s database.\n' "$project" >&2
        exit 1
      fi
      for step in maintenance dry-run convert verify rows; do
        sync_command "$step"
      done
    elif [[ "$mode" == documents && -n "$current" && "$current" != documents ]]; then
      printf 'Use a fresh %s database for document mode.\n' "$project" >&2
      exit 1
    fi
    flag=0
    [[ "$mode" != rows ]] || flag=1
    printf 'YOUDO_SYNC_V2_WEB=%s\nYOUDO_SYNC_V2_NATIVE=%s\n' "$flag" "$flag" > "$state/rollout.env"
    compose up -d --no-deps --wait workspace
    ;;
  grant|revoke)
    verify_db
    printf 'Project %s, database youdo, identity development / youdo-local / developer\n' "$project"
    role=false
    [[ "$1" != grant ]] || role=true
    changed=$(database -c "UPDATE accounts SET admin = $role WHERE provider = 'development' AND issuer = 'youdo-local' AND subject = 'developer' RETURNING id, admin")
    [[ -n "$changed" ]] || { printf 'Sign in as developer before changing access.\n' >&2; exit 1; }
    printf '%s\n' "$changed"
    ;;
  resources)
    endpoint=${DOCKER_HOST:-$(docker context inspect --format '{{.Endpoints.docker.Host}}')}
    [[ "$endpoint" == unix://* ]] || { printf 'Resource sampling requires a local Docker socket.\n' >&2; exit 1; }
    exec python3 deploy/vm/telemetry/sample-containers.py --project "$project" \
      --socket "${endpoint#unix://}" --interval 5 "$state/container-stats"
    ;;
  status)
    compose ps
    compose exec -T workspace curl -fsS http://127.0.0.1:8080/ready >/dev/null && printf 'Backend ready\n'
    compose exec -T dashboard-gate wget -qO- http://grafana:3000/admin/telemetry/api/health
    ;;
  logs)
    compose logs --tail 100 collector prometheus tempo grafana dashboard-gate
    ;;
  stop)
    compose stop
    ;;
  *)
    printf 'Usage: %s up|status|resources|grant|revoke|logs|stop\n' "$0" >&2
    exit 2
    ;;
esac
