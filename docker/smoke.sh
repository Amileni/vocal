#!/usr/bin/env bash
# Smoke test of the server image (docs/spec/08-deployment.md): starts a container with a
# temporary configuration and checks that it is still running after 10 s, logs the
# certificate fingerprint, does not run as root, backs up while running, stops in less than
# 5 s, then restores the backup and starts again.
#
# Usage: docker/smoke.sh [image]   (default: vocal-server:dev)
set -euo pipefail

image="${1:-vocal-server:dev}"
name="vocal-smoke-$$"
data="$(mktemp -d)"
failed=0

fail() {
  echo "FAIL: $*" >&2
  failed=1
}

cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  # The files belong to UID 10001: remove them from inside a container.
  docker run --rm --user 0 --entrypoint find -v "$data:/data" "$image" /data -mindepth 1 -delete \
    >/dev/null 2>&1 || true
  rmdir "$data" 2>/dev/null || true
}
trap cleanup EXIT

cat >"$data/config.toml" <<'TOML'
data_dir = "/data"
quic_listen = "0.0.0.0:4433"
TOML
# The data directory belongs to UID 10001, as the documentation asks.
docker run --rm --user 0 --entrypoint chown -v "$data:/data" "$image" -R 10001:10001 /data

docker run -d --name "$name" \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  -v "$data:/data" "$image" >/dev/null

# The requirement is "still running after 10 s": this wait is the test itself.
sleep 10

if [ "$(docker inspect -f '{{.State.Running}}' "$name")" = "true" ]; then
  echo "ok: running after 10 s"
else
  fail "the container stopped"
fi

logs="$(docker logs "$name" 2>&1)"
if grep -qE 'fingerprint=[0-9a-f]{64}' <<<"$logs"; then
  echo "ok: fingerprint logged"
else
  fail "no certificate fingerprint in the logs"
fi

uid="$(docker exec "$name" id -u 2>/dev/null || echo none)"
if [ "$uid" = "10001" ]; then
  echo "ok: runs as UID 10001"
else
  fail "runs as UID $uid"
fi

if docker exec "$name" vocal-server --config /data/config.toml backup /data/backup \
  && docker exec "$name" test -f /data/backup/manifest.json \
  && ! docker exec "$name" test -e /data/backup/tls; then
  echo "ok: backed up while running, without the TLS key"
else
  fail "backup while running"
fi

start=$(date +%s%N)
docker stop -t 5 "$name" >/dev/null
elapsed_ms=$(( ($(date +%s%N) - start) / 1000000 ))
code="$(docker inspect -f '{{.State.ExitCode}}' "$name")"
if [ "$elapsed_ms" -lt 5000 ] && [ "$code" = "0" ]; then
  echo "ok: stopped in ${elapsed_ms} ms with exit code 0"
else
  fail "stop took ${elapsed_ms} ms, exit code $code"
fi

# Restore with the server stopped, in a one-off container, then start again on the result.
if docker run --rm --read-only --cap-drop ALL --security-opt no-new-privileges \
  -v "$data:/data" "$image" restore /data/backup; then
  docker rm "$name" >/dev/null
  docker run -d --name "$name" \
    --read-only --cap-drop ALL --security-opt no-new-privileges \
    -v "$data:/data" "$image" >/dev/null
  sleep 3
  if [ "$(docker inspect -f '{{.State.Running}}' "$name")" = "true" ]; then
    echo "ok: restored and running again"
  else
    fail "the container stopped after the restore"
    logs="$logs
--- after the restore ---
$(docker logs "$name" 2>&1)"
  fi
else
  fail "restore"
fi

if [ "$failed" -ne 0 ]; then
  echo "--- container logs ---" >&2
  echo "$logs" >&2
  exit 1
fi
echo "smoke test passed"
