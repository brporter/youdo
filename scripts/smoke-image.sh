#!/usr/bin/env bash
set -euo pipefail

image=${1:?Expected image name}
network=$(docker network create "youdo-test-$$-$RANDOM")
cleanup() {
    if [[ -n ${app:-} ]]; then docker rm -f "$app" >/dev/null; fi
    if [[ -n ${database:-} ]]; then docker rm -fv "$database" >/dev/null; fi
    docker network rm "$network" >/dev/null
}
trap cleanup EXIT

# Keep the disposable database off the host network.
database=$(docker run -d --network "$network" --network-alias db \
    -e POSTGRES_PASSWORD=test-only postgres:17)
docker exec "$database" sh -ec '
    for attempt in $(seq 1 60); do
        if pg_isready -h 127.0.0.1 -U postgres; then exit 0; fi
        sleep 1
    done
    exit 1'

app=$(docker run -d --network "$network" -p 127.0.0.1::8080 \
    -e DATABASE_URL=postgres://postgres:test-only@db/postgres "$image")
origin="http://$(docker port "$app" 8080/tcp)"
# Docker can accept the TCP connection before the server finishes migration.
if ! curl -fsS --retry 10 --retry-delay 1 --retry-all-errors --max-time 5 "$origin/ready"; then
    docker logs "$app"
    exit 1
fi
curl -fsS "$origin/health"
curl -fsS "$origin/" | grep 'id="root"'
curl -fsS "$origin/api/session" | python3 -c '
import json, sys
session = json.load(sys.stdin)
if session["account"] is not None or session["providers"] != []:
    sys.exit("Unexpected initial session")'
node scripts/smoke-browser.js "$origin"
