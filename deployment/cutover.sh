#!/usr/bin/env bash
set -Eeuo pipefail
root=/opt/pumpkin
pending=$root/.pending-update
binary=$root/bin/pumpkin
server_dir=/var/lib/pumpkin/server
plugin=$server_dir/plugins/pumpkin-utils.wasm
ace=$server_dir/plugins/ace-srv.wasm
config=$server_dir/pumpkin.toml
exec 9>/run/lock/pumpkin-update.lock
flock 9
test -d "$pending"
old_sha=$(cat "$pending/old_sha")
new_sha=$(cat "$pending/new_sha")
[[ $(cat "$root/DEPLOYED_SHA") == "$old_sha" ]]
[[ $(runuser -u pumpkin -- git -C "$root/source" rev-parse HEAD) == "$new_sha" ]]
test -s "$pending/pumpkin"
test -s "$pending/pumpkin-utils.wasm"
test -s "$pending/ace-srv.wasm"
restart_started=0; binary_swapped=0; plugin_swapped=0; ace_swapped=0
rollback() {
  local status=$?
  trap - EXIT
  if (( status != 0 )); then
    echo 'Cutover failed; restoring the previous deployment.' >&2
    if (( restart_started )); then
      systemctl stop pumpkin.service || true
      if (( plugin_swapped )); then
        cp -p "$plugin.previous" "$plugin.rollback" && mv -f "$plugin.rollback" "$plugin" || true
      fi
      if (( ace_swapped )); then
        cp -p "$ace.previous" "$ace.rollback" && mv -f "$ace.rollback" "$ace" || true
      fi
      if (( binary_swapped )); then
      cp -p "$binary.previous" "$binary.rollback" && mv -f "$binary.rollback" "$binary" || true
        cp -p "$pending/pumpkin.toml" "$config.rollback" && mv -f "$config.rollback" "$config" || true
      fi
      systemctl start pumpkin.service || true
    fi
    runuser -u pumpkin -- git -C "$root/source" switch --detach "$old_sha" || true
    rm -rf "$pending"
  fi
  exit "$status"
}
trap rollback EXIT
players=$(curl -fsS --max-time 3 http://127.0.0.1:19134/status \
  | python3 -c 'import json, sys; print(int(json.load(sys.stdin)["players"]))') || players=1
if (( players > 0 )); then
  /usr/local/bin/pumpkin-announce '[Server] Pumpkin is updating and will restart in 1 minute. Please get to a safe place.'
  echo 'Restart warning delivered. Waiting 60 seconds...'
  sleep 60
fi
cp -p "$binary" "$binary.previous"
cp -p "$plugin" "$plugin.previous"
cp -p "$ace" "$ace.previous"
cp -p "$config" "$pending/pumpkin.toml"
restart_started=1
systemctl stop pumpkin.service
mv -f "$pending/pumpkin" "$binary"
binary_swapped=1
mv -f "$pending/pumpkin-utils.wasm" "$plugin"
plugin_swapped=1
mv -f "$pending/ace-srv.wasm" "$ace"
ace_swapped=1
systemctl start pumpkin.service
game_ready=0
for _ in $(seq 1 20); do
  if systemctl is-active --quiet pumpkin.service \
    && timeout 2 bash -c 'exec 3<>/dev/tcp/127.0.0.1/25575' 2>/dev/null \
    && curl -fsS --max-time 2 http://127.0.0.1:19134/status >/dev/null 2>&1; then
    game_ready=1; break
  fi
  sleep 2
done
(( game_ready )) || { echo 'New Pumpkin process did not become healthy.' >&2; exit 1; }
new_pid=$(systemctl show -p MainPID --value pumpkin.service)
plugins_loaded=0
for _ in $(seq 1 20); do
  if journalctl -u pumpkin.service -b _PID="$new_pid" --no-pager -o cat \
      | grep -F 'Loaded pumpkin-utils (' >/dev/null \
    && journalctl -u pumpkin.service -b _PID="$new_pid" --no-pager -o cat \
      | grep -F 'Loaded ace-srv (' >/dev/null; then
    plugins_loaded=1
    break
  fi
  sleep 1
done
(( plugins_loaded )) || { echo 'One or more Pumpkin plugins did not load in the new process.' >&2; exit 1; }
systemctl is-active --quiet pumpkin.service
[[ $(systemctl show -p MainPID --value pumpkin.service) == "$new_pid" ]]
printf '%s\n' "$new_sha" > "$root/DEPLOYED_SHA.new"
mv -f "$root/DEPLOYED_SHA.new" "$root/DEPLOYED_SHA"
rm -rf "$pending"
echo "Pumpkin and both plugins updated successfully to $new_sha"
