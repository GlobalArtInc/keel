#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: server.sh <prepare|foreign-on|foreign-off|journal>

Runs as root inside the throwaway Debian 13 machine of the screens. bin/ beside it holds the keel
binary, built with demo, containers and guard, and the deploy directory of the release; run.sh puts them there.

prepare: installs a panel on every address, the programs whose ports the screen lists, a container
that publishes a port, the first administrator with \$STAND_PASSWORD and the language \$STAND_LANG, and turns the product guard on.

foreign-on, foreign-off: brings another firewall up beside the panel and takes it away.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  prepare|foreign-on|foreign-off|journal) ;;
  *) usage >&2; exit 2 ;;
esac

# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
MIRROR=${STAND_MIRROR:-mirror.gcr.io/library}
APT_LIMIT=420

stage() { printf '==> stand: %s\n' "$1"; }
packages() {
  systemd-run --quiet --wait --collect --pipe -p RuntimeMaxSec="$APT_LIMIT" \
    --setenv=DEBIAN_FRONTEND=noninteractive apt-get "$@" </dev/null && return 0
  printf 'apt-get %s failed or did not finish within %s s\n' "$*" "$APT_LIMIT" >&2
  return 1
}

ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json); }
answers() { ctl keel.product.list | jq -e 'has("data")' >/dev/null; }

install_panel() {
  packages update -q
  packages install -y -q --no-install-recommends jq curl ca-certificates openssl
  bash bin/deploy/install.sh --product demo --binary "$PWD/bin/keel" --listen 0.0.0.0:1500 --yes
  eventually 60 answers
}

programs() {
  debconf-set-selections <<'END'
postfix postfix/mailname string panel.example
postfix postfix/main_mailer_type select Internet Site
END
  packages install -y -q --no-install-recommends \
    nginx ssl-cert redis-server mariadb-server bind9 postfix dovecot-imapd
  cat >/etc/nginx/conf.d/stand.conf <<'END'
server {
    listen 443 ssl;
    ssl_certificate /etc/ssl/certs/ssl-cert-snakeoil.pem;
    ssl_certificate_key /etc/ssl/private/ssl-cert-snakeoil.key;
}
END
  sed -i 's/^bind .*/bind * -::*/' /etc/redis/redis.conf
  local conf
  for conf in /etc/postgresql/*/main/conf.d; do
    printf "listen_addresses = '*'\n" >"$conf/stand.conf"
  done
  systemctl restart nginx redis-server postgresql named postfix dovecot
  eventually 60 answers
}

container() {
  local image=$MIRROR/nginx:1.27-alpine
  "$KEEL" containers setup --shared-ids=accept
  eventually 120 podman pull "$image"
  podman run -d --name shop -p 8081:80 "$image"
}

create_admin() {
  local key
  key=$(journalctl -u keel.service --no-pager -o cat | grep -oE '/setup\?key=kok_[0-9a-f]{64}' \
    | tail -n 1 | sed 's/^.*key=//')
  [ -n "$key" ] || return 1
  jq -n --arg key "$key" --arg password "$STAND_PASSWORD" \
    '{key: $key, login: "root", password: $password}' \
    | curl -sS -k -H 'Content-Type: application/json' --data-binary @- \
      https://127.0.0.1:1500/api/v1/call/keel.setup.admin \
    | jq -e '.ok'
}

speaks() {
  local id
  id=$(ctl keel.principal.list search=root | jq -er '.data.data[] | select(.login == "root") | .id')
  ctl keel.principal.update "id=$id" "lang=$1" | jq -e '.data.id'
}

task_is_over() {
  case $(ctl task.get "id=$1" | jq -r .data.state) in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}
guard_is_on() {
  ctl keel.product.list | jq -e '.data.data[] | select(.id == "guard") | .state == "enabled"' >/dev/null
}
enable_guard() {
  local answer task
  answer=$(ctl keel.product.enable id=guard)
  printf '%s\n' "$answer"
  task=$(jq -er .data.task.id <<<"$answer")
  eventually 600 task_is_over "$task"
  ctl task.get "id=$task"
  [ "$(ctl task.get "id=$task" | jq -r .data.state)" = "done" ] && eventually 180 guard_is_on
}

foreign_on() {
  packages install -y -q --no-install-recommends ufw
  ufw allow 22/tcp
  ufw allow 1500/tcp
  ufw --force enable
}

foreign_off() {
  ufw --force disable
  packages purge -y -q ufw
  nft delete table ip filter 2>/dev/null || true
  nft delete table ip6 filter 2>/dev/null || true
}

case $1 in
  prepare)
    set -e
    stage 'installing the panel'
    install_panel
    stage 'installing the programs'
    programs
    stage 'starting the container'
    container
    stage 'creating the administrator'
    create_admin
    speaks "$STAND_LANG"
    stage 'turning guard on'
    enable_guard
    ss -lntup
    ;;
  foreign-on) set -e; foreign_on ;;
  foreign-off) set -e; foreign_off ;;
  journal) journalctl --no-pager -b -u keel.service -u keel-privileged.service -u keel-guard.service ;;
esac
