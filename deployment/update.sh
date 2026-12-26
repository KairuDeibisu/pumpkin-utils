#!/usr/bin/env bash
set -Eeuo pipefail
# Build the latest upstream Pumpkin master, then queue cutover.
if (( EUID != 0 )); then echo 'Run as root: update.sh' >&2; exit 1; fi
if [[ $# -gt 1 || ( $# -eq 1 && $1 != --check ) ]]; then echo 'Usage: update.sh [--check]' >&2; exit 2; fi
root=/opt/pumpkin
source_dir=$root/source
plugin_api_revision=78a398a077bf4dbc74e42f718a9b042478a47a65
upstream=https://github.com/Pumpkin-MC/Pumpkin.git
plugin_dir=$root/utils-plugin
plugin_binary=$plugin_dir/target/wasm32-wasip2/release/pumpkin_utils.wasm
ace_dir=$root/ace-studio/plugins
ace_binary=$ace_dir/target/wasm32-wasip2/release/ace_srv.wasm
pending=$root/.pending-update
deployed_file=$root/DEPLOYED_SHA
exec 9>/run/lock/pumpkin-update.lock
flock -n 9 || { echo 'Another Pumpkin update is running.' >&2; exit 1; }
[[ ! -e $pending ]] || { echo 'A completed build is already queued for cutover.' >&2; exit 1; }
[[ -f $deployed_file ]] || { echo "Missing $deployed_file" >&2; exit 1; }
[[ -f $plugin_dir/Cargo.toml ]] || { echo 'Pumpkin Utils plugin source is missing.' >&2; exit 1; }
[[ -f $ace_dir/ace-srv/Cargo.toml && -f $ace_dir/Cargo.toml ]] || { echo 'Ace SRV plugin source is missing.' >&2; exit 1; }
for manifest in "$plugin_dir/Cargo.toml" "$ace_dir/Cargo.toml"; do
  grep -F "rev = \"$plugin_api_revision\"" "$manifest" >/dev/null || {
    echo "Missing expected Pumpkin API 0.2 revision in $manifest" >&2
    exit 1
  }
done
[[ -z $(runuser -u pumpkin -- git -C "$source_dir" status --porcelain) ]] || { echo 'The source checkout has local changes.' >&2; exit 1; }
old_sha=$(cat "$deployed_file")
echo 'Fetching the latest upstream Pumpkin master...'
runuser -u pumpkin -- git -C "$source_dir" fetch --no-tags "$upstream" refs/heads/master
new_sha=$(runuser -u pumpkin -- git -C "$source_dir" rev-parse FETCH_HEAD)
echo "Deployed: $old_sha"
echo "Available: $new_sha"
if [[ ${1:-} == --check ]]; then exit 0; fi
if [[ $new_sha == "$old_sha" ]]; then echo 'Already up to date.'; exit 0; fi
# Check the candidate before modifying the checkout or building anything.
if ! runuser -u pumpkin -- git -C "$source_dir" show "$new_sha:crates/pumpkin-plugin-wit/v0.2/context.wit" \
    | grep -F 'register-command: async func' >/dev/null; then
  echo 'The upstream server revision predates the required WASM API 0.2.' >&2
  exit 1
fi
head_sha=$(runuser -u pumpkin -- git -C "$source_dir" rev-parse HEAD)
stage=''
cleanup() {
  local status=$?
  trap - EXIT
  if (( status != 0 )); then
    [[ -z $stage ]] || rm -rf "$stage"
    runuser -u pumpkin -- git -C "$source_dir" switch --detach "$head_sha" || true
  fi
  exit "$status"
}
trap cleanup EXIT
if [[ $head_sha != "$new_sha" ]]; then runuser -u pumpkin -- git -C "$source_dir" switch --detach "$new_sha"; fi
echo 'Building the upstream release while the live server runs...'
runuser -u pumpkin -- env HOME=/var/lib/pumpkin CARGO_HOME=/var/lib/pumpkin/.cargo \
  RUSTUP_HOME=/var/lib/pumpkin/.rustup CARGO_TARGET_DIR="$source_dir/target" \
  /var/lib/pumpkin/.cargo/bin/cargo build --manifest-path "$source_dir/Cargo.toml" \
  --locked --release -p pumpkin
test -s "$source_dir/target/release/pumpkin"
echo 'Building the Pumpkin Utils plugin against the pinned WASM API 0.2 SDK...'
runuser -u pumpkin -- env HOME=/var/lib/pumpkin CARGO_HOME=/var/lib/pumpkin/.cargo \
  RUSTUP_HOME=/var/lib/pumpkin/.rustup CARGO_TARGET_DIR="$plugin_dir/target" \
  /var/lib/pumpkin/.cargo/bin/cargo build --manifest-path "$plugin_dir/Cargo.toml" \
  --locked --release --target wasm32-wasip2
test -s "$plugin_binary"
echo 'Building Ace SRV against the pinned WASM API 0.2 SDK...'
runuser -u pumpkin -- env HOME=/var/lib/pumpkin CARGO_HOME=/var/lib/pumpkin/.cargo \
  RUSTUP_HOME=/var/lib/pumpkin/.rustup CARGO_TARGET_DIR="$ace_dir/target" \
  /var/lib/pumpkin/.cargo/bin/cargo build --manifest-path "$ace_dir/Cargo.toml" \
  --locked --release --target wasm32-wasip2 -p ace-srv
test -s "$ace_binary"
stage=$(mktemp -d "$root/.update-new.XXXXXXXX")
install -m 0755 "$source_dir/target/release/pumpkin" "$stage/pumpkin"
install -m 0644 "$plugin_binary" "$stage/pumpkin-utils.wasm"
install -m 0644 "$ace_binary" "$stage/ace-srv.wasm"
printf '%s\n' "$old_sha" > "$stage/old_sha"
printf '%s\n' "$new_sha" > "$stage/new_sha"
mv -T "$stage" "$pending"
stage=$pending
systemd-run --unit=pumpkin-update-cutover --collect --property=Type=exec \
  /usr/local/libexec/pumpkin-cutover.sh
echo "Build complete. Cutover task registered for $new_sha. It will announce the restart and wait 60 seconds."
