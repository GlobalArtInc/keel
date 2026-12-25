#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: reboot.sh <before|after> <podman|docker>

Runs inside the throwaway Debian 13 machine as root, once before a reboot of the
machine and once after it. bin/ beside it holds the keel binary, the test binary
reboot of keel-containers-agent, the agent.yaml and the uninstall.sh a release
ships; run.sh puts them there.

before: with podman on an empty server and with docker beside Docker of Debian,
keel containers setup prepares the server, its second run changes nothing, and
the test binary makes four containers: a wanted one with a port, one a person
stopped, one that falls at once and one that ends.
after: the rules stood before the engine started, the wanted container came up,
the stopped one did not, the falling one became a problem, the port is closed to
the server itself, the rules come back after they are deleted, and uninstall.sh
stops the containers, keeps them and removes the services and the rules.
EOF
}

phase=${1:-}
engine=${2:-}
case "$phase $engine" in
  "before podman"|"before docker"|"after podman"|"after docker") ;;
  "-h "|"--help ") usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

mkdir -p out/logs
export STAND_LOG=$PWD/out/logs/reboot-$phase.log
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
export DEBIAN_FRONTEND=noninteractive

KEEL=/opt/keel/bin/current
POLICY=/etc/keel/agent.yaml
STATE=/var/lib/keel-containers/watch.json
PANEL=10.0.2.2
SITE=$(ip -4 -o route get "$PANEL" | sed -nE 's/.* src ([0-9.]+).*/\1/p')
case "$engine" in
  podman) unit=keel-podman.service ;;
  docker) unit=docker.service ;;
esac

eventually() {
  local seconds=$1
  shift
  local deadline=$((SECONDS + seconds))
  until "$@"; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 1
  done
}

runs() { grep -q "^$1-" <<<"$("$engine" ps --format '{{.Names}}')"; }
once() { "$engine" ps --all --format '{{.Names}}' | grep '^once-'; }
started_at() { "$engine" inspect --format '{{.State.StartedAt}}' "$(once)"; }
wants_nothing() {
  local want
  want=$(jq -r 'select(.content.current.engine_name | startswith("once-")) | .content.want' \
    /var/lib/keel-containers/containers/*.json)
  [ "$want" = stopped ]
}
is_kept() { [ -n "$(once)" ] && "$engine" ps --all --format '{{.Names}}' | grep -q '^wanted-'; }
units_are_gone() {
  local unit
  for unit in keel-containers.service keel-podman.service keel-containers.slice; do
    [ ! -e "/etc/systemd/system/$unit" ] || return 1
  done
}
table_is_gone() { ! has_table; }
does_not_run() { ! runs "$1"; }
answers() {
  local said
  said=$(timeout 3 bash -c "exec 3<>/dev/tcp/$SITE/18080 && head -n 1 <&3") || true
  [ "$said" = answers ]
}
is_closed() { ! answers; }
has_table() { nft list table inet keel_containers; }
falls() { jq -e '.content.problems | any(.failure.key == "containers.failed.falls")' "$STATE"; }
moment() { systemctl show --value --property "$2" "$1"; }

before() {
  run_fact apt-get update -q
  run_fact apt-get install -y -q --no-install-recommends jq iproute2
  if [ "$engine" = docker ]; then
    run_fact apt-get install -y -q --no-install-recommends docker.io docker-cli
  fi
  install -d -m 0755 /opt/keel/bin /opt/keel/versions/stand
  install -m 0755 bin/keel /opt/keel/versions/stand/keel
  ln -sfn /opt/keel/versions/stand/keel "$KEEL"
  install -d -m 0750 /etc/keel
  install -m 0640 bin/agent.yaml "$POLICY"

  run_fact "$KEEL" containers setup --check --shared-ids=accept
  verdict S1 "setup --check" "the policy is untouched" "the policy has changed" \
    cmp bin/agent.yaml "$POLICY"
  run_fact "$KEEL" containers setup --shared-ids=accept
  verdict S1 "setup" "both services run" "a service does not run" \
    systemctl is-active keel-containers.service "$unit"
  local again
  again=$("$KEEL" containers setup --shared-ids=accept 2>>"$STAND_LOG")
  verdict S1 "setup once more" "nothing to change" "it said: ${again//$'\n'/; }" \
    test "$again" = "nothing to change"

  sed -i -E "s|^( +)shared_ids: .*|&\n\1site_address: $SITE\n\1panel_addresses: [$PANEL]|" "$POLICY"
  run_fact systemctl restart keel-containers.service
  local shared=refuse policy
  if [ "$engine" = docker ]; then
    shared=accept
  fi
  policy=$(jq -nc --arg engine "$engine" --arg shared "$shared" --arg site "$SITE" \
    --arg panel "$PANEL" \
    '{engine: $engine, shared_ids: $shared, site_address: $site, panel_addresses: [$panel]}')
  pull "$IMG_ALPINE" "$engine"
  run_fact env "KEEL_TEST_ENGINE=$engine" "KEEL_TEST_POLICY=$policy" \
    bin/reboot --ignored --nocapture
  verdict C5 "before the reboot" "the wanted container runs" "it does not run" \
    eventually 30 runs wanted
  started_at >out/once
}

after() {
  verdict C5 "the wanted container after the reboot" "it runs" "it does not run" \
    eventually 120 runs wanted
  local ready started
  ready=$(moment keel-containers.service ActiveEnterTimestampMonotonic)
  started=$(moment "$unit" ExecMainStartTimestampMonotonic)
  verdict C5 "the rules and the engine" \
    "the rules stood at $ready us and $unit started at $started us" \
    "$unit started at $started us and the rules stood at $ready us" \
    test "$ready" -gt 0 -a "$ready" -le "$started"
  verdict C5 "a container that keeps falling" "it is a problem" "there is no problem" \
    eventually 90 falls
  verdict C5 "the container a person stopped" "it stays down" "it runs" does_not_run stopped
  verdict C5 "a container that is never restarted" "it is not started again" "it is started again" \
    test "$(started_at)" = "$(cat out/once)"
  verdict C5 "its record" "it is stopped" "it still wants to run" eventually 30 wants_nothing
  verdict C6 "a port on the site address" "closed to the server itself" "open" is_closed
  nft delete table inet keel_containers
  verdict C6 "the same port without the rules" "open, so the rules close it" \
    "closed by something else" answers
  verdict C6 "the rules after they are deleted" "back within 35 seconds" "not back" \
    eventually 35 has_table
  verdict C6 "the port after that" "closed" "open" is_closed
  systemctl stop keel-containers.service
  verdict C5 "the service is stopped" "the container runs on" "the container is down" runs wanted
  verdict C6 "the service is stopped" "the rules stay" "the rules are gone" has_table

  run_fact systemctl start keel-containers.service
  run_fact bash bin/uninstall.sh --yes
  verdict S2 "uninstall" "the containers are stopped" "one runs on" does_not_run wanted
  verdict S2 "uninstall" "the containers are kept" "they are gone" is_kept
  verdict S2 "uninstall" "the units are gone" "a unit is left" units_are_gone
  verdict S2 "uninstall" "the rules are gone" "the rules are left" table_is_gone
}

keep_journal() {
  journalctl --no-pager -b -u keel-containers.service -u "$unit" >>"$STAND_LOG" 2>&1 || true
}
trap keep_journal EXIT
"$phase" > >(tee -a out/results.txt)
