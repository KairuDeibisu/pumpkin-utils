#!/usr/bin/env bash
set -Eeuo pipefail
plugin=/var/lib/pumpkin/server/plugins/ace-srv.wasm
build=/opt/pumpkin/ace-studio/plugins/target/wasm32-wasip2/release/ace_srv.wasm
test ! -e "$plugin"
test -s "$build"
python3 - <<'PY'
import tomllib
from pathlib import Path
server = Path('/var/lib/pumpkin/server')
config = tomllib.loads((server / 'pumpkin.toml').read_text())
override = config['plugins']['overrides']['ace-srv']
assert override['environment']['ACE_SRV_BOT_TOKEN']
assert 'sys.env.ACE_SRV_BOT_TOKEN' in override['allowed_permissions']
channel = tomllib.loads((server / 'plugins/data/ace-srv/config.toml').read_text())['channels']['global']
assert channel == '1579094925189062736'
PY
rollback() {
  local status=$?
  trap - EXIT
  if (( status != 0 )); then
    echo 'Ace SRV deployment failed; removing new plugin and restoring service.' >&2
    systemctl stop pumpkin.service || true
    rm -f "$plugin"
    systemctl start pumpkin.service || true
  fi
  exit "$status"
}
trap rollback EXIT
/usr/local/bin/pumpkin-announce '[Server] Installing the Discord bridge. Pumpkin will restart in 1 minute. Please get to a safe place.'
echo 'Restart warning delivered. Waiting 60 seconds...'
sleep 60
systemctl stop pumpkin.service
install -m 0644 "$build" "$plugin"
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
loaded=0
for _ in $(seq 1 20); do
  if journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat \
    | grep -F 'Loaded ace-srv (0.1.0)' >/dev/null; then
    loaded=1
    break
  fi
  sleep 1
done
(( loaded )) || { echo 'Ace SRV did not load.' >&2; exit 1; }
echo "Ace SRV loaded in process $pid"
