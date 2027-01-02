#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

timeout=${KEEL_PROVE_TIMEOUT:-30}
keel=${1:-}
admin_url=${KEEL_TEST_DATABASE_URL:-}
suite=frontend/e2e/webmail
mount=/run/keel-webmail
client="keel-webmail"
work=""
served=""
database=""
serve_pid=""
unbound_pid=""
hostile_pid=""

usage() {
  cat >&2 <<EOT
usage: hack/webmail-e2e.sh path/to/keel [playwright arguments...]

Starts the panel with a hostile service behind /webmail and proves in Chromium, Firefox and WebKit that no
page of that service reaches the panel, though they share an address. The same page is then opened where the
bounds of the panel are missing, so a browser that could not do it anyway is told apart.

For a throwaway machine: it makes the user $client and $mount with sudo, as the setup of the mail
does, and removes both. KEEL_TEST_DATABASE_URL must point at a Postgres superuser connection, and the
browsers of playwright have to be installed.
EOT
}

fail() {
  echo "FAILED: $1" >&2
  exit 1
}

stop() {
  local pid=$1
  [ -n "$pid" ] || return 0
  kill -TERM "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}

cleanup() {
  local code=$?
  trap - EXIT
  stop "$unbound_pid"
  stop "$serve_pid"
  if [ -n "$hostile_pid" ]; then
    sudo kill -TERM "$hostile_pid" || true
    wait "$hostile_pid" 2>/dev/null || true
  fi
  if [ "$code" -ne 0 ] && [ -f "$work/serve.log" ]; then
    grep -E ' (WARN|ERROR) ' "$work/serve.log" | tail -n 40 | sed 's/^/  /' >&2 || true
    cat "$work/unbound.log" >&2 || true
  fi
  if [ -n "$served" ]; then
    sudo rm -rf "$mount"
    sudo userdel "$client" || code=1
  fi
  if [ -n "$database" ]; then
    psql "$admin_url" -qAt -v ON_ERROR_STOP=1 \
      -c "DROP DATABASE IF EXISTS \"$database\" WITH (FORCE)" >/dev/null || code=1
  fi
  [ -z "$work" ] || rm -rf "$work" "$served"
  [ "$code" -ne 0 ] || echo "no page of the hostile client reached the panel"
  exit "$code"
}

database_url() {
  local url=$1 name=$2
  local base=${url%%\?*}
  local query=${url#"$base"}
  local rest=${base#*://}
  local authority=${rest%%/*}
  echo "${base%"$rest"}${authority}/${name}${query}"
}

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

spki_of() {
  openssl x509 -in "$1" -pubkey -noout | openssl pkey -pubin -outform der \
    | openssl dgst -sha256 -binary | base64
}

ctl() { "$keel" --config "$work/config.yaml" ctl "$@" >"$work/ctl.json"; }

eventually() {
  local what=$1 left=$((timeout * 10))
  shift
  until "$@"; do
    left=$((left - 1))
    [ "$left" -gt 0 ] || { sed 's/^/  /' "$work"/*.log >&2; fail "$what"; }
    sleep 0.1
  done
}

answers() {
  [ "$(curl -s --cacert "$work/lib/tls/cert.pem" -o /dev/null -w '%{http_code}' "$1")" = "$2" ]
}

if [ -z "$keel" ] || [ -z "$admin_url" ]; then
  usage
  exit 2
fi
shift
case $keel in /*) ;; *) keel=$PWD/$keel ;; esac
[ -x "$keel" ] || fail "$keel is not an executable binary"
[ ! -e "$mount" ] || fail "$mount is there already; this is for a throwaway machine"

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

work=$(mktemp -d)
database="keel_test_webmail_$(date +%s)_$$"
port=$(free_port)
unbound_port=$(free_port)
psql "$admin_url" -qAt -v ON_ERROR_STOP=1 -c "CREATE DATABASE \"$database\" TEMPLATE template1" >/dev/null
mkdir -p "$work/run" "$work/lib"
cat >"$work/config.yaml" <<EOF
listen: 127.0.0.1:$port
socket: $work/run/core.sock
data_dir: $work/lib
database: $(database_url "$admin_url" "$database")
log: { level: info, format: text }
host: { socket: $work/agent.sock }
update: { channel_url: "https://127.0.0.1:9/keel/" }
EOF

served=$(mktemp -d)
chmod 0755 "$served"
install -m 0644 "$suite"/*.mjs "$served/"
sudo useradd --system --no-create-home --shell /usr/sbin/nologin "$client"
sudo install -d -o "$client" -g "$(id -gn)" -m 2750 "$mount"
sudo -u "$client" "$(command -v node)" "$served/hostile.mjs" "$served" "$mount/http.sock" &
hostile_pid=$!
eventually "the hostile client does not listen" test -S "$mount/http.sock"

"$keel" --config "$work/config.yaml" product enable demo >/dev/null
"$keel" --config "$work/config.yaml" serve >"$work/serve.log" 2>&1 &
serve_pid=$!
eventually "the panel did not answer" answers "https://localhost:$port/readyz" 200
eventually "the hostile client is not behind the panel" \
  answers "https://localhost:$port/webmail/attacks.mjs" 200
node "$served/hostile.mjs" "$served" none "$unbound_port" "$work/lib/tls/cert.pem" \
  "$work/lib/tls/key.pem" "$port" >"$work/unbound.log" 2>&1 &
unbound_pid=$!
eventually "the panel without bounds did not answer" answers "https://localhost:$unbound_port/readyz" 200

password=$(python3 -c 'import secrets; print(secrets.token_hex(16))')
ctl settings.set key=auth.rate.guest_per_minute value=1000
ctl keel.principal.create login=root level=admin account=00000000000000000000000000 --out json
principal=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["data"]["id"])' "$work/ctl.json")
ctl auth.password.set "principal=$principal" "password=$password"

cd frontend
env "KEEL_E2E_URL=https://localhost:$port" "KEEL_E2E_UNBOUND_URL=https://localhost:$unbound_port" \
  "KEEL_E2E_ROOT_PASSWORD=$password" "KEEL_E2E_SPKI=$(spki_of "$work/lib/tls/cert.pem")" \
  pnpm exec playwright test -c e2e/webmail/playwright.config.ts boundary "$@"
