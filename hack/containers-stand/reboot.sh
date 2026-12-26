#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: reboot.sh <before|after|stranger|leave> <podman|podman-bind|docker>

Runs inside the throwaway Debian 13 machine as root, once before a reboot of the
machine and three times after it. bin/ beside it holds the keel binary, the test binary
reboot of keel-containers-agent, the agent.yaml and the uninstall.sh a release
ships; run.sh puts them there.

before: with podman on an empty server and with docker beside Docker of Debian,
keel containers setup prepares the server, its second run changes nothing, and
the test binary makes five containers: a wanted one with a port on the site address
and one on 127.0.0.1, one a person stopped, one that falls at once, one that ends and
one that asks the wanted one by its name. podman-bind is podman on a server where BIND
of Debian took the port 53 of every address before the setup. With podman the name is
asked before and after the reboot, and the name server of Podman listens on 1003.
after: the rules stood before the engine started, the wanted container came up,
the stopped one did not, the falling one became a problem, the port is closed to
the server itself, the rules come back after they are deleted, and a neighbour of
the server reaches neither port and reaches them without the rules. run.sh then
reaches the port from outside the machine as the address of the panel.
stranger: the panel gets another address, so run.sh becomes a stranger.
leave: the containers and the rules outlive the service, and uninstall.sh stops the
containers, keeps them and the port of the name server of Podman, and removes the
services and the rules.
EOF
}

phase=${1:-}
variant=${2:-}
engine=${variant%-bind}
case "$phase $variant" in
  "before podman"|"after podman"|"stranger podman"|"leave podman") ;;
  "before podman-bind"|"after podman-bind"|"stranger podman-bind"|"leave podman-bind") ;;
  "before docker"|"after docker"|"stranger docker"|"leave docker") ;;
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
NAMES=/etc/containers/containers.conf.d/10-keel.conf
STATE=/var/lib/keel-containers/watch.json
PANEL=10.0.2.2
OTHER_PANEL=10.0.2.3
HOST_IP=10.77.0.1
NEIGHBOUR_IP=10.77.0.2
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
storage_is_closed() {
  [ "$engine" != podman ] || [ "$(stat -c '%u:%g %a' /var/lib/containers/storage)" = "0:0 700" ]
}
table_is_gone() { ! has_table; }
does_not_run() { ! runs "$1"; }
said_at() {
  local address=$1 port=$2 said
  shift 2
  said=$("$@" timeout 3 bash -c "exec 3<>/dev/tcp/$address/$port && head -n 1 <&3") || true
  [ "$said" = answers ]
}
answers() { said_at "$SITE" 18080; }
is_closed() { ! answers; }
to_neighbour() { said_at "$1" "$2" ip netns exec nb; }
not_to_neighbour() { ! to_neighbour "$1" "$2"; }
has_table() { nft list table inet keel_containers; }
falls() { jq -e '.content.problems | any(.failure.key == "containers.failed.falls")' "$STATE"; }
listens() { grep -q "\"$1\"" <<<"$(ss -Hlnup "sport = :$2")"; }
finds_by_name() {
  local asking
  asking=$(podman ps --format '{{.Names}}' | grep '^asking-') || return 1
  [ "$(timeout 20 podman exec "$asking" nc -w 5 wanted 8080)" = answers ]
}
moment() { systemctl show --value --property "$2" "$1"; }

names() {
  if [ "$engine" != podman ]; then
    return
  fi
  verdict N1 "a container asks another one by its name" "it answers" "it does not" \
    eventually 60 finds_by_name
  verdict N1 "the name server of Podman" "it listens on 1003" "it does not listen on 1003" \
    listens aardvark-dns 1003
  if [ "$variant" = podman-bind ]; then
    verdict N1 "BIND beside Podman" "it listens on 53" "it does not listen on 53" listens named 53
  fi
}

neighbour_comes() {
  ip link add veth-h type veth peer name veth-n
  ip netns add nb
  ip link set veth-n netns nb
  ip addr add "$HOST_IP/24" dev veth-h
  ip link set veth-h up
  ip -n nb addr add "$NEIGHBOUR_IP/24" dev veth-n
  ip -n nb link set veth-n up
  ip -n nb route add default via "$HOST_IP" dev veth-n
  ip -n nb route add 127.0.0.0/8 via "$HOST_IP" dev veth-n
  sysctl -wq net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.veth-h.rp_filter=0
  ip netns exec nb sysctl -wq net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.veth-n.rp_filter=0 \
    net.ipv4.conf.all.route_localnet=1 net.ipv4.conf.veth-n.route_localnet=1
}

neighbour() {
  neighbour_comes
  verdict C6 "the port on the site address from a neighbour" "closed" "open" \
    not_to_neighbour "$SITE" 18080
  verdict C6 "the port on 127.0.0.1 from a neighbour" "closed" "open" \
    not_to_neighbour 127.0.0.1 18081
  systemctl stop keel-containers.service
  nft delete table inet keel_containers
  verdict C6 "the port on the site address from a neighbour without the rules" \
    "open, so prerouting closes it" "closed by something else" to_neighbour "$SITE" 18080
  if to_neighbour 127.0.0.1 18081; then
    ok C6 "the port on 127.0.0.1 from a neighbour without the rules" \
      "open, so prerouting closes it"
  else
    note C6 "the port on 127.0.0.1 from a neighbour without the rules" \
      "closed by this $engine itself"
  fi
  run_fact systemctl start keel-containers.service
  verdict C6 "the rules after the start of the service" "back" "not back" has_table
  ip netns del nb
}

before() {
  run_fact apt-get update -q
  run_fact apt-get install -y -q --no-install-recommends jq iproute2
  if [ "$engine" = docker ]; then
    run_fact apt-get install -y -q --no-install-recommends docker.io docker-cli
  fi
  if [ "$variant" = podman-bind ]; then
    run_fact apt-get install -y -q --no-install-recommends bind9
    verdict N1 "BIND before the setup" "it listens on 53" "it does not listen on 53" \
      eventually 30 listens named 53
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
  verdict S1 "the storage of the engine after the setup" "closed" "open" storage_is_closed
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
    '{engine: $engine, shared_ids: $shared, site_address: $site, panel_addresses: [$panel],
      site_users: {from: 100000, to: 165535}}')
  pull "$IMG_ALPINE" "$engine"
  run_fact env "KEEL_TEST_ENGINE=$engine" "KEEL_TEST_POLICY=$policy" \
    bin/reboot --ignored --nocapture
  verdict S1 "the storage of the engine with containers" "closed" "open" storage_is_closed
  verdict C5 "before the reboot" "the wanted container runs" "it does not run" \
    eventually 30 runs wanted
  names
  started_at >out/once
}

after() {
  verdict C5 "the wanted container after the reboot" "it runs" "it does not run" \
    eventually 120 runs wanted
  names
  verdict S1 "the storage of the engine after the reboot" "closed" "open" storage_is_closed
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
  neighbour
}

stranger() {
  sed -i -E "s|^( +panel_addresses: ).*|\1[$OTHER_PANEL]|" "$POLICY"
  run_fact systemctl restart keel-containers.service
}

leave() {
  systemctl stop keel-containers.service
  verdict C5 "the service is stopped" "the container runs on" "the container is down" runs wanted
  verdict C6 "the service is stopped" "the rules stay" "the rules are gone" has_table

  run_fact systemctl start keel-containers.service
  run_fact bash bin/uninstall.sh --yes
  verdict S2 "uninstall" "the containers are stopped" "one runs on" does_not_run wanted
  verdict S2 "uninstall" "the containers are kept" "they are gone" is_kept
  verdict S2 "uninstall" "the units are gone" "a unit is left" units_are_gone
  verdict S2 "uninstall" "the rules are gone" "the rules are left" table_is_gone
  if [ "$engine" = podman ]; then
    verdict S2 "uninstall" "the port of the name server is kept" "it is gone" test -f "$NAMES"
  fi
}

keep_journal() {
  journalctl --no-pager -b -u keel-containers.service -u "$unit" >>"$STAND_LOG" 2>&1 || true
}
trap keep_journal EXIT
"$phase" > >(tee -a out/results.txt)
