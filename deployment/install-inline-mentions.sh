#!/usr/bin/env bash
set -Eeuo pipefail

binary=/opt/pumpkin/bin/pumpkin
plugin=/var/lib/pumpkin/server/plugins/pumpkin-utils.wasm
new_binary=/opt/pumpkin/source/target/release/pumpkin
new_plugin=/opt/pumpkin/utils-plugin/target/wasm32-wasip2/release/pumpkin_utils.wasm
old_binary=/opt/pumpkin/bin/pumpkin.pre-inline-mentions-20261208
old_plugin=/var/lib/pumpkin/server/plugins/pumpkin-utils.pre-inline-mentions-20261208

test -s "$binary"
test -s "$plugin"
test -s "$new_binary"
test -s "$new_plugin"
test ! -e "$old_binary"
test ! -e "$old_plugin"
cp -p "$binary" "$old_binary"
cp -p "$plugin" "$old_plugin"

rollback() {
  local status=$?
  trap - EXIT
  if (( status != 0 )); then
    echo 'Chat update failed; restoring the prior server and plugin.' >&2
    systemctl stop pumpkin.service || true
    cp -p "$old_binary" "$binary" || true
    cp -p "$old_plugin" "$plugin" || true
    systemctl start pumpkin.service || true
  fi
  exit "$status"
}
trap rollback EXIT

/usr/local/bin/pumpkin-announce '[Server] Installing Java chat highlights and @ player completion. Pumpkin will restart in 1 minute. Please get to a safe place.'
echo 'Restart warning delivered. Waiting 60 seconds...'
sleep 60
systemctl stop pumpkin.service
install -m 0755 "$new_binary" "$binary"
install -m 0644 "$new_plugin" "$plugin"
systemctl start pumpkin.service

ready=0
for _ in $(seq 1 30); do
  pid=$(systemctl show -p MainPID --value pumpkin.service)
  if systemctl is-active --quiet pumpkin.service \
    && curl -fsS --max-time 2 http://127.0.0.1:9090/health >/dev/null 2>&1 \
    && curl -fsS --max-time 2 http://127.0.0.1:19134/status >/dev/null 2>&1 \
    && journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat | grep -F 'Loaded pumpkin-utils (0.4.0)' >/dev/null \
    && journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat | grep -F 'Loaded ace-srv (' >/dev/null; then
    ready=1
    break
  fi
  sleep 1
done
(( ready )) || { echo 'Pumpkin or a plugin did not become healthy.' >&2; exit 1; }
echo "Pumpkin Utils 0.4.0 and Ace SRV loaded in process $pid"
