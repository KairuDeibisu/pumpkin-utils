#!/usr/bin/env bash
set -Eeuo pipefail
/usr/local/bin/pumpkin-announce '[Server] Applying Discord bridge settings. Pumpkin will restart in 1 minute. Please get to a safe place.'
echo 'Restart warning delivered. Waiting 60 seconds...'
sleep 60
systemctl restart pumpkin.service
ready=0
for _ in $(seq 1 30); do
  pid=$(systemctl show -p MainPID --value pumpkin.service)
  if systemctl is-active --quiet pumpkin.service \
    && curl -fsS --max-time 2 http://127.0.0.1:9090/health >/dev/null 2>&1 \
    && curl -fsS --max-time 2 http://127.0.0.1:19134/status >/dev/null 2>&1 \
    && journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat | grep -F 'Loaded pumpkin-utils (' >/dev/null \
    && journalctl -u pumpkin.service -b _PID="$pid" --no-pager -o cat | grep -F 'Loaded ace-srv (' >/dev/null; then
    ready=1
    break
  fi
  sleep 1
done
(( ready )) || { echo 'Pumpkin or a plugin did not become healthy.' >&2; exit 1; }
echo "Pumpkin and both plugins loaded in process $pid"
