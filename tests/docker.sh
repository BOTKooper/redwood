#!/bin/bash
# Verify first-run storage and persistence across container replacement.
set -euo pipefail
image=${1:?Pass the image to test}
volume=$(docker volume create)
cleanup() {
    if [[ -n ${container:-} ]]; then
        docker rm -f "$container" >/dev/null
    fi
    docker volume rm "$volume" >/dev/null
}
trap cleanup EXIT

start_redwood() {
    container=$(docker run -d -p 127.0.0.1::8080 -v "$volume:/data" "$image")
    url="http://$(docker port "$container" 8080/tcp)"
    curl -fsS --retry 5 --retry-all-errors --retry-delay 1 "$url/" | grep -q 'app_bg.wasm'
}

start_redwood
instance=$(curl -fsS -o /dev/null -w '%header{x-redwood-instance}' "$url/profiles")
curl -fsS -o /dev/null "$url/profiles" -H "Origin: $url" -H "x-redwood-instance: $instance" \
    -H 'Content-Type: application/json' --data '{"name":"Test","url":"redis://redis:6379","read_only":true}'
test "$(docker exec "$container" stat -c %a /data/connections.json)" = 600
docker stop --timeout 3 "$container" >/dev/null
test "$(docker inspect --format '{{.State.ExitCode}}' "$container")" != 137
docker rm "$container" >/dev/null
start_redwood
curl -fsS "$url/profiles" | jq -e 'length == 1 and .[0].name == "Test"'
