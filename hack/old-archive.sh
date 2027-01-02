#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:-}
out=${2:-}
admin_url=${KEEL_TEST_DATABASE_URL:-}
channel=${KEEL_CHANNEL:-https://dl.globalart.hu/keel}
channel_wait=${KEEL_CHANNEL_WAIT:-300}
timeout=${KEEL_PROVE_TIMEOUT:-60}
password=correct-horse-battery
passphrase="the passphrase of the old archive"
root_account=00000000000000000000000000
database=""
site=""
serve_pid=""

usage() {
  cat >&2 <<EOF
usage: hack/old-archive.sh <version> <archive>

Takes a released keel, fills an installation of it the way a server has it and writes the archive
that its own "keel backup --with-secret-key" makes. The archive is the one bin/keel/tests/restore_old.rs
restores with keel of this tree. It is made once per release and committed, since a release does not change.

KEEL_TEST_DATABASE_URL must point at a Postgres superuser connection. Every password in the archive is a
throwaway one: what the test needs to sign in lies in the archive as etc/snapshot.json.
EOF
}

fail() {
  echo "FAILED: $1" >&2
  exit 1
}

stop_serve() {
  [ -n "$serve_pid" ] || return 0
  local pid=$serve_pid status=0
  serve_pid=""
  kill -TERM "$pid" 2>/dev/null || true
  wait "$pid" || status=$?
  return "$status"
}

cleanup() {
  local code=$?
  trap - EXIT
  stop_serve || code=1
  if [ -n "$database" ]; then
    psql -X "$admin_url" -qAt -v ON_ERROR_STOP=1 -c "DROP DATABASE IF EXISTS \"$database\" WITH (FORCE)" >/dev/null || code=1
  fi
  if [ -n "$site" ]; then
    rm -rf "$site"
  fi
  exit "$code"
}

database_url() {
  local url=$1 name=$2
  local base=${url%%\?*}
  local query=${url#"$base"}
  local rest=${base#*://}
  local authority=${rest%%/*}
  local scheme=${base%"$rest"}
  echo "${scheme}${authority}/${name}${query}"
}

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

download() {
  local url=$1 to=$2
  local deadline=$((SECONDS + channel_wait)) left
  while left=$((deadline - SECONDS)) && [ "$left" -gt 0 ]; do
    if curl -fsSL --proto '=https' --proto-redir '=https' --connect-timeout 15 --max-time "$left" -o "$to" "$url"; then
      return
    fi
    sleep 5
  done
  fail "the channel did not give $url within ${channel_wait}s"
}

totp_code() {
  python3 - "$1" <<'EOF'
import base64, hashlib, hmac, struct, sys, time
secret = sys.argv[1]
key = base64.b32decode(secret + "=" * (-len(secret) % 8))
digest = hmac.new(key, struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
offset = digest[-1] & 15
print("%06d" % ((struct.unpack(">I", digest[offset:offset + 4])[0] & 0x7FFFFFFF) % 1000000))
EOF
}

run_keel() {
  "$keel" --config "$site/etc/config.yaml" "$@"
}

ctl() {
  local what=$1 answer
  shift
  answer=$(run_keel ctl "$@") || fail "ctl $1: $answer"
  jq -er "$what" <<<"$answer" || fail "ctl $1 answers no $what: $answer"
}

sql() {
  PGOPTIONS='-c search_path=keel' psql -X "$(database_url "$admin_url" "$database")" -qAt -v ON_ERROR_STOP=1 "$@"
}

sql_is() {
  local name=$1 expected=$2 actual
  actual=$(sql -c "$3")
  [ "$actual" = "$expected" ] || fail "$name: expected '$expected', got '$actual'"
}

case ${1:-} in
  -h | --help) usage; exit 0 ;;
esac
if [ -z "$version" ] || [ -z "$out" ]; then
  usage
  exit 2
fi
if [ -z "$admin_url" ]; then
  echo "KEEL_TEST_DATABASE_URL is not set" >&2
  exit 2
fi
for tool in curl jq psql python3 sha256sum tar zstd; do
  command -v "$tool" >/dev/null || fail "$tool is not installed"
done
case $version in
  0.6.2) sum=8d55cc1b9bfc808a5e38a3022674ff001da2fb8fe3a9efd24e6f6be5070c69a6 ;;
  *) fail "the checksum of keel $version is not pinned in this script" ;;
esac
case $out in /*) ;; *) out=$PWD/$out ;; esac
[ ! -e "$out" ] || fail "$out exists already"

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
site=$(mktemp -d)
mkdir -p "$site/release/files" "$site/run" "$site/lib" "$site/etc"

release=keel-$version-x86_64-linux-musl.tar.zst
download "$channel/versions/$version/manifest.json" "$site/release/manifest.json"
named=$(jq -er '.payload | @base64d | fromjson | .sha256' "$site/release/manifest.json")
[ "$named" = "$sum" ] || fail "the channel names keel $version by another checksum: $named"
download "$channel/versions/$version/$release" "$site/release/$release"
(cd "$site/release" && printf '%s  %s\n' "$sum" "$release" | sha256sum -c --strict --quiet) ||
  fail "$release is not the release"
zstd -q -d -c "$site/release/$release" | tar -x --no-same-owner -C "$site/release/files"
keel=$(find "$site/release/files" -type f -name keel -perm -u+x)
[ -x "$keel" ] || fail "$release carries no binary: $keel"
[ "$("$keel" --version)" = "keel $version" ] || fail "the binary is $("$keel" --version)"

database=keel_test_old_$(date +%s)_$$
port=$(free_port)
psql -X "$admin_url" -qAt -v ON_ERROR_STOP=1 -c "CREATE DATABASE \"$database\" TEMPLATE template1" >/dev/null
cat >"$site/etc/config.yaml" <<EOF
listen: 127.0.0.1:$port
socket: $site/run/core.sock
data_dir: $site/lib
database: $(database_url "$admin_url" "$database")
log: { level: info, format: text }
host: { socket: $site/run/agent.sock }
EOF

run_keel product enable panel
run_keel product enable dns
"$keel" --config "$site/etc/config.yaml" serve >"$site/serve.log" 2>&1 &
serve_pid=$!
for _ in $(seq 1 "$((timeout * 10))"); do
  if ! kill -0 "$serve_pid" 2>/dev/null; then
    serve_pid=""
    cat "$site/serve.log" >&2
    fail "keel serve exited before it was ready"
  fi
  ready=$(curl -s --cacert "$site/lib/tls/cert.pem" -o /dev/null -w '%{http_code}' "https://127.0.0.1:$port/readyz" 2>/dev/null) || ready=""
  [ "$ready" != 200 ] || break
  sleep 0.1
done
if [ "$ready" != 200 ]; then
  cat "$site/serve.log" >&2
  fail "keel serve did not answer within ${timeout}s"
fi

root=$(ctl .data.id keel.principal.create login=root level=admin "account=$root_account")
ctl .ok auth.password.set "principal=$root" "password=$password" >/dev/null
ctl .ok settings.set key=auth.shell_url value=https://panel.example >/dev/null
alice=$(ctl .data.id keel.account.create kind=user)
login=$(ctl .data.id keel.principal.create login=alice level=user "account=$alice")
ctl .ok auth.password.set "principal=$login" "password=$password" >/dev/null
secret=$(ctl .data.secret auth.totp.enroll --as alice)
ctl .ok auth.totp.confirm "code=\"$(totp_code "$secret")\"" --as alice >/dev/null
carol=$(ctl .data.id keel.account.create kind=user)
login=$(ctl .data.id keel.principal.create login=carol level=user "account=$carol")
ctl .ok auth.password.set "principal=$login" "password=$password" >/dev/null
ctl .ok keel.account.suspend "id=$carol" >/dev/null
stop_serve || fail "keel serve did not stop cleanly"

jq -n --arg alice "$alice" --arg carol "$carol" --arg password "$password" --arg totp "$secret" \
  '{alice: {account: $alice, password: $password, totp: $totp}, carol: {account: $carol}}' >"$site/etc/snapshot.json"

sql -v alice="$alice" -v carol="$carol" <<'EOF'
BEGIN;
INSERT INTO hosting_user (id, account_id, name, uid, home, state, created_at, updated_at) VALUES
  ('01KE0000000000000000000001', :'alice', 'alice', 20001, '/home/alice', 'active', now(), now()),
  ('01KE0000000000000000000002', :'carol', 'carol', 20002, '/home/carol', 'suspended', now(), now());
INSERT INTO hosting_database (id, account_id, user_id, name, state, error, created_at, updated_at) VALUES
  ('01KE0000000000000000000003', :'alice', '01KE0000000000000000000001', 'alice_shop', 'error', 'hosting.database.error.interrupted', now(), now()),
  ('01KE0000000000000000000004', :'alice', '01KE0000000000000000000001', 'alice_blog', 'pending', NULL, now(), now());
INSERT INTO hosting_database_user (id, account_id, user_id, name, state, error, created_at, updated_at) VALUES
  ('01KE0000000000000000000005', :'alice', '01KE0000000000000000000001', 'alice_shop', 'error', 'hosting.database.error.interrupted', now(), now()),
  ('01KE0000000000000000000006', :'carol', '01KE0000000000000000000002', 'carol_app', 'suspended', NULL, now(), now());
INSERT INTO hosting_database_grant (database_user_id, database_id) VALUES
  ('01KE0000000000000000000005', '01KE0000000000000000000003');
INSERT INTO dns_zone (id, account_id, name, serial, refresh, retry, expire, minimum, state, served, transfer_digest, created_at, updated_at) VALUES
  ('01KE0000000000000000000007', :'alice', 'alice.example', 2026122801, 3600, 900, 1209600, 300, 'active', true, 'published', now(), now());
INSERT INTO keel_kv (key, value) VALUES ('license_lease', '"signed lease text"');
INSERT INTO notify_problem (id, key, subject, severity, params_json, source, raised_at, updated_at) VALUES
  ('01KE0000000000000000000008', 'license.expired', 'installation', 'critical', '{}', 'license.lease', now(), now());
COMMIT;
EOF

sql_is "the module of the license" 1 "SELECT count(*) FROM keel_module WHERE id = 'license'"
sql_is "the clock of the license" 1 "SELECT count(*) FROM keel_kv WHERE key = 'license_clock'"
sql_is "the suspended account" suspended "SELECT state FROM keel_account WHERE id = '$carol'"
sql_is "the second factor of alice" 1 "SELECT count(*) FROM auth_totp WHERE confirmed_at IS NOT NULL"

run_keel product disable dns --switch-remote
KEEL_BACKUP_PASSPHRASE=$passphrase run_keel backup --with-secret-key --out "$out"
echo "wrote $out, $(stat -c %s "$out") bytes"
run_keel backup inspect "$out"
