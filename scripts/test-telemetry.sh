#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

umask 077
fixture=$(mktemp -d)
project="youdo-telemetry-test-$(openssl rand -hex 5)"
export YOUDO_SMOKE_IMAGE=${YOUDO_SMOKE_IMAGE:-"$project:local"}
export YOUDO_TELEMETRY_SMOKE_FILES="$fixture"
export YOUDO_SMOKE_PORT=$(node -e 'const s=require("node:net").createServer(); s.listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})')
export YOUDO_GATE_ORIGIN="https://localhost:$YOUDO_SMOKE_PORT"
export YOUDO_GATE_HOST=localhost
export YOUDO_GATE_UPSTREAM_HOST="localhost:$YOUDO_SMOKE_PORT"
export YOUDO_BASE_URL="$YOUDO_GATE_ORIGIN"
export YOUDO_TELEMETRY_NET=${YOUDO_SMOKE_NET:-"172.29.$((16 + RANDOM % 200))"}
export YOUDO_OTEL_ENABLED=1 YOUDO_DASHBOARD_ENABLED=1 YOUDO_BROWSER_TELEMETRY=1
export POSTGRES_PASSWORD=$(openssl rand -hex 24)
export YOUDO_GRAFANA_KEY_FILE="$fixture/grafana.key"
export YOUDO_PROMETHEUS_CONFIG="$fixture/prometheus.yaml"
export YOUDO_CONTAINER_METRICS_DIR="$fixture/container-stats"
export YOUDO_SCRAPE_INTERVAL=5s
export YOUDO_SMOKE_PROJECT="$project"
export YOUDO_SMOKE_COMPOSE_ROOT="$PWD"
export YOUDO_SMOKE_ENV_FILE="$fixture/compose.env"
: > "$YOUDO_SMOKE_ENV_FILE"
unset YOUDO_TELEMETRY_FILES YOUDO_DASHBOARD_DIR

compose() {
  docker compose --env-file "$YOUDO_SMOKE_ENV_FILE" -p "$project" -f deploy/vm/docker-compose.yml -f deploy/vm/telemetry/smoke.compose.yaml --profile telemetry "$@"
}
cleanup() {
  if [[ -n ${resource_sampler:-} ]]; then
    kill "$resource_sampler" 2>/dev/null || true
    wait "$resource_sampler" 2>/dev/null || true
  fi
  compose down --volumes --remove-orphans >/dev/null 2>&1 || true
  if [[ "$YOUDO_SMOKE_IMAGE" == "$project:local" ]]; then
    docker image rm "$YOUDO_SMOKE_IMAGE" >/dev/null 2>&1 || true
  fi
  rm -rf "$fixture"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

openssl rand -hex 32 > "$YOUDO_GRAFANA_KEY_FILE"
chmod 0444 "$YOUDO_GRAFANA_KEY_FILE"
sed -E 's/scrape_interval: (15|60)s/scrape_interval: 5s/' deploy/vm/telemetry/prometheus.yaml > "$YOUDO_PROMETHEUS_CONFIG"
chmod 0644 "$YOUDO_PROMETHEUS_CONFIG"
install -d -m 0755 "$YOUDO_CONTAINER_METRICS_DIR"
cp deploy/vm/telemetry/smoke.Caddyfile "$fixture/front.Caddyfile"
mkdir "$fixture/tls"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost   -addext subjectAltName=DNS:localhost -keyout "$fixture/tls/site.key"   -out "$fixture/tls/site.crt" 2>"$fixture/openssl.log"
export YOUDO_TLS_PIN=$(openssl x509 -in "$fixture/tls/site.crt" -noout -pubkey | openssl pkey -pubin -outform DER | openssl dgst -sha256 -binary | openssl base64 -A)
export NODE_EXTRA_CA_CERTS="$fixture/tls/site.crt"

if [[ "$YOUDO_SMOKE_IMAGE" == "$project:local" ]]; then
  docker build --build-arg "YOUDO_REVISION=$(git rev-parse HEAD)" -t "$YOUDO_SMOKE_IMAGE" .
fi

compose config --quiet
check_memory_limits() {
  local collector_bytes="$1" grafana_bytes="$2"
  shift 2
  "$@" config --format json collector grafana | node -e '
    const assert = require("node:assert/strict");
    const { services } = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
    assert.equal(Number(services.collector.mem_limit), Number(process.argv[1]));
    assert.equal(Number(services.grafana.mem_limit), Number(process.argv[2]));
  ' "$collector_bytes" "$grafana_bytes"
}
production_compose() {
  docker compose --env-file "$YOUDO_SMOKE_ENV_FILE" -f deploy/vm/docker-compose.yml --profile telemetry "$@"
}
production_compose config --quiet
check_memory_limits 402653184 1073741824 production_compose
check_memory_limits 402653184 1073741824 compose
YOUDO_PROMETHEUS_CONFIG="$PWD/deploy/vm/telemetry/prometheus.yaml" \
  compose run --no-deps --rm --entrypoint promtool prometheus check config /etc/prometheus/prometheus.yml
compose run --no-deps --rm --entrypoint promtool prometheus check rules /etc/prometheus/rules.yaml
compose run --no-deps --rm dashboard-gate caddy adapt --config /etc/caddy/Caddyfile --validate > "$fixture/gate.json"
compose run --no-deps --rm collector validate --config=/etc/otelcol-contrib/config.yaml
compose run --no-deps --rm tempo -config.file=/etc/tempo.yaml -config.expand-env=true -reporting.enabled=false -config.verify=true
compose run --no-deps --rm --entrypoint promtool prometheus check config /etc/prometheus/prometheus.yml
compose up -d --wait
for service in app db dashboard-gate grafana collector prometheus tempo container-metrics; do
  container=$(compose ps -q "$service")
  [[ -n "$container" && -z "$(docker port "$container")" ]] || {
    printf 'Unexpected published port for %s\n' "$service" >&2
    exit 1
  }
done
[[ $(docker inspect --format '{{.HostConfig.Memory}}' "$(compose ps -q collector)") == 402653184 ]]
[[ $(docker inspect --format '{{.HostConfig.Memory}}' "$(compose ps -q grafana)") == 1073741824 ]]

probe() {
  compose exec -T dashboard-gate wget -qO- "$1"
}
wait_ready() {
  local label="$1" deadline=$((SECONDS + 60))
  shift
  until "$@" >/dev/null 2>&1; do
    if (( SECONDS >= deadline )); then
      printf 'Timed out waiting for %s\n' "$label" >&2
      compose ps >&2
      return 1
    fi
    sleep 1
  done
}
wait_ready app curl -fsS --cacert "$NODE_EXTRA_CA_CERTS" "$YOUDO_BASE_URL/ready"
wait_ready grafana probe "http://grafana:3000/admin/telemetry/api/health"
wait_ready tempo compose exec -T prometheus wget -qO- http://tempo-query:3200/ready
wait_ready prometheus compose exec -T prometheus wget -qO- http://localhost:9090/-/ready

# Sample the real smoke containers from the Docker host.
endpoint=${DOCKER_HOST:-$(docker context inspect --format '{{.Endpoints.docker.Host}}')}
[[ "$endpoint" == unix://* ]] || { printf 'Resource sampling requires a local Docker socket.\n' >&2; exit 1; }
python3 deploy/vm/telemetry/sample-containers.py --project "$project" --socket "${endpoint#unix://}" \
  --interval 5 "$YOUDO_CONTAINER_METRICS_DIR" &
resource_sampler=$!

# Only the disposable DB receives these expiring session fixtures.
export YOUDO_SMOKE_ADMIN="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=\n')"
export YOUDO_SMOKE_MEMBER="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=\n')"
admin_hash=$(printf '%s' "$YOUDO_SMOKE_ADMIN" | openssl dgst -sha256 | awk '{print $NF}')
member_hash=$(printf '%s' "$YOUDO_SMOKE_MEMBER" | openssl dgst -sha256 | awk '{print $NF}')
compose exec -T db psql -Xq -v ON_ERROR_STOP=1 -U youdo -d youdo <<SQL
INSERT INTO accounts(provider, issuer, subject, admin)
VALUES ('google','https://accounts.google.com','telemetry-admin',true),
       ('google','https://accounts.google.com','telemetry-member',false);
INSERT INTO account_workspaces(account_id) SELECT id FROM accounts;
INSERT INTO sessions(token_hash,account_id,expires_at)
SELECT decode('$admin_hash','hex'),id,now()+interval '1 hour' FROM accounts WHERE subject='telemetry-admin'
UNION ALL
SELECT decode('$member_hash','hex'),id,now()+interval '1 hour' FROM accounts WHERE subject='telemetry-member';
SQL

npx playwright test --config tests/telemetry/playwright.config.js
