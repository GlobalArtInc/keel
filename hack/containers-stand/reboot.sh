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
keel containers address opens the ports on the address of the machine for the panel alone, and
the test binary makes six containers: a wanted one with a port on the site address
and one on 127.0.0.1, an older one that was given no name in its network, one with a port
on 127.0.0.1 a person stopped, one with such a port that falls at once, one that ends and one
that asks the wanted one by its name. Then it updates the wanted and the older one, and both
answer by their names after that and after the reboot. Last, a container made past Keel with
restart: always and a volume is taken under management, and the machine is rebooted while the new
one is checked. podman-bind is podman on a server
where BIND of Debian took the port 53 of every address before the setup. With podman the
name server listens on 1003.
Before the containers are made the file with that port is taken away: while a real name
server runs on another port neither the setup nor the service writes it, and once it is
gone the service writes it and restarts Podman, as after an update of keel. In between,
beside BIND, the test binary gets the refusal the file is there to prevent.
checks/90-node-hold.sh asks before the containers and after them whether the server may go as a node.
checks/85-signals.sh ends both phases: before makes five more containers and asks, as after does,
whom their processes can send a signal.
after: the rules stood before the engine started, the wanted container came up,
the stopped one did not, the falling one became a problem, the port is closed to
the server itself, a process of another user that takes the port of the stopped or of the
falling one gets no connection until the rules are deleted, they come back, and a neighbour of
the server reaches neither port and reaches them without the rules. run.sh then
reaches the port from outside the machine as the address of the panel.
Of the container that was being taken under management and of the new one just one is left, and it
runs. Another such container is taken under management then, and the engine is restarted while the
new one is checked: Docker starts the previous one again and it gets its place back with its restart
policy, Podman leaves it stopped and the new one stays. Each of the two writers holds a lock on a
file in the volume and leaves a mark when the other one has it.
With Podman podman-restart.service is enabled before the reboot, so that it starts the previous one.
stranger: keel containers address gives the panel another address, so run.sh becomes a stranger.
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
SQUATTED=([18082]="a person stopped" [18083]="keeps falling")
squatters=()
WRITER='exec 9>>/data/lock; flock -n 9 || echo met >>/data/met; exec sleep 9000'
TAKEN=01jfz3qk5v8n2m4r6t7w9xy
SITE=$(ip -4 -o route get "$PANEL" | sed -nE 's/.* src ([0-9.]+).*/\1/p')
case "$engine" in
  podman) unit=keel-podman.service ;;
  docker) unit=docker.service ;;
esac

runs() { grep -q "^$1-" <<<"$("$engine" ps --format '{{.Names}}')"; }
once() { "$engine" ps --all --format '{{.Names}}' | grep '^once-'; }
started_at() { "$engine" inspect --format '{{.State.StartedAt}}' "$(once)"; }
wants_nothing() {
  local want
  want=$(jq -r 'select(.content.current.engine_name | startswith("once-")) | .content.want' \
    /var/lib/keel-containers/containers/*.json)
  [ "$want" = stopped ]
}
is_kept() { [ -n "$(once)" ] && grep -q '^wanted-' <<<"$("$engine" ps --all --format '{{.Names}}')"; }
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
squatter_listens() { grep -q . <<<"$(ss -Hltn "sport = :$1")"; }
squatter_comes() {
  setpriv --reuid=65534 --regid=65534 --clear-groups \
    socat "TCP-LISTEN:$1,bind=127.0.0.1,fork,reuseaddr" SYSTEM:'echo answers' \
    >>"$STAND_LOG" 2>&1 &
  squatters+=("$!")
  eventually 10 squatter_listens "$1"
}
squatter_is_heard() { said_at 127.0.0.1 "$1"; }
squatter_is_refused() {
  local said
  said=$(timeout 3 bash -c "exec 3<>/dev/tcp/127.0.0.1/$1" 2>&1) && return 1
  grep -qF "Connection refused" <<<"$said"
}
squatters_are_refused() {
  local port
  for port in "${!SQUATTED[@]}"; do
    verdict C6 "the port of the container that ${SQUATTED[$port]}, $1" "refused" \
      "the other process is reached, or nobody refuses" squatter_is_refused "$port"
  done
}
to_neighbour() { said_at "$1" "$2" ip netns exec nb; }
not_to_neighbour() { ! to_neighbour "$1" "$2"; }
has_table() { nft list table inet keel_containers; }
is_told() { jq -e --arg key "$1" '.content.problems | any(.failure.key == $key)' "$STATE"; }
falls() { is_told containers.failed.falls; }
listens() {
  local program=$1 port=$2 address=${3:-[^[:space:]]+}
  grep -Eq "[[:space:]]${address}:${port}[[:space:]].*\"$program\"" <<<"$(ss -Hlnup "sport = :$port")"
}
no_name_server() { ! listens aardvark-dns "$1"; }
has_no_names() { [ ! -e "$NAMES" ]; }
said_later() { grep -qF "its port changes at the next start of the server" <<<"$1"; }
service_said_later() { said_later "$(journalctl --no-pager -b -u keel-containers.service)"; }
podman_is_new() {
  systemctl is-active keel-podman.service && [ "$(moment keel-podman.service MainPID)" != "$1" ]
}
service_is_new() {
  systemctl is-active keel-containers.service \
    && [ "$(moment keel-containers.service MainPID)" != "$1" ]
}
finds_by_name() {
  local asking
  asking=$("$engine" ps --format '{{.Names}}' | grep '^asking-') || return 1
  [ "$(timeout 20 "$engine" exec "$asking" nc -w 5 "$1" 8080)" = answers ]
}
moment() { systemctl show --value --property "$2" "$1"; }

names() {
  local name
  for name in "$@"; do
    verdict N1 "a container asks $name by its name" "it answers" "it does not" \
      eventually 60 finds_by_name "$name"
  done
  if [ "$engine" != podman ]; then
    return
  fi
  verdict N1 "the name server of Podman" "it listens on 1003" "it does not listen on 1003" \
    listens aardvark-dns 1003
  if [ "$variant" = podman-bind ]; then
    local gateway
    gateway=$(podman network inspect stand --format '{{(index .Subnets 0).Gateway}}')
    verdict N1 "BIND beside Podman" "it has taken $gateway:53" "it does not listen on $gateway:53" \
      eventually 30 listens named 53 "$gateway"
  fi
}

addresses() {
  local panel=$1 earlier again
  earlier=$(moment keel-containers.service MainPID)
  run_fact "$KEEL" containers address --site "$SITE" --panel "$panel"
  verdict S1 "the service after the address $panel of the panel" "it is restarted" \
    "it is not restarted" service_is_new "$earlier"
  again=$("$KEEL" containers address --site "$SITE" --panel "$panel" 2>>"$STAND_LOG")
  verdict S1 "the same addresses once more" "nothing to change" "it said: ${again//$'\n'/; }" \
    test "$again" = "nothing to change"
}

names_move() {
  if [ "$engine" != podman ]; then
    return
  fi
  local policy=$1 other=${NAMES%/*}/99-stand.conf said earlier
  printf '[network]\ndns_bind_port = 5300\n' >"$other"
  run_fact podman network create names
  run_fact podman run --detach --name names --network names "$IMG_ALPINE" sleep 9000
  verdict N2 "a name server of Podman on another port" "it listens on 5300" \
    "it does not listen on 5300" eventually 30 listens aardvark-dns 5300
  rm "$other" "$NAMES"
  said=$("$KEEL" containers setup 2>>"$STAND_LOG")
  verdict N2 "setup beside it" "it says that the port changes later" \
    "it said: ${said//$'\n'/; }" said_later "$said"
  verdict N2 "setup beside it" "the port is not written" "the port is written" has_no_names
  run_fact systemctl restart keel-containers.service
  verdict N2 "the service beside it" "it says that the port changes later" "it does not say so" \
    eventually 10 service_said_later
  verdict N2 "the service beside it" "the port is not written" "the port is written" has_no_names

  run_fact podman rm --force --time 0 names
  run_fact podman network rm names
  verdict N2 "the name server without containers" "it is gone" "it still listens" \
    eventually 30 no_name_server 5300
  if [ "$variant" = podman-bind ]; then
    run_fact systemctl restart keel-podman.service
    verdict N3 "a container beside BIND without the port" "the refusal names the taken address" \
      "the refusal does not name it, or there is none" \
      env KEEL_TEST_ENGINE=podman "KEEL_TEST_POLICY=$policy" bin/reboot --ignored --nocapture \
      --exact a_name_server_without_a_port_of_its_own_is_told_with_its_address
  fi
  earlier=$(moment keel-podman.service MainPID)
  run_fact systemctl restart keel-containers.service
  verdict N2 "the service after an update" "the port is written" "the port is not written" \
    test -f "$NAMES"
  verdict N2 "Podman after an update" "it is restarted" "it is not restarted" \
    eventually 30 podman_is_new "$earlier"
}

comes_past_keel() {
  run_fact "$engine" run --detach --name "$1" --restart always --stop-timeout 1 \
    --volume "$1:/data" "$IMG_ALPINE" sh -c "$WRITER"
}
is_taken_over() {
  run_fact env "KEEL_TEST_ENGINE=$engine" "KEEL_TEST_POLICY=$1" "KEEL_TEST_NAME=$2" \
    "KEEL_TEST_OPERATION=$3" "KEEL_TEST_WRITER=$WRITER" \
    bin/reboot --ignored --nocapture --exact a_foreign_container_is_being_taken_over
}
both_of() {
  local name=$1
  shift
  "$engine" ps "$@" --format '{{.Names}}' | grep -E "^$name(-|\$)"
}
one_is_left() {
  local name=$1 new=$1-$TAKEN$2 left
  "$engine" exec "$new" touch /data/ready || true
  left=$(both_of "$name" --all) || return 1
  [ "$(wc -l <<<"$left")" = 1 ] && [ "$(both_of "$name")" = "$left" ]
}
new_one_is_left() { [ "$(both_of "$1" --all)" = "$1-$TAKEN$2" ]; }
never_met() {
  run_fact "$engine" run --rm --volume "$1:/data" "$IMG_ALPINE" \
    sh -c '[ -e /data/lock ] && [ ! -e /data/met ]'
}
is_as_before() {
  [ "$(both_of "$1" --all)" = "$1" ] \
    && [ "$("$engine" inspect --format '{{.HostConfig.RestartPolicy.Name}}' "$1")" = always ]
}

policy_of() {
  local shared=refuse
  if [ "$engine" = docker ]; then
    shared=accept
  fi
  jq -nc --arg engine "$engine" --arg shared "$shared" --arg site "$SITE" --arg panel "$PANEL" \
    '{engine: $engine, shared_ids: $shared, site_address: $site, panel_addresses: [$panel],
      site_users: {from: 100000, to: 165535}}'
}

taken_over_during_the_reboot() {
  if [ "$engine" = podman ]; then
    run_fact journalctl --no-pager -b -o short-precise -u podman-restart.service
    verdict C15 "podman-restart.service after the reboot" "it has run" "it has not" \
      systemctl is-active podman-restart.service
  fi
  verdict C15 "a container taken under management during the reboot" \
    "one of the two is left and runs" "both are there, or none runs" \
    eventually 240 one_is_left heirloom 041
  verdict C15 "the same container" "the new one stays" "the previous one is back" \
    new_one_is_left heirloom 041
  verdict C15 "its volume" "one container wrote there at a time" "two did" never_met heirloom
}

taken_over_during_a_restart_of_the_engine() {
  comes_past_keel legacy
  is_taken_over "$(policy_of)" legacy 040
  run_fact systemctl restart "$unit"
  verdict C15 "a container taken under management during a restart of $unit" \
    "one of the two is left and runs" "both are there, or none runs" \
    eventually 240 one_is_left legacy 040
  verdict C15 "its volume" "one container wrote there at a time" "two did" never_met legacy
  if [ "$engine" = docker ]; then
    verdict C15 "the previous container Docker started" \
      "it has its place and its restart policy back" "it has not" \
      eventually 30 is_as_before legacy
  else
    verdict C15 "the new container Podman left running" "it stays" "the previous one is back" \
      new_one_is_left legacy 040
  fi
  verdict C15 "the wanted container after that" "it runs" "it does not run" \
    eventually 120 runs wanted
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
  run_fact apt-get install -y -q --no-install-recommends jq iproute2 socat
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
  again=$("$KEEL" containers setup 2>>"$STAND_LOG")
  verdict S1 "setup once more" "nothing to change" "it said: ${again//$'\n'/; }" \
    test "$again" = "nothing to change"

  addresses "$PANEL"
  local policy
  policy=$(policy_of)
  pull "$IMG_ALPINE" "$engine"
  bash checks/90-node-hold.sh "$variant" empty
  names_move "$policy"
  run_fact env "KEEL_TEST_ENGINE=$engine" "KEEL_TEST_POLICY=$policy" \
    bin/reboot --ignored --nocapture --exact the_containers_the_reboot_finds
  bash checks/90-node-hold.sh "$variant" held
  verdict S1 "the storage of the engine with containers" "closed" "open" storage_is_closed
  verdict C5 "before the reboot" "the wanted container runs" "it does not run" \
    eventually 30 runs wanted
  names wanted
  run_fact env "KEEL_TEST_ENGINE=$engine" "KEEL_TEST_POLICY=$policy" \
    bin/reboot --ignored --nocapture --exact the_neighbours_are_updated
  names wanted older
  started_at >out/once
  env "KEEL_TEST_POLICY=$policy" bash checks/85-signals.sh "$variant" before
  if [ "$engine" = podman ]; then
    run_fact systemctl enable podman-restart.service
  fi
  comes_past_keel heirloom
  is_taken_over "$policy" heirloom 041
}

after() {
  verdict C5 "the wanted container after the reboot" "it runs" "it does not run" \
    eventually 120 runs wanted
  names wanted older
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
  verdict C6 "the port of a running container on 127.0.0.1" "the container answers" \
    "it does not answer" said_at 127.0.0.1 18081
  local port
  for port in "${!SQUATTED[@]}"; do
    verdict C6 "a process of another user" "it takes the port of the container that ${SQUATTED[$port]}" \
      "it does not listen" squatter_comes "$port"
  done
  squatters_are_refused "with another process on it"
  verdict C6 "the process on the port of a container" "it is a problem" "there is no problem" \
    eventually 40 is_told containers.failed.port_held
  nft delete table inet keel_containers
  for port in "${!SQUATTED[@]}"; do
    verdict C6 "the port of the container that ${SQUATTED[$port]}, without the rules" \
      "the other process answers, so the rules refuse it" "it does not answer" \
      squatter_is_heard "$port"
  done
  verdict C6 "the same port without the rules" "open, so the rules close it" \
    "closed by something else" answers
  verdict C6 "the rules after they are deleted" "back within 35 seconds" "not back" \
    eventually 35 has_table
  verdict C6 "the port after that" "closed" "open" is_closed
  squatters_are_refused "after that"
  run_fact kill "${squatters[@]}"
  neighbour
  bash checks/85-signals.sh "$variant" after
  taken_over_during_the_reboot
  taken_over_during_a_restart_of_the_engine
}

stranger() {
  addresses "$OTHER_PANEL"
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
