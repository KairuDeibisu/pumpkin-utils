#!/usr/bin/env bash
set -Eeuo pipefail

plugin=/var/lib/pumpkin/server/plugins/ace-srv.wasm
build=/opt/pumpkin/ace-studio/plugins/target/wasm32-wasip2/release/ace_srv.wasm
backup=/var/lib/pumpkin/server/plugins/ace-srv.pre-text-triggers-20261209

test -s "$plugin"
test -s "$build"
test ! -e "$backup"
cp -p "$plugin" "$backup"

rollback() {
  local status=$?
  trap - EXIT
  if (( status != 0 )); then
    echo 'Ace SRV failed to load; restoring its previous binary.' >&2
    systemctl stop pumpkin.service || true
    cp -p "$backup" "$plugin" || true
    systemctl start pumpkin.service || true
  fi
  exit "$status"
}
trap rollback EXIT

systemctl stop pumpkin.service
install -m 0644 "$build" "$plugin"
systemctl start pumpkin.service

ready=0
for _ in $(seq 1 30); do
  pid=$(systemctl show -p MainPID --value pumpkin.service)
  if systemctl is-active --quiet pumpkin.service \
    && curl -fsS --max-time 2 http://127.0.0.1:9090/health >/dev/null 2>&1 \
    && curl -fsS --max-time 2 http://127.0.0.1:19134/status >/dev/null 2>&1 \
    && journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat | grep -F 'Loaded pumpkin-utils (' >/dev/null \
    && journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat | grep -F 'Loaded ace-srv (0.1.1)' >/dev/null; then
    ready=1
    break
  fi
  sleep 1
done
(( ready )) || { echo 'Pumpkin or a plugin did not become healthy.' >&2; exit 1; }
echo "Ace SRV 0.1.1 and Pumpkin Utils loaded in process $pid"
