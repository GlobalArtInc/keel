#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh

usage() {
  cat <<EOT
usage: checks/90-node-hold.sh <podman|podman-bind|docker> <empty|held>

Runs inside the throwaway machine as root, from "reboot.sh before", and asks
keel agent check --stage empty, which uninstall.sh and keel agent enroll rely on.
empty: after the setup and before a container is made through Keel. A foreign container does not
hold the server; the engine of Keel does while its unit is stopped and while it is frozen, and it
runs again at the end. held: the six containers made through Keel, a stopped one among them, hold it.
EOT
}

engine=${1:-}
engine=${engine%-bind}
case "$engine" in
  podman) unit=keel-podman.service units=(keel-podman.service) ;;
  docker) unit=docker.service units=(docker.socket docker.service) ;;
  *) usage >&2; exit 2 ;;
esac

KEEL=/opt/keel/bin/current
FOREIGN="hold-foreign"
LONGEST=20
said=

ask() {
  local code=0
  said=$(timeout 60 "$KEEL" agent check --stage empty 2>&1) || code=$?
  log "keel agent check --stage empty ended with $code: $said"
  return "$code"
}

refuses() {
  local word code=0
  ask || code=$?
  [ "$code" -eq 1 ] || return 1
  for word in "$@"; do
    grep -qF -- "$word" <<<"$said" || return 1
  done
}

refuses_in_time() {
  local began=$SECONDS
  refuses "$@" || return 1
  [ $((SECONDS - began)) -le "$LONGEST" ]
}

is_off() { ! systemctl is-active --quiet "$unit"; }
freeze() { run_fact systemctl kill --kill-whom=main --signal=STOP "$unit"; }
thaw() { run_fact systemctl kill --kill-whom=main --signal=CONT "$unit"; }

restore() {
  thaw || true
  systemctl start "${units[@]}" >>"$STAND_LOG" 2>&1 || true
  "$engine" rm --force "$FOREIGN" >>"$STAND_LOG" 2>&1 || true
}

empty() {
  trap restore EXIT
  run_fact "$engine" run --detach --name "$FOREIGN" --network none "$IMG_ALPINE" sleep 9000
  verdict H1 "a server with a foreign container alone" "it may go" "it is held" ask
  run_fact "$engine" rm --force "$FOREIGN"

  run_fact systemctl stop "${units[@]}"
  verdict H2 "a server whose $unit is stopped" "it is held and the unit is named" \
    "it may go, or the unit is not named" refuses "$unit is not active"
  verdict H2 "$unit after the question" "it was not woken" "it was woken" is_off
  run_fact systemctl start "${units[@]}"
  verdict H2 "the server after the start of $unit" "it may go" "it is held" eventually 60 ask

  freeze
  verdict H3 "a server whose $unit is frozen" "it is held, within $LONGEST seconds" \
    "it may go, or the answer takes longer" \
    refuses_in_time "$engine" "so what it keeps for Keel is not known"
  thaw
  verdict H3 "the server after that" "it may go" "it is held" eventually 60 ask
}

held() {
  verdict H4 "a server with containers of Keel" "it is held by all six" \
    "it may go, or not all six are counted" refuses "containers of Keel: 6 ("
}

id keel >>"$STAND_LOG" 2>&1 || run_fact useradd --system --no-create-home keel
case "${2:-}" in
  empty) empty ;;
  held) held ;;
  *) usage >&2; exit 2 ;;
esac
