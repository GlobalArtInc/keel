#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<END
usage: turn-on.sh <app> <podman|docker>

Runs inside the throwaway Debian 13 machine as root. bin/ beside it holds the keel binary,
built with the products containers, panel and demo, and the deploy directory of the release;
pebble.tar.gz is the ACME test server. run.sh puts them there. With docker, Docker of Debian
with userns-remap is installed first, as an administrator would have it. install.sh installs
a panel with demo alone, the products panel and containers and their components are turned on
through keel ctl as the account keel, pebble is started for the domain of the stand, which
/etc/hosts leads to this machine, and one hosting user is made. The runners share their
addresses with many others and the registries limit what one address takes, so with podman
the machine takes the official images and, for gitea, docker.io through a mirror, and with
docker docker.io through a mirror; the pinned digests stay the same.
END
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  '') usage >&2; exit 2 ;;
esac
app=$1
engine=${2:-}
case "$engine" in
  podman|docker) ;;
  *) usage >&2; exit 2 ;;
esac

mkdir -p out/logs
export STAND_LOG=$PWD/out/logs/turn-on.log
# shellcheck source=hack/containers-stand/lib.sh
. ./lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
DOMAIN=app.example.com
PRIVATE=/root/stand-private
ACME=$PWD/pebble
ACME_CA=/etc/keel/stand-acme-ca.pem
TASK=
PANEL_BEFORE=

ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json) 2>>"$STAND_LOG"; }
answers() { ctl "$1" | jq -e 'has("data")' >/dev/null; }
panel_pid() { systemctl show --value --property MainPID keel.service; }
panel_is_new() {
  local pid
  pid=$(panel_pid)
  [ "$pid" != 0 ] && [ "$pid" != "$PANEL_BEFORE" ]
}
task_is_over() {
  case $(ctl task.get "id=$TASK" | jq -r '.data.state') in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}
task_done() {
  local told
  eventually 900 task_is_over || true
  told=$(ctl task.get "id=$TASK") || true
  log "task.get: $told"
  [ "$(jq -r '.data.state' <<<"$told")" = "done" ]
}
product_is_on() {
  panel_is_new && ctl keel.product.list \
    | jq -e --arg id "$1" '.data.data[] | select(.id == $id) | .state == "enabled"' >/dev/null
}
turn_on() {
  local answer
  PANEL_BEFORE=$(panel_pid)
  answer=$(ctl keel.product.enable "id=$1") || true
  log "keel.product.enable $1: $answer"
  TASK=$(jq -r '.data.task.id // empty' <<<"$answer")
  [ -n "$TASK" ] && task_done && eventually 180 product_is_on "$1"
}
component_is_on() {
  ctl keel.component.list \
    | jq -e --arg id "$1" '.data.data[] | select(.id == $id) | .state == "on"' >/dev/null
}
component() {
  local answer
  if ! component_is_on "$1"; then
    answer=$(ctl keel.component.on "ids=[\"$1\"]") || true
    log "keel.component.on $1: $answer"
    TASK=$(jq -r '.data.task.id // empty' <<<"$answer")
    if [ -n "$TASK" ]; then
      task_done || return 1
    fi
  fi
  eventually 180 component_is_on "$1"
}

mirror() {
  printf '%s\n' '[[registry]]' "prefix = \"$1\"" "location = \"$1\"" \
    '[[registry.mirror]]' "location = \"$2\"" \
    >>/etc/containers/registries.conf.d/50-stand-mirror.conf
}

docker_engine() {
  mkdir -p /etc/docker
  printf '%s\n' '{"userns-remap": "default", "registry-mirrors": ["https://mirror.gcr.io"]}' \
    >/etc/docker/daemon.json || return 1
  run_fact apt-get install -y -q --no-install-recommends docker.io docker-cli || return 1
  eventually 60 run_fact docker info
}

docker_is_fit() {
  local version
  version=$(docker version --format '{{.Server.Version}}') || return 1
  [ "${version%%.*}" -ge 23 ] || return 1
  docker info --format '{{.SecurityOptions}}' | grep -q userns || return 1
  ! command -v podman >/dev/null
}

prepare() {
  run_fact apt-get update -q || return 1
  run_fact apt-get install -y -q --no-install-recommends \
    jq ca-certificates curl git openssl python3 python3-yaml || return 1
  if [ "$engine" = docker ]; then
    docker_engine || return 1
  else
    mkdir -p /etc/containers/registries.conf.d
    mirror public.ecr.aws/docker/library mirror.gcr.io/library || return 1
    if [ "$app" = gitea ]; then
      mirror docker.io mirror.gcr.io || return 1
    fi
  fi
  run_fact bash bin/deploy/install.sh --product demo --binary "$PWD/bin/keel" \
    --listen 127.0.0.1:1500 --yes || return 1
  eventually 60 answers keel.product.list
}

containers_on() {
  turn_on containers && eventually 180 answers containers.server.list || return 1
  component containers.container && component containers.stack && component containers.app || return 1
  if [ "$engine" = docker ]; then
    docker_is_fit
  else
    command -v podman >/dev/null && ! command -v docker >/dev/null
  fi
}

acme_server() {
  mkdir -p "$ACME/bin" "$PRIVATE" && chmod 0700 "$PRIVATE" || return 1
  run_fact tar -xzf pebble.tar.gz -C "$ACME/bin" || return 1
  run_fact install -m 0755 "$(find "$ACME/bin" -type f -name pebble)" /usr/local/bin/pebble || return 1
  run_fact openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj '/CN=Keel stand ACME CA' \
    -keyout "$ACME/ca.key" -out "$ACME/ca.pem" || return 1
  run_fact openssl req -newkey rsa:2048 -nodes -subj '/CN=localhost' \
    -keyout "$ACME/key.pem" -out "$ACME/server.csr" || return 1
  printf '%s\n' 'subjectAltName=DNS:localhost,IP:127.0.0.1' 'extendedKeyUsage=serverAuth' \
    'basicConstraints=CA:FALSE' >"$ACME/server.ext" || return 1
  run_fact openssl x509 -req -in "$ACME/server.csr" -CA "$ACME/ca.pem" -CAkey "$ACME/ca.key" \
    -CAcreateserial -days 30 -out "$ACME/cert.pem" -extfile "$ACME/server.ext" || return 1
  jq -n --arg cert "$ACME/cert.pem" --arg key "$ACME/key.pem" '{pebble: {
    listenAddress: "127.0.0.1:14000", managementListenAddress: "127.0.0.1:15000",
    certificate: $cert, privateKey: $key, httpPort: 80, tlsPort: 443,
    ocspResponderURL: "", externalAccountBindingRequired: false}}' >"$ACME/config.json" || return 1
  printf '127.0.0.1 %s\n' "$DOMAIN" >>/etc/hosts || return 1
  run_fact systemd-run --quiet --unit=stand-pebble --setenv=PEBBLE_VA_NOSLEEP=1 \
    --setenv=PEBBLE_WFE_NONCEREJECT=0 /usr/local/bin/pebble -config "$ACME/config.json" || return 1
  eventually 60 run_fact curl -fsS --cacert "$ACME/ca.pem" -o "$PRIVATE/roots.pem" \
    https://localhost:15000/roots/0
}

certificates() {
  acme_server || return 1
  run_fact install -m 0644 "$ACME/ca.pem" "$ACME_CA" || return 1
  printf '\nhosting_certificate:\n  directory_ca: %s\n' "$ACME_CA" >>/etc/keel/config.yaml || return 1
  run_fact systemctl restart keel.service || return 1
  eventually 120 answers hosting.certificate.list || return 1
  ctl settings.set key=hosting.certificate.directory value=https://localhost:14000/dir \
    | jq -e 'has("data")' >>"$STAND_LOG"
}

user_is_active() {
  ctl hosting.user.get "id=$1" | jq -e '.data.state == "active"' >/dev/null
}
hosting_user() {
  local account user
  account=$(ctl keel.account.create kind=user | jq -r '.data.id') || return 1
  user=$(ctl hosting.user.create name=standshop "account=$account" | jq -r '.data.id') || return 1
  eventually 180 user_is_active "$user"
}

step() {
  local number=$1 what=$2 hold=$3
  shift 3
  if "$@"; then
    ok "$number" "$what" "$hold"
  else
    fail "$number" "$what" "it did not work"
    exit 1
  fi
}

{
  step E1 "a clean Debian 13 with a panel" "installed with the product demo, engine $engine" prepare
  step E2 "the product panel" "turned on by keel.product.enable" turn_on panel
  step E2 "the component Sites" "on" component hosting.site
  step E3 "the product containers and its components" "turned on, the engine is $engine" containers_on
  step E4 "the ACME test server" "the panel orders its certificates there" certificates
  step E5 "a hosting user" "made and active" hosting_user
} | tee -a out/results.txt
exit "${PIPESTATUS[0]}"
