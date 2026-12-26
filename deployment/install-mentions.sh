#!/usr/bin/env bash
set -Eeuo pipefail

plugin=/var/lib/pumpkin/server/plugins/pumpkin-utils.wasm
build=/opt/pumpkin/utils-plugin/target/wasm32-wasip2/release/pumpkin_utils.wasm
backup=/var/lib/pumpkin/server/plugins/pumpkin-utils.pre-mentions-20261208

test -s "$plugin"
test -s "$build"
test ! -e "$backup"
cp -p "$plugin" "$backup"

rollback() {
  local status=$?
  trap - EXIT
  if (( status != 0 )); then
    echo 'Pumpkin Utils failed to load; restoring the previous plugin.' >&2
    systemctl stop pumpkin.service || true
    cp -p "$backup" "$plugin" || true
    systemctl start pumpkin.service || true
  fi
  exit "$status"
}
trap rollback EXIT

/usr/local/bin/pumpkin-announce '[Server] Installing Minecraft chat mentions. Pumpkin will restart in 1 minute. Please get to a safe place.'
echo 'Restart warning delivered. Waiting 60 seconds...'
sleep 60
systemctl stop pumpkin.service
install -m 0644 "$build" "$plugin"
systemctl start pumpkin.service

ready=0
for _ in $(seq 1 30); do
  pid=$(systemctl show -p MainPID --value pumpkin.service)
  if systemctl is-active --quiet pumpkin.service \
    && curl -fsS --max-time 2 http://127.0.0.1:9090/health >/dev/null 2>&1 \
    && curl -fsS --max-time 2 http://127.0.0.1:19134/status >/dev/null 2>&1 \
    && journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat | grep -F 'Loaded pumpkin-utils (0.3.0)' >/dev/null \
    && journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat | grep -F 'Loaded ace-srv (' >/dev/null; then
    ready=1
    break
  fi
  sleep 1
done
(( ready )) || { echo 'Pumpkin or a plugin did not become healthy.' >&2; exit 1; }
echo "Pumpkin Utils 0.3.0 and Ace SRV loaded in process $pid"
