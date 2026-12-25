#!/usr/bin/env bash
set -euo pipefail

image=${1:?Expected image name}

# Verify the VM passes the signed app identifier for browser callbacks.
check_association() {
    YOUDO_APPLE_TEAM_ID=TESTTEAM01 YOUDO_APPLE_KEY_ID=TESTKEY001 \
    YOUDO_APPLE_CLIENT_ID=test.web YOUDO_APPLE_IOS_CLIENT_ID=com.getyoudo.ios \
    YOUDO_IOS_APP_ID="$1" docker compose -p youdo-test -f - \
        -f deploy/vm/compose.apple.yaml config --format json \
        <<< '{"services":{"app":{"image":"youdo:test"}}}' | python3 -c '
import json, sys
settings = json.load(sys.stdin)["services"]["app"]["environment"]
if settings.get("YOUDO_IOS_APP_ID") != sys.argv[1]:
    sys.exit("Unexpected iOS application identifier")' "$2"
}
check_association "" TESTTEAM01.com.getyoudo.ios
check_association OTHERAPP01.com.getyoudo.ios OTHERAPP01.com.getyoudo.ios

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
