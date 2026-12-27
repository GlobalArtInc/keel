# shellcheck shell=bash
# shellcheck disable=SC2034
ANSWERS=/etc/keel-setup/answers
TOOLS=/usr/local/lib/keel-setup
STATE=/var/lib/keel-setup
SHOWN=/run/keel-setup
LISTEN=0.0.0.0:1500
PORT=1500
KEEL=/opt/keel/bin/current
CERT=/var/lib/keel/tls/cert.pem
PRODUCTS_FORM='^[a-z][a-z0-9]*(,[a-z][a-z0-9]*)*$'
VERSION_FORM='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'

say() {
  printf '%s\n' "$*"
}

fail() {
  printf 'keel-setup: %s\n' "$1" >&2
  exit 1
}

answer() {
  sed -n "s/^$1=//p" "$ANSWERS" | head -n 1
}

put() {
  printf '%s\n' "${2//[[:cntrl:]]/ }" >"$SHOWN/$1.new"
  mv "$SHOWN/$1.new" "$SHOWN/$1"
}

shown() {
  if [ -f "$SHOWN/$1" ]; then
    cat "$SHOWN/$1"
  fi
}

address() {
  local found
  found=$(ip -o -4 route get 192.0.2.1 2>/dev/null | sed -nE 's/^.* src ([0-9.]+).*$/\1/p' | head -n 1) || true
  if [ -z "$found" ]; then
    found=$(hostname -I 2>/dev/null | awk '{ for (i = 1; i <= NF; i++) if ($i ~ /^[0-9.]+$/) { print $i; exit } }') || true
  fi
  if [ -z "$found" ]; then
    found=$(hostname -I 2>/dev/null | awk '{ if (NF) print "[" $1 "]" }') || true
  fi
  printf '%s\n' "$found"
}

setup_key() {
  local start
  start=$(systemctl show -p InvocationID --value keel.service 2>/dev/null) || return 1
  [ -n "$start" ] || return 1
  journalctl "_SYSTEMD_INVOCATION_ID=$start" --no-pager -o cat 2>/dev/null \
    | { grep -oE '/setup\?key=kok_[0-9a-f]{64}' || true; } | tail -n 1 | sed 's/^.*key=//'
}

administrator_exists() {
  local found
  found=$(cd / && setpriv --reuid=keel --regid=keel --init-groups \
    env -i PATH=/usr/bin:/bin HOME=/var/lib/keel "$KEEL" ctl keel.principal.list --out json 2>/dev/null) || return 1
  grep -qE '"level"[[:space:]]*:[[:space:]]*"admin"' <<<"$found"
}

fingerprint() {
  openssl x509 -in "$CERT" -noout -fingerprint -sha256 2>/dev/null | sed 's/^.*=//'
}

root_over_ssh() {
  [ -s /root/.ssh/authorized_keys ] || [ -e /etc/ssh/sshd_config.d/10-keel-root-password.conf ]
}
