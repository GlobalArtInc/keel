#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."

usage() {
  cat <<TEXT
usage: hack/vm-screens-stand/run.sh path/to/keel

Starts the binary with the product vm on a database of its own, signs in as an administrator and as a
customer in Russian and in English and takes the list of machines and the screen of a new machine at
1440 and 390 pixels: see screens.mjs. No node takes part: the browser answers for the data of the
screen. KEEL_TEST_DATABASE_URL must point at a Postgres superuser connection, STAND_FRONTEND at the
frontend directory with its dependencies and chromium installed. Output goes to \$STAND_OUT.
TEXT
}

case "${1:-}" in
  -h | --help) usage; exit 0 ;;
  '') usage >&2; exit 2 ;;
esac
keel=$1
case "$keel" in /*) ;; *) keel="$PWD/$keel" ;; esac
[ -x "$keel" ] || { echo "$keel is not an executable binary" >&2; exit 2; }
admin_url=${KEEL_TEST_DATABASE_URL:?is not set}
: "${STAND_FRONTEND:?is not set}"
out=${STAND_OUT:-$(mktemp -d)}
mkdir -p "$out/screens"

site=$(mktemp -d)
database="keel_test_screens_$(date +%s)_$$"
serve_pid=""

fail() {
  echo "FAILED: $1" >&2
  exit 1
}

cleanup() {
  local code=$?
  trap - EXIT
  if [ -n "$serve_pid" ]; then
    kill -TERM "$serve_pid" 2>/dev/null || true
    wait "$serve_pid" 2>/dev/null || code=1
    cp "$site/serve.log" "$out/serve.log"
  fi
  psql "$admin_url" -qAt -v ON_ERROR_STOP=1 -c "DROP DATABASE IF EXISTS \"$database\" WITH (FORCE)" >/dev/null || code=1
  rm -rf "$site"
  exit "$code"
}

database_url() {
  local base=${admin_url%%\?*}
  local query=${admin_url#"$base"}
  local rest=${base#*://}
  local scheme=${base%"$rest"}
  echo "${scheme}${rest%%/*}/${database}${query}"
}

run_keel() {
  "$keel" --config "$site/config.yaml" "$@"
}

created_id() {
  run_keel ctl "$@" --out json | python3 -c 'import json, sys; print(json.load(sys.stdin)["data"]["id"])'
}

principal() {
  local login=$1 level=$2 account=$3 lang=$4 id
  id=$(created_id keel.principal.create "login=$login" "level=$level" "account=$account" "lang=$lang")
  run_keel ctl auth.password.set "principal=$id" "password=$password" >/dev/null
}

trap cleanup EXIT

port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
password=$(python3 -c 'import secrets; print(secrets.token_hex(16))')
psql "$admin_url" -qAt -v ON_ERROR_STOP=1 -c "CREATE DATABASE \"$database\" TEMPLATE template1" >/dev/null
mkdir -p "$site/lib"
cat >"$site/config.yaml" <<TEXT
listen: 127.0.0.1:$port
socket: $site/core.sock
data_dir: $site/lib
database: $(database_url)
log: { level: info, format: text }
dns: { zones_dir: $site/zones, include_dir: $site/named }
TEXT

run_keel product enable vm >/dev/null
"$keel" --config "$site/config.yaml" serve >"$site/serve.log" 2>&1 &
serve_pid=$!
waited=0
until curl -sf --cacert "$site/lib/tls/cert.pem" -o /dev/null "https://127.0.0.1:$port/readyz" 2>/dev/null; do
  kill -0 "$serve_pid" 2>/dev/null || fail "keel serve exited before it was ready"
  [ "$waited" -lt 300 ] || fail "keel serve did not answer /readyz within 30s"
  sleep 0.1
  waited=$((waited + 1))
done

customer=$(created_id keel.account.create kind=user)
for lang in ru en; do
  principal "admin-$lang" admin 00000000000000000000000000 "$lang"
  principal "client-$lang" user "$customer" "$lang"
done

STAND_URL="https://127.0.0.1:$port" STAND_PASSWORD="$password" STAND_SCREENS="$out/screens" \
  node hack/vm-screens-stand/screens.mjs
