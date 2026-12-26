#!/usr/bin/env bash
set -Eeuo pipefail
old=/var/lib/pumpkin/server/plugins/pumpkin-bedrock-whitelist.wasm
backup=/var/lib/pumpkin/server/plugins/pumpkin-bedrock-whitelist.pre-pumpkin-utils-20261208
new=/var/lib/pumpkin/server/plugins/pumpkin-utils.wasm
build=/opt/pumpkin/utils-plugin/target/wasm32-wasip2/release/pumpkin_utils.wasm
test -s "$old"
test -s "$build"
test ! -e "$backup"
test ! -e "$new"
rollback() {
  local status=$?
  trap - EXIT
  if (( status != 0 )); then
    echo 'Initial plugin deployment failed; restoring the Bedrock whitelist plugin.' >&2
    systemctl stop pumpkin.service || true
    rm -f "$new"
    if [[ -e $backup ]]; then mv "$backup" "$old"; fi
    systemctl start pumpkin.service || true
  fi
  exit "$status"
}
trap rollback EXIT
/usr/local/bin/pumpkin-announce '[Server] Pumpkin utilities are being installed. The server will restart in 1 minute. Please get to a safe place.'
echo 'Restart warning delivered. Waiting 60 seconds...'
sleep 60
systemctl stop pumpkin.service
mv "$old" "$backup"
install -m 0644 "$build" "$new"
systemctl start pumpkin.service
ready=0
for _ in $(seq 1 20); do
  if systemctl is-active --quiet pumpkin.service \
    && curl -fsS --max-time 2 http://127.0.0.1:9090/health >/dev/null \
    && curl -fsS --max-time 2 http://127.0.0.1:19134/status >/dev/null; then
    ready=1
    break
  fi
  sleep 2
done
(( ready )) || { echo 'Pumpkin did not become healthy.' >&2; exit 1; }
pid=$(systemctl show -p MainPID --value pumpkin.service)
journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat \
  | grep -F 'Loaded pumpkin-utils (0.2.0)' >/dev/null \
  || { echo 'Pumpkin Utils did not load.' >&2; exit 1; }
echo "Pumpkin Utils loaded in process $pid"
