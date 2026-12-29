#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<END
usage: turn-on.sh <app>

Runs inside the throwaway Debian 13 machine as root. bin/ beside it holds the keel binary,
built with the products containers and demo, and the deploy directory of the release; run.sh
puts them there. install.sh installs a panel with demo alone and the product containers is
turned on through keel ctl as the account keel. The runners share their addresses with many
others and the registries limit what one address takes, so the machine takes the official
images and, for gitea, docker.io through a mirror; the pinned digests stay the same.
END
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  '') usage >&2; exit 2 ;;
esac
app=$1

mkdir -p out/logs
export STAND_LOG=$PWD/out/logs/turn-on.log
# shellcheck source=hack/containers-stand/lib.sh
. ./lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
TASK=

ctl() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" ctl "$@" --out json) 2>>"$STAND_LOG"; }
answers() { ctl "$1" | jq -e 'has("data")' >/dev/null; }
task_is_over() {
  case $(ctl task.get "id=$TASK" | jq -r '.data.state') in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}
turn_on() {
  local answer
  answer=$(ctl keel.product.enable id=containers) || true
  log "keel.product.enable: $answer"
  TASK=$(jq -r '.data.task.id // empty' <<<"$answer")
  [ -n "$TASK" ] || return 1
  eventually 900 task_is_over || true
  answer=$(ctl task.get "id=$TASK") || true
  log "task.get: $answer"
  [ "$(jq -r '.data.state' <<<"$answer")" = "done" ]
}
is_on() {
  local state
  state=$(ctl keel.product.list | jq -r '.data.data[] | select(.id == "containers").state')
  [ "$state" = enabled ] && answers containers.server.list
}

mirror() {
  printf '%s\n' '[[registry]]' "prefix = \"$1\"" "location = \"$1\"" \
    '[[registry.mirror]]' "location = \"$2\"" \
    >>/etc/containers/registries.conf.d/50-stand-mirror.conf
}

prepare() {
  run_fact apt-get update -q
  run_fact apt-get install -y -q --no-install-recommends \
    jq ca-certificates curl git python3 python3-yaml
  mkdir -p /etc/containers/registries.conf.d
  mirror public.ecr.aws/docker/library mirror.gcr.io/library
  if [ "$app" = gitea ]; then
    mirror docker.io mirror.gcr.io
  fi
  run_fact bash bin/deploy/install.sh --product demo --binary "$PWD/bin/keel" \
    --listen 127.0.0.1:1500 --yes
  eventually 60 answers keel.product.list
}

{
  if prepare && turn_on && eventually 180 is_on; then
    ok E1 "the product containers" "turned on by keel.product.enable"
  else
    fail E1 "the product containers" "it did not turn on"
    exit 1
  fi
} | tee -a out/results.txt
exit "${PIPESTATUS[0]}"
