#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh
# shellcheck source=hack/containers-stand/two.sh
. ../containers-stand/two.sh

SERVER=$PANEL_ADDRESS
SERVER6=fd77::1
NEAR=$NODE_ADDRESS
NEAR6=fd77::2
FAR=10.77.0.3
FAR6=fd77::3
INSIDE6=fd77::5:7
NET6=fd77::5:0/112
ROUTED=fd79::
BEYOND=fd7a::2
LEASER=10.78.0.1
NODES_PORT=1501
HARNESS=10.0.2.0/24
SERVER_MEM=${STAND_SERVER_MEM:-6144}
OUTSIDE_MEM=${STAND_OUTSIDE_MEM:-1536}
TRIAL=120
PROXY_PORT=8443

usage() {
  cat <<EOF
usage: hack/guard-stand/run.sh [--fetch]

Proves KeelGuard on a real kernel with real connections. It boots two Debian 13 machines in
QEMU with KVM: server, which carries keel built with demo, cluster, containers and guard,
and outside, which looks at it over a second card joined by a QEMU socket, over IPv4 and IPv6.
The harness itself reaches both by SSH over the first card.

The checks carry the numbers G1 to G12: nothing changes at installation, a closed port is
silent, an unconfirmed change goes back by itself, only a new connection confirms, in the
panel, through a proxy, over SSH and on the console, reboots, containers, name, mail and file
servers, other firewalls, a flushed rule set, open SSH sessions, turning off without the panel
and removal.

It needs \$STAND_KEEL, a directory with the binary keel and the directory deploy. Output goes
to \$STAND_OUT: results.md and logs/. --fetch only downloads and verifies the image.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
  '') ;;
  *) usage >&2; exit 2 ;;
esac
for file in keel deploy/install.sh deploy/uninstall.sh deploy/systemd/keel.service; do
  [ -f "${STAND_KEEL:-}/$file" ] || die "\$STAND_KEEL has no $file"
done

require_virtualisation
fetch_image

OUT=${STAND_OUT:-$(mktemp -d)}
WORK=$(mktemp -d)
KEY=$WORK/id_ed25519
STAND_LOG=$OUT/logs/stand.log
STAND_SEEN=$WORK/seen
STAND_FAILS=0
STAGE=start
mkdir -p "$OUT/logs"
: >"$OUT/results.txt"
: >"$STAND_SEEN"

ssh_to() {
  local port=$1
  shift
  ssh -i "$KEY" -p "$port" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR -o ConnectTimeout=10 "$@"
}
server() { ssh_to "$PANEL_PORT" -o ControlPath="$WORK/mux-server" root@127.0.0.1 "$@"; }
outside() { ssh_to "$NODE_PORT" -o ControlPath="$WORK/mux-outside" root@127.0.0.1 "$@"; }
open_master() {
  ssh_to "$2" -o ControlPath="$WORK/mux-$1" -o ServerAliveInterval=15 -M -N -f root@127.0.0.1 \
    </dev/null >/dev/null 2>&1
}
close_master() {
  ssh_to "$2" -o ControlPath="$WORK/mux-$1" -O exit root@127.0.0.1 >/dev/null 2>&1 || true
  rm -f "$WORK/mux-$1"
}
on_server() { server "$(printf '%q ' bash /root/stand/server.sh "$@")" </dev/null; }

check() { verdict "$@" | tee -a "$OUT/results.txt"; }
stage() {
  STAGE=$1
  say "=== $1"
  log "=== $1"
}
step() {
  stage "server: $1"
  if ! on_server "$@" >>"$OUT/logs/server-steps.log" 2>&1; then
    tail -n 60 "$OUT/logs/server-steps.log"
    return 1
  fi
}

network_config() {
  local outer=$1 wire=$2
  shift 2
  cat <<EOF
version: 2
ethernets:
  outer:
    match:
      macaddress: "$outer"
    dhcp4: true
  wire:
    match:
      macaddress: "$wire"
    addresses:
EOF
  printf '      - "%s"\n' "$@"
}

start_machine() {
  local name=$1 port=$2 mem=$3 wire=$4 outer_mac=$5 wire_mac=$6 console=$7
  shift 7
  local -a extra=()
  [ -z "$console" ] || extra=(-serial "unix:$console,server=on,wait=off")
  network_config "$outer_mac" "$wire_mac" "$@" >"$WORK/network-$name"
  make_seed "$name" "$WORK/seed-$name.img" "$WORK/network-$name"
  STARTED[$name]=$(now_ms)
  boot_machine "$WORK/disk-$name.qcow2" "$WORK/seed-$name.img" \
    "$WORK/serial-$name.log" "$WORK/$name.pid" "$mem" \
    "${extra[@]}" \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$port-:22" \
    -device "virtio-net-pci,netdev=n0,mac=$outer_mac" \
    -netdev "socket,id=n1,$wire" \
    -device "virtio-net-pci,netdev=n1,mac=$wire_mac"
  QEMU[$name]=$!
}

boot() {
  local waiter_server waiter_outside
  stage "boot"
  make_key
  start_machine server "$PANEL_PORT" "$SERVER_MEM" "listen=127.0.0.1:$WIRE_PORT" \
    "$PANEL_OUTER_MAC" "$PANEL_WIRE_MAC" "$WORK/console.sock" "$SERVER/24" "$SERVER6/64"
  eventually 30 wire_listens
  start_machine outside "$NODE_PORT" "$OUTSIDE_MEM" "connect=127.0.0.1:$WIRE_PORT" \
    "$NODE_OUTER_MAC" "$NODE_WIRE_MAC" "" "$NEAR/24" "$FAR/24" "$NEAR6/64" "$FAR6/64" "$INSIDE6/64"
  await_machine server "$PANEL_PORT" &
  waiter_server=$!
  await_machine outside "$NODE_PORT" &
  waiter_outside=$!
  wait "$waiter_server" "$waiter_outside"
  [ -f "$WORK/ready-server" ] || return 1
  [ -f "$WORK/ready-outside" ] || return 1
  open_master server "$PANEL_PORT"
  open_master outside "$NODE_PORT"
  server 'cloud-init status --wait >/dev/null || true' </dev/null
  outside 'cloud-init status --wait >/dev/null || true' </dev/null
}

prepare() {
  stage "copy and packages"
  tar -cf - server.sh net.py -C ../containers-stand lib.sh \
    | server 'mkdir -p /root/stand/bin && tar -C /root/stand -xf -'
  tar -C "$STAND_KEEL" -cf - keel deploy | server 'tar -C /root/stand/bin -xf -'
  tar -cf - net.py panel.py | outside 'mkdir -p /root/stand && tar -C /root/stand -xf -'
  outside 'export DEBIAN_FRONTEND=noninteractive; apt-get update -q && apt-get install -y -q --no-install-recommends python3 python3-h2 bind9-dnsutils iputils-ping radvd dnsmasq-base nftables' \
    </dev/null >"$OUT/logs/outside-packages.log" 2>&1
  outside 'ssh-keygen -q -t ed25519 -N "" -f /root/.ssh/id_ed25519 && cat /root/.ssh/id_ed25519.pub' </dev/null \
    | server 'cat >>/root/.ssh/authorized_keys'
  outside 'cat >/root/.ssh/config' <<EOF
Host server
  HostName $SERVER
  User root
  StrictHostKeyChecking no
  UserKnownHostsFile /dev/null
  ConnectTimeout 5
  LogLevel ERROR
Host server6
  HostName $SERVER6
  BindAddress $NEAR6
  User root
  StrictHostKeyChecking no
  UserKnownHostsFile /dev/null
  ConnectTimeout 5
  LogLevel ERROR
EOF
  step prepare
}

install_server() {
  step install_keel
  stage "an administrator for the outside"
  on_server account | outside 'umask 077 && cat >/root/stand/token'
}

api() {
  outside "$(printf '%q ' env "STAND_FROM=${VIA_FROM:-}" python3 /root/stand/panel.py \
    "${VIA_HOST:-$SERVER}" "${VIA_PORT:-1500}" "$@")" </dev/null
}
ask() {
  : >"$WORK/reply"
  api "$@" >"$WORK/reply" 2>>"$STAND_LOG" || true
  log "panel ${VIA_HOST:-$SERVER} ${VIA_PORT:-1500} $* -> $(cat "$WORK/reply")"
}
replied() { [ -s "$WORK/reply" ] && jq -e "$@" "$WORK/reply"; }
got() { jq -r "$1" "$WORK/reply"; }
trial_begins() { ask "$@" && replied '.ok and .data.state == "trial"'; }
applies() { ask "$@" && replied '.ok and .data.state == "applied"'; }
accepted() { ask "$@" && replied '.ok'; }
keeps() { accepted call guard.firewall.keep "{\"id\":\"$1\"}"; }
firewall_is() { ask call guard.firewall.get '{}' && replied --arg state "$1" '.data.state == $state'; }
went_back() { ask call guard.firewall.get '{}' && replied --arg why "$1" '.data.rolledBack.why == $why'; }

knock() { outside "$(printf '%q ' python3 /root/stand/net.py "$@")" </dev/null; }
says() {
  local wanted=$1 said
  shift
  said=$(knock "$@") || return 1
  echo "$* -> $said"
  [ "$said" = "$wanted" ]
}
opens() { says open tcp "$@"; }
shut() { says timeout tcp "$@"; }
opens_both() { opens "$NEAR" "$SERVER" "$1" && opens "$NEAR6" "$SERVER6" "$1"; }
shut_both() { shut "$NEAR" "$SERVER" "$1" && shut "$NEAR6" "$SERVER6" "$1"; }
datagrams() { says "$1" udp "$NEAR" "$SERVER" "$2" && says "$1" udp "$NEAR6" "$SERVER6" "$2"; }
greets() {
  local said
  said=$(knock banner "$1" "$2" "$3") || return 1
  echo "$2 $3 -> $said"
  [[ $said == "open $4"* ]]
}

open_session() {
  outside "ssh -M -N -f -S /root/$1.sock ${2:-server} </dev/null >/dev/null 2>&1" </dev/null
}
through() {
  local name=$1
  shift
  outside "$(printf '%q ' ssh -S "/root/$name.sock" server "$@")" </dev/null
}
fresh_ssh() { outside "$(printf '%q ' ssh -o ControlPath=none server "$@")" </dev/null; }
fresh_ssh6() { outside "$(printf '%q ' ssh -o ControlPath=none server6 "$@")" </dev/null; }
tuple_of() { through "$1" 'echo $SSH_CONNECTION'; }
session_lives() {
  local now
  outside "ssh -S /root/$1.sock -O check server" </dev/null || return 1
  now=$(tuple_of "$1") || return 1
  echo "the session was $2 and is $now"
  [ -n "$2" ] && [ "$now" = "$2" ]
}

sleep_until() {
  local left=$(($1 - SECONDS))
  [ "$left" -le 0 ] || sleep "$left"
}

nothing_changes() {
  stage "installing the product changes nothing"
  step enable_guard
  check G1 "the table right after the product is installed" "there is none" "there is one" \
    on_server has_no_table
  check G1 "the firewall right after the product is installed" "off" "not off" eventually 60 firewall_is off
  check G1 "a port over IPv4 and IPv6" "open" "not open" eventually 30 opens_both 8101
  check G1 "another port over IPv4 and IPv6" "open" "not open" opens_both 8103
  check G1 "a UDP port over IPv4 and IPv6" "answers" "silent" datagrams open 8105
}

beside_another() {
  stage "other firewalls"
  step ufw_on
  check G9 "turning on beside ufw" "refused by its name" "taken, or without the name" \
    on_server refused_beside ufw
  step ufw_off
  step firewalld_on
  check G9 "turning on beside firewalld" "refused by its name" "taken, or without the name" \
    on_server refused_beside firewalld
  step firewalld_off
  step chain_on
  check G9 "turning on beside a chain that drops" "refused, the chain named" \
    "taken, or without the name" on_server refused_beside "inet stand_other input"
  step chain_off
}

turn_on() {
  stage "turning on, confirmed over a new connection"
  ANSWERS=$(jq -nc --arg near "$NEAR" --arg near6 "$NEAR6" \
    '{"tcp-8102": [$near, $near6], "tcp-8103": "server", "udp-8105": "server"}')
  open_session long
  LONG=$(tuple_of long)
  ask held-on "$ANSWERS" '[]'
  check G4 "a held HTTP/2 connection with no change" "serves a request after 6 s" "it does not" \
    replied '.idle.ok'
  check G4 "turning on over that connection" "a trial" "no trial" \
    replied '.change.ok and .change.data.state == "trial"'
  check G4 "keep over the connection held since before the change" "the connection is reset" \
    "it got through, or ended another way" replied '.held == "reset"'
  check G4 "keep over a new connection" "kept" "refused" replied '.fresh.ok'
  check G2 "the firewall after the confirmation" "on" "not on" firewall_is on
  check G2 "an open port over IPv4 and IPv6" "open" "not open" opens_both 8101
  check G2 "a port open to the neighbour alone, from the neighbour" "open" "not open" opens_both 8102
  check G2 "the open port from the other address of the neighbour" "open" "not open" \
    opens "$FAR" "$SERVER" 8101
  check G2 "the port of the neighbour from another IPv4 address" "silent" "it answers" \
    shut "$FAR" "$SERVER" 8102
  check G2 "the open port from the other IPv6 address of the neighbour" "open" "not open" \
    opens "$FAR6" "$SERVER6" 8101
  check G2 "the port of the neighbour from another IPv6 address" "silent" "it answers" \
    shut "$FAR6" "$SERVER6" 8102
  check G2 "a closed port over IPv4 and IPv6" "silent" "it answers" shut_both 8103
  check G2 "an open UDP port over IPv4 and IPv6" "answers" "silent" datagrams open 8104
  check G2 "a closed UDP port over IPv4 and IPv6" "silent" "it answers" datagrams timeout 8105
}

revert_and_off() {
  local id
  stage "going back on request and turning off"
  check G3 "closing a port" "a trial" "no trial" trial_begins edit tcp-8101 server
  id=$(got .data.id)
  check G3 "the port in the trial" "silent" "it answers" shut_both 8101
  check G3 "going back on request" "accepted" "refused" accepted call guard.firewall.revert "{\"id\":\"$id\"}"
  check G3 "the port after going back" "open" "not open" opens_both 8101
  check G11 "the SSH session after turning on, a trial and going back" "the same connection" \
    "lost" session_lives long "$LONG"
  check G11 "turning off" "accepted" "refused" accepted call guard.firewall.off '{}'
  check G11 "the closed port after turning off" "open" "not open" opens_both 8103
  check G11 "the table after turning off" "gone" "still there" on_server has_no_table
  check G11 "the SSH session after turning off" "the same connection" "lost" \
    session_lives long "$LONG"
  check G2 "turning on again" "a trial" "no trial" trial_begins on "$ANSWERS" '[]'
  check G2 "keep over a new connection" "kept" "refused" keeps "$(got .data.id)"
  check G2 "the closed port again" "silent" "it answers" shut_both 8103
  check G11 "the SSH session after turning on again" "the same connection" "lost" \
    session_lives long "$LONG"
}

same_table() {
  diff "$WORK/engine-before" "$WORK/engine-after" && ! grep -qx absent "$WORK/engine-before"
}

containers() {
  stage "containers"
  check G7 "the port a container published before turning on" "open" "not open" \
    opens "$NEAR" "$SERVER" 8201
  check G7 "new containers and a new network with the firewall on" "they start" "they do not" \
    on_server container_network
  check G7 "a closed port after they start" "silent" "it answers" shut_both 8103
  check G7 "a name of the new network from inside it" "resolved and answered at once" \
    "not answered" eventually 5 on_server resolves
  check G7 "the port a container published after turning on" "open" "not open" \
    eventually 20 opens "$NEAR" "$SERVER" 8202
  check G7 "a closed port beside that one" "silent" "it answers" shut_both 8103
  check G7 "a container asks a port of the server that is closed outside" "answered" "not answered" \
    on_server reaches_server
  ask row container-tcp-8202
  check G7 "the published port in the list of the panel" "opened by a container" "told otherwise" \
    replied '.openTo == "container"'
  on_server engine_table >"$WORK/engine-after"
  check G7 "the table of the containers" "there, and as before the firewall" "absent or changed" \
    same_table
}

name_query() { outside "dig +time=3 +tries=1 $* version.bind CH TXT" </dev/null; }
names_answer() {
  local address said
  for address in "$SERVER" "$SERVER6"; do
    said=$(name_query "$1" "@$address") || return 1
    echo "$said"
    grep -q 'status: NOERROR' <<<"$said" || return 1
  done
}
transfers() {
  local said
  said=$(knock ftp "$1" ftpstand "$FTP_PASSWORD") || return 1
  [ "$said" = same ]
}
goes_out() {
  server 'getent hosts deb.debian.org && curl -sS -o /dev/null --max-time 20 http://deb.debian.org/debian/' </dev/null
}

services() {
  stage "name, mail and file servers, and the way out"
  check G8 "BIND over UDP, IPv4 and IPv6" "answers" "silent" names_answer +notcp
  check G8 "BIND over TCP, IPv4 and IPv6" "answers" "silent" names_answer +tcp
  check G8 "SMTP over IPv4" "greets" "it does not" greets "$NEAR" "$SERVER" 25 220
  check G8 "SMTP over IPv6" "greets" "it does not" greets "$NEAR6" "$SERVER6" 25 220
  check G8 "a file over passive FTP, IPv4" "sent and fetched" "it does not arrive" transfers "$SERVER"
  check G8 "a file over passive FTP, IPv6" "sent and fetched" "it does not arrive" transfers "$SERVER6"
  check G8 "a connection of the server to the outside world" "answered" "not answered" goes_out
}

flush_and_ports() {
  stage "a flushed rule set and a new port of sshd"
  check G10 "a port nothing listens on" "silent" "it answers" shut "$NEAR" "$SERVER" 2200
  server 'nft flush ruleset' </dev/null
  check G10 "the rules after nft flush ruleset" "back within 20 s" "not back" \
    eventually 20 shut_both 8103
  check G10 "an open port after that" "open" "not open" opens_both 8101
  server 'podman network reload --all' </dev/null >>"$STAND_LOG" 2>&1 || log "podman did not reload its networks"
  step other_port
  check G10 "a new port of sshd" "open by itself" "not opened" \
    eventually 45 greets "$NEAR" "$SERVER" 2200 SSH-2.0
  check G10 "a closed port beside the new one" "silent" "it answers" shut_both 8103
  step own_port
}

expiry() {
  local started
  stage "an unconfirmed change goes back"
  check G3 "closing a port" "a trial" "no trial" trial_begins edit tcp-8101 server
  started=$SECONDS
  check G3 "the port in the trial" "silent" "it answers" shut_both 8101
  sleep_until $((started + TRIAL - 20))
  check G3 "the port 100 s into the trial" "still silent" "open already" shut "$NEAR" "$SERVER" 8101
  sleep_until $((started + TRIAL + 2))
  check G3 "the port after $TRIAL s without a confirmation" "open by itself" "still silent" \
    eventually 15 opens_both 8101
  check G3 "what the panel says" "the change expired" "something else" went_back expired

  stage "an unconfirmed change goes back with no agent, no panel and no disk"
  check G3 "closing a port again" "a trial" "no trial" trial_begins edit tcp-8101 server
  started=$SECONDS
  check G3 "the port in the trial" "silent" "it answers" shut_both 8101
  check G3 "the panel stopped and the agent killed" "neither runs" "one runs" on_server stop_keel
  check G3 "the disk filled" "takes no write" "still takes writes" on_server fill_disk
  sleep_until $((started + TRIAL - 20))
  check G3 "the port 100 s into the trial" "still silent" "open already" shut "$NEAR" "$SERVER" 8101
  sleep_until $((started + TRIAL + 2))
  check G3 "the port after $TRIAL s" "open by itself" "still silent" eventually 15 opens_both 8101
  check G3 "the confirmed rules meanwhile" "still hold" "gone" shut_both 8103
  step empty_disk
  step start_keel
}

reboot_server() {
  close_master server "$PANEL_PORT"
  reboot_machine "$PANEL_PORT" 2 || return 1
  open_master server "$PANEL_PORT"
}
wire_is_up() { greets "$NEAR" "$SERVER" 22 SSH-2.0 && greets "$NEAR6" "$SERVER6" 22 SSH-2.0; }
after_reboot() {
  stage "reboot"
  reboot_server
  eventually 90 wire_is_up
}

reboots() {
  local id
  after_reboot
  check G6 "a closed port as soon as the server is back" "silent" "it answers" shut_both 8103
  check G6 "an open port" "open" "not open" eventually 60 opens_both 8101
  check G6 "keel-guard.service against the network and the services" "before them" "after them" \
    on_server rules_came_first
  check G6 "the firewall after the reboot" "on" "not on" eventually 90 firewall_is on
  check G6 "the IPv6 address of the server after the reboot" "in force" "missing or not usable" \
    eventually 30 address_holds
  neighbours G6 "after the reboot"

  check G6 "closing a port before a reboot" "a trial" "no trial" trial_begins edit tcp-8101 server
  id=$(got .data.id)
  check G6 "the port in the trial" "silent" "it answers" shut "$NEAR" "$SERVER" 8101
  after_reboot
  check G6 "the port after a reboot in the trial" "open, the former rules" "still silent" \
    eventually 60 opens_both 8101
  check G6 "the confirmed rules after that reboot" "hold" "gone" shut_both 8103
  check G6 "what the panel says about $id" "the server was rebooted" "something else" \
    eventually 90 went_back rebooted

  stage "broken files of the rules"
  step break_rules
  after_reboot
  check G6 "the server with broken rules" "reachable, the port open" "not so" \
    eventually 60 opens_both 8103
  check G6 "keel-guard.service with broken rules" "failed" "did not fail" on_server unit_failed
  check G6 "the problems of the panel" "the firewall is named" "nothing is shown" \
    eventually 150 on_server problem_is_shown
  step mend_rules
  check G6 "rules.nft once rules.json can be read" "written again" "still broken" \
    eventually 45 on_server ready_is_whole
  check G6 "the closed port again" "silent" "it answers" eventually 30 shut_both 8103
}

forget_neighbours() {
  server 'ip -6 neigh flush all' </dev/null || return 1
  outside 'ip -6 neigh flush all' </dev/null
}
counted() { server "awk '\$1 == \"$1\" { print \$2 }' /proc/net/snmp6" </dev/null; }
server_finds_neighbour() {
  local before after
  forget_neighbours || return 1
  before=$(counted Icmp6InNeighborAdvertisements) || return 1
  server "ping -6 -c 2 -W 3 $NEAR6" </dev/null || return 1
  after=$(counted Icmp6InNeighborAdvertisements) || return 1
  echo "advertisements taken by the server: $before, then $after"
  [ "$after" -gt "$before" ] || return 1
  server "ip -6 neigh show $NEAR6" </dev/null | grep "lladdr $NODE_WIRE_MAC"
}
neighbour_finds_server() {
  local before after
  forget_neighbours || return 1
  before=$(counted Icmp6InNeighborSolicits) || return 1
  outside "ping -6 -c 2 -W 3 -I $NEAR6 $SERVER6" </dev/null || return 1
  after=$(counted Icmp6InNeighborSolicits) || return 1
  echo "solicitations taken by the server: $before, then $after"
  [ "$after" -gt "$before" ] || return 1
  outside "ip -6 neigh show $SERVER6" </dev/null | grep "lladdr $PANEL_WIRE_MAC"
}
address_holds() {
  local said
  said=$(server "ip -6 addr show to $SERVER6/128" </dev/null) || return 1
  echo "$said"
  grep -q 'scope global' <<<"$said" && ! grep -Eq 'tentative|dadfailed' <<<"$said"
}
neighbours() {
  check "$1" "the server finds its neighbour with an empty cache $2" "found by discovery" "not found" \
    server_finds_neighbour
  check "$1" "the neighbour finds the server with an empty cache $2" "found by discovery" "not found" \
    neighbour_finds_server
  check "$1" "a port over IPv6 after that $2" "open" "not open" opens "$NEAR6" "$SERVER6" 8101
}

confirmed_edit() { trial_begins edit "$@" && keeps "$(got .data.id)"; }
enters() {
  ask call guard.firewall.get '{}' && replied --arg way "$1" --arg address "$2" \
    '.data.entry.way == $way and .data.entry.address == $address'
}
loses_exactly() {
  replied --arg who "$1" --arg address "$2" \
    '.error.key == "guard.refused.locks_out" and .error.params.losses == [{who: $who, address: $address}]'
}
expired_back() {
  ask call guard.firewall.get '{}' && replied --arg id "$1" \
    '.data.state == "on" and .data.rolledBack.id == $id and .data.rolledBack.why == "expired"'
}
panel_is_silent() { ask call guard.firewall.get '{}' && replied '.error.key == "stand.timeout"'; }

stranded_keep() {
  local what="keep over the connection $1 held since before the change"
  if replied '.held == "timeout"' >>"$STAND_LOG" 2>&1 \
    && on_server stray_reset_counted >>"$STAND_LOG" 2>&1; then
    note G4 "$what" "no answer: the reset left by another card" | tee -a "$OUT/results.txt"
  else
    fail G4 "$what" "not a silence with the reset counted on the other card" | tee -a "$OUT/results.txt"
  fi
}

held_keep() {
  check G4 "a held HTTP/2 connection $1 with no change" "serves a request after 6 s" "it does not" \
    replied '.idle.ok'
  check G4 "closing a port over that connection $1" "a trial" "no trial" \
    replied '.change.ok and .change.data.state == "trial"'
  if [ "${2:-}" = astray ]; then
    stranded_keep "$1"
  else
    check G4 "keep over the connection $1 held since before the change" "the connection is reset" \
      "it got through, or ended another way" replied '.held == "reset"'
  fi
  check G4 "keep over a new connection $1" "kept" "refused" replied '.fresh.ok'
}

rules_by_ipv6() {
  stage "a port opened to an IPv6 address and to an IPv6 network"
  check G2 "one IPv6 address for a port" "a trial, kept" "not so" \
    confirmed_edit tcp-8102 addresses "[\"$FAR6\"]"
  check G2 "the port from that IPv6 address" "open" "not open" opens "$FAR6" "$SERVER6" 8102
  check G2 "the port from another IPv6 address" "silent" "it answers" shut "$NEAR6" "$SERVER6" 8102
  check G2 "the port over IPv4 with an IPv6 address alone" "silent" "it answers" \
    shut "$NEAR" "$SERVER" 8102
  check G2 "an IPv6 network for a port" "a trial, kept" "not so" \
    confirmed_edit tcp-8102 addresses "[\"$NET6\"]"
  check G2 "the port from an address inside the network" "open" "not open" \
    opens "$INSIDE6" "$SERVER6" 8102
  check G2 "the port from the neighbour outside the network" "silent" "it answers" \
    shut "$NEAR6" "$SERVER6" 8102
  check G2 "the port from another address outside the network" "silent" "it answers" \
    shut "$FAR6" "$SERVER6" 8102
  check G2 "one IPv6 address for a UDP port" "a trial, kept" "not so" \
    confirmed_edit udp-8104 addresses "[\"$FAR6\"]"
  check G2 "the UDP port from that IPv6 address" "answers" "silent" \
    says open udp "$FAR6" "$SERVER6" 8104
  check G2 "the UDP port from another IPv6 address" "silent" "it answers" \
    says timeout udp "$NEAR6" "$SERVER6" 8104
  check G2 "the UDP port over IPv4 with an IPv6 address alone" "silent" "it answers" \
    says timeout udp "$NEAR" "$SERVER" 8104
}

panel_on_ipv6() {
  local VIA_HOST=$SERVER6 VIA_FROM=$NEAR6
  stage "confirmed in the panel over IPv6"
  check G4 "the way in over IPv6" "direct, from the IPv6 address" "told otherwise" \
    enters direct "$NEAR6"
  ask held-edit tcp-8101 server
  held_keep "over IPv6"
  check G4 "the port confirmed over IPv6" "silent" "it answers" shut_both 8101
  check G4 "opening it again over IPv6" "applied without a trial" "not applied" \
    applies edit tcp-8101 everyone
}

panel_to_ipv4_alone() {
  local VIA_HOST=$SERVER6 VIA_FROM=$NEAR6 only="[\"$NEAR\"]" started id
  stage "the panel opened to IPv4 alone while the administrator is on IPv6"
  ask edit panel addresses "$only"
  check G5 "the panel to IPv4 alone from IPv6 without accept" "refused, the IPv6 address named" \
    "taken, or refused for something else" loses_exactly panel "$NEAR6"
  check G5 "the firewall after that refusal" "on, no trial" "not so" firewall_is on
  started=$SECONDS
  ask held-edit panel addresses "$only" '["panel"]'
  id=$(got .change.data.id)
  check G5 "the same with accept" "a trial" "no trial" \
    replied '.change.ok and .change.data.state == "trial"'
  check G5 "keep on the IPv6 connection held since before the change" "the connection is reset" \
    "it got through, or ended another way" replied '.held == "reset"'
  check G5 "keep on a new IPv6 connection to the closed panel" "not answered" "answered" \
    replied '.fresh.error.key == "stand.timeout"'
  check G5 "the panel over IPv6 during the trial" "not answered" "answered" panel_is_silent
  sleep_until $((started + TRIAL + 5))
  check G5 "the panel over IPv6 once nothing confirmed" "answers, the former rules are back" \
    "still shut, or something else" eventually 30 expired_back "$id"
}

ssh_on_ipv6() {
  local only="[\"$NEAR\",\"$HARNESS\"]" started id
  stage "confirmed over SSH on IPv6"
  open_session old6 server6
  check G5 "the SSH session of the administrator" "over IPv6" "not so" came_from old6 "$NEAR6"
  check G5 "closing a port from the panel" "a trial" "no trial" trial_begins edit tcp-8101 server
  check G5 "keel guard keep in the IPv6 session from before the change" "refused" "taken" \
    refused_keep through old6
  check G5 "keel guard keep over a new SSH connection on IPv6" "kept" "refused" \
    kept_over_ssh fresh_ssh6
  check G5 "the port confirmed over SSH on IPv6" "silent" "it answers" shut_both 8101
  check G5 "opening it again" "applied without a trial" "not applied" applies edit tcp-8101 everyone

  stage "SSH opened to IPv4 alone while the administrator is on IPv6"
  ask edit ssh addresses "$only"
  check G5 "SSH to IPv4 alone with a session on IPv6, without accept" \
    "refused, the IPv6 address named" "taken, or refused for something else" \
    loses_exactly ssh "$NEAR6"
  started=$SECONDS
  check G5 "the same with accept" "a trial" "no trial" \
    trial_begins edit ssh addresses "$only" '["ssh"]'
  id=$(got .data.id)
  check G5 "a new SSH connection on IPv6 during the trial" "not answered" "answered" \
    shut "$NEAR6" "$SERVER6" 22
  check G5 "keel guard keep in the IPv6 session, the only one there is" "refused" "taken" \
    refused_keep through old6
  sleep_until $((started + TRIAL + 5))
  check G5 "SSH on IPv6 once nothing confirmed" "open again" "still shut" \
    eventually 30 greets "$NEAR6" "$SERVER6" 22 SSH-2.0
  check G5 "what the panel says about that change" "it expired, the firewall on" "something else" \
    expired_back "$id"
}
came_from() {
  local said
  said=$(tuple_of "$1") || return 1
  echo "$said"
  [[ $said == "$2 "* ]]
}

over_ipv6() {
  rules_by_ipv6
  panel_on_ipv6
  panel_to_ipv4_alone
  ssh_on_ipv6
  stage "neighbour discovery with the firewall on"
  neighbours G2 "with the firewall on"
  by_link_local
  from_a_router
}

wire_of() { "$1" "ip -o link | awk -F': ' '/$2/ { print \$2; exit }'" </dev/null; }
link_local_of() {
  "$1" "ip -6 -o addr show dev $2 scope link" </dev/null | awk '{ split($4, found, "/"); print found[1]; exit }'
}
ssh_by_link_local() {
  outside "$(printf '%q ' ssh -o ControlPath=none -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null -o ConnectTimeout=5 -o LogLevel=ERROR \
    "root@$LINKED" "$@")" </dev/null
}

by_link_local() {
  local server_wire server_outer outside_wire server_ll outside_ll
  server_wire=$(wire_of server "$PANEL_WIRE_MAC")
  server_outer=$(wire_of server "$PANEL_OUTER_MAC")
  outside_wire=$(wire_of outside "$NODE_WIRE_MAC")
  server_ll=$(link_local_of server "$server_wire")
  outside_ll=$(link_local_of outside "$outside_wire")
  LINKED=$server_ll%$outside_wire
  stage "a neighbour coming in from a link-local address"
  check G2 "an open port from a link-local address" "open" "not open" opens - "$LINKED" 8101
  check G2 "a closed port from a link-local address" "silent" "it answers" shut - "$LINKED" 8103
  check G2 "a port for the link-local network" "a trial, kept" "not so" \
    confirmed_edit tcp-8102 addresses '["fe80::/10"]'
  check G2 "that port from a link-local address" "open" "not open" opens - "$LINKED" 8102
  check G2 "that port from a routed IPv6 address" "silent" "it answers" shut "$NEAR6" "$SERVER6" 8102
  check G5 "closing a port from the panel" "a trial" "no trial" trial_begins edit tcp-8101 server
  check G5 "keel guard keep over a new SSH connection from a link-local address" "kept" "refused" \
    kept_over_ssh ssh_by_link_local
  check G5 "opening it again" "applied without a trial" "not applied" applies edit tcp-8101 everyone
  step card_first "$server_wire" "$outside_ll"
  panel_by_link_local "$outside_ll" "its card first" reset
  step card_no_longer_first "$server_wire"
  step card_first "$server_outer" "$outside_ll"
  step count_stray_resets "$server_outer" "$outside_ll"
  panel_by_link_local "$outside_ll" "another card first" astray
  step stop_counting_resets
  step card_no_longer_first "$server_outer"
}
panel_by_link_local() {
  local VIA_HOST=$LINKED
  check G4 "the way in from a link-local address, $2" "direct, from that address" "told otherwise" \
    enters direct "$1"
  ask held-edit tcp-8101 server
  held_keep "over link-local, $2" "$3"
  check G4 "the port confirmed over link-local, $2" "silent" "it answers" shut - "$LINKED" 8101
  check G4 "opening it again over link-local, $2" "applied without a trial" "not applied" \
    applies edit tcp-8101 everyone
}

router_on() {
  local wire
  wire=$(wire_of outside "$NODE_WIRE_MAC") || return 1
  outside 'cat >/root/stand/radvd.conf' <<EOF || return 1
interface $wire {
  AdvSendAdvert on;
  AdvManagedFlag on;
  MinRtrAdvInterval 3;
  MaxRtrAdvInterval 5;
  AdvDefaultLifetime 30;
  prefix $ROUTED/64 {
    AdvOnLink on;
    AdvAutonomous on;
    AdvValidLifetime 60;
    AdvPreferredLifetime 30;
  };
};
EOF
  outside 'cat >/root/stand/dnsmasq.conf' <<EOF || return 1
port=0
interface=$wire
bind-interfaces
log-dhcp
dhcp-authoritative
dhcp-range=${ROUTED}1000,${ROUTED}1fff,64,2m
dhcp-range=${LEASER%.1}.100,${LEASER%.1}.120,255.255.255.0,2m
dhcp-option=3
EOF
  outside "ip addr add $LEASER/24 dev $wire \
    && ip -6 addr add ${ROUTED}1/64 dev $wire nodad && ip -6 addr add $BEYOND/128 dev lo \
    && sysctl -qw net.ipv6.conf.all.forwarding=1 \
    && systemd-run --quiet --unit=stand-router radvd -n -m stderr -C /root/stand/radvd.conf -p /run/stand-radvd.pid \
    && systemd-run --quiet --unit=stand-dhcp dnsmasq -k --conf-file=/root/stand/dnsmasq.conf" </dev/null
}
router_off() {
  outside 'journalctl --no-pager -u stand-router -u stand-dhcp; systemctl stop stand-router stand-dhcp' </dev/null
}

routed_addresses() {
  server "ip -6 -o addr show dev $SERVER_WIRE scope global" </dev/null | grep -F " $ROUTED"
}
advertised_line() { routed_addresses | grep '/64 ' | head -n 1; }
leased_line() { routed_addresses | grep '/128 ' | head -n 1; }
address_in() { awk '{ split($4, found, "/"); print found[1] }' <<<"$1"; }
has_advertised() { [ -n "$(address_in "$(advertised_line)")" ]; }
has_leased() { [ -n "$(address_in "$(leased_line)")" ]; }
router_route() { server "ip -6 route show default dev $SERVER_WIRE proto ra" </dev/null; }
has_router_route() { router_route | grep -E '^default .*via fe80:'; }
advertised_is_renewed() {
  local line left
  line=$(advertised_line) || return 1
  echo "$line"
  [ "$(address_in "$line")" = "$1" ] || return 1
  left=$(grep -oE 'valid_lft [0-9]+' <<<"$line" | awk '{ print $2 }')
  [ -n "$left" ] && [ "$left" -le 60 ]
}
route_is_renewed() {
  local line left
  line=$(router_route) || return 1
  echo "$line"
  left=$(grep -oE 'expires -?[0-9]+' <<<"$line" | awk '{ print $2 }')
  [ -n "$left" ] && [ "$left" -gt 0 ] && [ "$left" -le 30 ]
}
leased_is() { [ "$(address_in "$(leased_line)")" = "$1" ]; }
asked6() {
  local said
  said=$(outside 'journalctl --no-pager -o cat -u stand-dhcp' </dev/null) || return 1
  grep -c " $1(" <<<"$said" || true
}
lease6_is_renewed() {
  local solicits renews
  solicits=$(asked6 DHCPSOLICIT) || return 1
  renews=$(asked6 DHCPRENEW) || return 1
  echo "solicits $2 then $solicits, renewals $3 then $renews"
  leased_is "$1" && [ "$solicits" -eq "$2" ] && [ "$renews" -gt "$3" ]
}
answers_a_ping() { outside "ping -6 -c 2 -W 3 -I $BEYOND $1" </dev/null; }
reached_from_beyond() {
  check "$1" "a ping to the $3 address, from beyond the router $4" "answered" "not answered" \
    eventually 30 answers_a_ping "$2"
  check "$1" "an open port on the $3 address, from beyond the router $4" "open" "not open" \
    eventually 30 opens "$BEYOND" "$2" 8101
  check "$1" "a closed port on the $3 address $4" "silent" "it answers" shut "$BEYOND" "$2" 8103
}

closed_rule() { trial_begins close "$1" && keeps "$(got .data.id)"; }
listed_ports() {
  ask call guard.port.list '{"page":1,"pageSize":500}' && replied '.ok and (.data.data | type == "array")'
}
remove_rule() {
  local port=$1 what="removing the rule of port $1/udp"
  if ! listed_ports >>"$STAND_LOG" 2>&1; then
    fail G2 "$what" "the list of ports was not read" | tee -a "$OUT/results.txt"
  elif replied --arg id "udp-$port" 'any(.data.data[]; .id == $id and .isRule)' >>"$STAND_LOG" 2>&1; then
    check G2 "$what" "no rule left" "refused" closed_rule "udp-$port"
  else
    note G2 "$what" "there is no such rule to remove" | tee -a "$OUT/results.txt"
  fi
}
rules_close_port_68() {
  remove_rule 68
  remove_rule 546
  check G2 "the loaded rules then" "no rule names 68 or 546, the lines for DHCP replies stand" \
    "not so" on_server dhcp_lines_alone
}

lease_line() {
  server "ip -4 -o addr show dev $SERVER_WIRE dynamic" </dev/null | grep -F " ${LEASER%.1}." | head -n 1
}
has_lease() { [ -n "$(address_in "$(lease_line)")" ]; }
lease_is() {
  local line
  line=$(lease_line) || return 1
  echo "$line"
  [ "$(address_in "$line")" = "$1" ]
}
watch_dhcp() {
  server "timeout $1 tcpdump --immediate-mode -Unlni $SERVER_WIRE 'udp port 67 or udp port 68'" \
    </dev/null >"$OUT/logs/dhcp4-$2.log" 2>&1 &
  WATCH=$!
}
watched() {
  wait "$WATCH" || log "the watch of DHCP ended: $?"
}
exchanged() {
  local lease=${2//./\\.} asked=${3//./\\.} from
  from=$lease
  [ "$3" != 255.255.255.255 ] || from="(0\.0\.0\.0|$lease)"
  grep -E "IP $from\.68 > $asked\.67: " "$OUT/logs/dhcp4-$1.log" \
    && grep -E "IP ${LEASER//./\\.}\.67 > $lease\.68: " "$OUT/logs/dhcp4-$1.log"
}
replies_passed() { server "nft list chain inet stand_seen $1" </dev/null | grep -oE 'packets [1-9][0-9]*'; }
renewal_not_read() {
  cat "$OUT/logs/dhcp4-deaf.log"
  awk -v server="$LEASER.67" -v everyone=255.255.255.255.67: '
    $5 == server ":" { asked = 1; answered = 0; next }
    asked && $3 == server { answered = 1; next }
    $5 == everyone { if (answered) found = 1; asked = 0; answered = 0 }
    END { exit !found }
  ' "$OUT/logs/dhcp4-deaf.log"
}

lease_is_rebound() {
  local lease=$1
  stage "a DHCPv4 lease with its server silent to renewals"
  step count_lease_replies "$LEASER"
  outside "nft add table inet stand_silent \
    && nft add chain inet stand_silent input '{ type filter hook input priority 0; }' \
    && nft add rule inet stand_silent input ip daddr $LEASER udp dport 67 drop" </dev/null
  watch_dhcp 150 rebind
  watched
  check G2 "the lease 150 s into that silence, rebound before the filter" "the same, kept" \
    "gone or another" lease_is "$lease"
  check G2 "the rebind" "asked of everyone by broadcast, and answered" "not so" \
    exchanged rebind "$lease" 255.255.255.255
  check G2 "the reply to the rebind past the firewall, new to connection tracking" "counted" \
    "not counted" replies_passed input
  outside 'nft delete table inet stand_silent' </dev/null
}

lease_with_replies_dropped() {
  local lease=$1 kept="lost" dropped
  stage "a DHCPv4 lease with its replies dropped by another table"
  step deafen "$LEASER"
  watch_dhcp 170 deaf
  watched
  check G2 "a renewal answered while every reply is dropped behind the firewall" \
    "the answer not read, everyone asked next" "not so" renewal_not_read
  ! lease_is "$lease" >>"$STAND_LOG" 2>&1 \
    || kept="kept: the client reads the answer to a rebind before the filter"
  dropped=$(server 'nft list table inet stand_deaf' </dev/null | grep -oE 'packets [0-9]+' | head -n 1)
  note G2 "the lease with every reply dropped behind the firewall ($dropped)" \
    "$kept" | tee -a "$OUT/results.txt"
  step hear_again
}

from_a_router() {
  local leased_at solicits renews advertised leased lease
  SERVER_WIRE=$(wire_of server "$PANEL_WIRE_MAC")
  stage "an address and a route from a router, with the firewall on"
  check G2 "the firewall before the router appears" "on" "not on" firewall_is on
  rules_close_port_68
  step listen_to_router "$SERVER_WIRE"
  check G2 "a router with short lifetimes on the other machine" "advertises and leases" \
    "did not start" router_on
  check G2 "an IPv6 address by router advertisement" "assigned" "none" eventually 60 has_advertised
  check G2 "a default route from the router" "there" "none" eventually 30 has_router_route
  check G2 "an IPv6 address by DHCPv6" "leased" "none" eventually 90 has_leased
  leased_at=$SECONDS
  solicits=$(asked6 DHCPSOLICIT)
  renews=$(asked6 DHCPRENEW)
  check G2 "an IPv4 address by DHCP, read before the filter" "leased" "none" eventually 150 has_lease
  lease=$(address_in "$(lease_line || true)")
  step count_lease_replies "$LEASER"
  watch_dhcp 100 renew
  advertised=$(address_in "$(advertised_line || true)")
  leased=$(address_in "$(leased_line || true)")
  reached_from_beyond G2 "$advertised" advertised "at first"
  reached_from_beyond G2 "$leased" DHCPv6 "at first"
  watched
  sleep_until $((leased_at + 150))
  check G2 "the IPv4 lease after 150 s, which the client can rebind before the filter" \
    "the same, kept" "gone or another" lease_is "$lease"
  check G2 "the renewal" "asked of the server alone, and answered" "not so" \
    exchanged renew "$lease" "$LEASER"
  check G2 "the advertised address after its lifetime of 60 s" "the same, renewed" \
    "gone or not renewed" advertised_is_renewed "$advertised"
  check G2 "the default route after its lifetime of 30 s" "there, renewed" "gone or not renewed" \
    route_is_renewed
  check G2 "the DHCPv6 lease 150 s after it was given, longer than its 120 s" \
    "the same, renewed with no new solicit" "gone, another, not renewed or asked anew" \
    lease6_is_renewed "$leased" "$solicits" "$renews"
  check G2 "the reply to a renewal of DHCPv6 past the firewall, new to connection tracking" \
    "counted" "not counted" replies_passed input6
  reached_from_beyond G2 "$advertised" advertised "after the lifetimes"
  reached_from_beyond G2 "$leased" DHCPv6 "after the lifetimes"

  stage "reboot with a router on the wire"
  reboot_server
  eventually 90 wire_is_up
  check G6 "the firewall after the reboot" "on" "not on" eventually 90 firewall_is on
  check G6 "the advertised address after the reboot" "assigned" "none" eventually 90 has_advertised
  check G6 "the default route after the reboot" "there" "none" eventually 30 has_router_route
  check G6 "the DHCPv6 address after the reboot" "leased" "none" eventually 90 has_leased
  advertised=$(address_in "$(advertised_line || true)")
  leased=$(address_in "$(leased_line || true)")
  reached_from_beyond G6 "$advertised" advertised "after the reboot"
  reached_from_beyond G6 "$leased" DHCPv6 "after the reboot"
  check G6 "an IPv4 address after the reboot, read before the filter" "leased" "none" \
    eventually 90 has_lease
  check G6 "the loaded rules after the reboot" "no rule names 68 or 546" "not so" \
    on_server dhcp_lines_alone
  lease=$(address_in "$(lease_line || true)")
  lease_is_rebound "$lease"
  lease_with_replies_dropped "$lease"
  router_off >"$OUT/logs/router.log" 2>&1 || log "the router did not stop"
}

nodes_are_heard() { on_server nodes_listen; }
invite_node() {
  on_server invite >"$WORK/invite" || return 1
  jq -e '.ok and (.data.command | test("sha256:[0-9a-f]{64}"))' "$WORK/invite" >/dev/null
}
uninvite_node() {
  local id
  id=$(jq -er .data.id "$WORK/invite") || return 1
  on_server uninvite "$id"
}
join_node() {
  local fingerprint id key ca
  id=$(jq -er .data.id "$WORK/invite") || return 1
  key=$(jq -er .data.key "$WORK/invite") || return 1
  ca=$(jq -er .data.command "$WORK/invite" | grep -oE 'sha256:[0-9a-f]{64}' | head -n 1) || return 1
  tar -C "$STAND_KEEL" -cf - keel deploy | outside 'mkdir -p /root/node && tar -C /root/node -xf -' || return 1
  printf '%s\n' "$key" | outside 'umask 077; cat >/root/node/key' || return 1
  outside "cd /root/node && { nohup bash -c 'bash deploy/install.sh --node --binary /root/node/keel --panel $SERVER:$NODES_PORT --ca $ca --key-file /root/node/key --yes; echo \$? >join.status' >join.log 2>&1 </dev/null & }" </dev/null || return 1
  eventually 900 outside 'test -s /root/node/join.status || grep -q "fingerprint of its key" /root/node/join.log' </dev/null || return 1
  fingerprint=$(outside 'grep -A 2 "fingerprint of its key" /root/node/join.log' </dev/null \
    | grep -oE 'sha256:[0-9a-f]{64}') || return 1
  on_server approve "$id" "$fingerprint" || return 1
  eventually 900 outside 'test -s /root/node/join.status' </dev/null || return 1
  [ "$(outside 'cat /root/node/join.status' </dev/null)" = 0 ]
}
node_is_linked() {
  outside '/opt/keel/bin/current agent status' </dev/null | grep '^link: connected since ' || return 1
  on_server node_connected "$NEAR"
}
restart_link() { outside 'systemctl restart keel-link.service' </dev/null; }
links_anew() { restart_link && eventually 120 node_is_linked; }
stays_unlinked() {
  restart_link || return 1
  sleep 20
  ! node_is_linked
}

a_node() {
  local started id to_far="[\"$FAR\"]" to_near="[\"$NEAR\"]"
  stage "a node of the panel"
  step cluster_on "$SERVER"
  check G2 "the firewall with the section cluster" "on" "not on" eventually 60 firewall_is on
  check G2 "the port of the nodes before an invitation" "silent" "it answers" \
    shut "$NEAR" "$SERVER" "$NODES_PORT"
  check G2 "inviting a node" "a key and a command" "refused" invite_node
  check G2 "the port of the nodes after the invitation" "listening" "nothing listens" \
    eventually 90 nodes_are_heard
  check G2 "that port with no rule for the nodes" "open" "not open" \
    eventually 30 opens "$NEAR" "$SERVER" "$NODES_PORT"
  check G2 "removing the invited node" "removed" "refused" uninvite_node
  check G2 "the port of the nodes with nobody to wait for" "silent" "it answers" \
    eventually 90 shut "$NEAR" "$SERVER" "$NODES_PORT"
  check G2 "inviting the node again" "a key and a command" "refused" invite_node
  check G2 "the port of the nodes after that" "listening" "nothing listens" \
    eventually 90 nodes_are_heard
  check G2 "the port of the nodes open again" "open" "not open" \
    eventually 30 opens "$NEAR" "$SERVER" "$NODES_PORT"
  check G2 "a node joins with the firewall on" "installed and approved" "it did not join" join_node
  outside 'cat /root/node/join.log' </dev/null >"$OUT/logs/node-join.log" 2>&1 || log "no log of the joining"
  check G2 "the link of the node" "connected" "not connected" eventually 120 node_is_linked

  stage "turning on with a node joined"
  check G2 "turning off" "accepted" "refused" accepted call guard.firewall.off '{}'
  check G2 "turning on with the port of the nodes listening" "a trial" "refused" \
    trial_begins on '{"tcp-8103":"server"}' '[]'
  check G2 "keep" "kept" "refused" keeps "$(got .data.id)"
  check G2 "a closed port" "silent" "it answers" shut_both 8103
  check G2 "the node over a new connection through the rules" "connected" "not connected" links_anew

  stage "the port of the nodes closed to the node"
  ask edit nodes addresses "$to_far"
  check G5 "nodes opened to another address alone, without accept" "refused, the node named" \
    "taken, or refused for something else" loses_exactly nodes "$NEAR"
  started=$SECONDS
  check G5 "the same with accept" "a trial" "no trial" \
    trial_begins edit nodes addresses "$to_far" '["nodes"]'
  id=$(got .data.id)
  check G5 "a new connection of the node in the trial" "not answered" "answered" \
    shut "$NEAR" "$SERVER" "$NODES_PORT"
  check G5 "the link restarted in the trial" "does not come back" "it connected" stays_unlinked
  sleep_until $((started + TRIAL + 5))
  check G5 "what the panel says once nothing confirmed" "it expired, the firewall on" \
    "something else" expired_back "$id"
  check G5 "the node after that" "connected again" "still cut off" links_anew

  stage "the port of the nodes open to the node alone"
  check G5 "nodes opened to the address of the node" "a trial, nobody lost" "refused" \
    trial_begins edit nodes addresses "$to_near"
  check G5 "keep" "kept" "refused" keeps "$(got .data.id)"
  check G5 "the node over a new connection" "connected" "not connected" links_anew
  check G5 "the port of the nodes from another address" "silent" "it answers" \
    shut "$FAR" "$SERVER" "$NODES_PORT"
  reboot_server
  eventually 90 wire_is_up
  check G6 "the node after a reboot of the server" "connected" "not connected" \
    eventually 240 node_is_linked
  check G6 "the port of the nodes from another address after the reboot" "silent" "it answers" \
    shut "$FAR" "$SERVER" "$NODES_PORT"
}

through_a_proxy() {
  local VIA_PORT=$PROXY_PORT
  stage "through a proxy on the server that is not trusted"
  check G4 "the way in through it" "a tunnel, nothing is named" "told otherwise" \
    eventually 60 way_is tunnel
  check G4 "closing a port through it" "a trial" "no trial" trial_begins edit tcp-8101 server
  local id
  id=$(got .data.id)
  sleep 5
  ask call guard.firewall.keep "{\"id\":\"$id\"}"
  check G4 "keep through a proxy missing from trusted_proxies" "refused as no_entry" \
    "taken, or refused for something else" replied '.error.key == "guard.refused.no_entry"'
  check G4 "going back" "accepted" "refused" accepted call guard.firewall.revert "{\"id\":\"$id\"}"

  stage "through a trusted proxy"
  step trust_proxy
  check G4 "the way in through a proxy of trusted_proxies" "the address of the neighbour" \
    "told otherwise" enters proxied "$NEAR"
  ask held-edit tcp-8101 server
  check G4 "a held HTTP/2 connection to the proxy with no change" "serves a request after 6 s" \
    "it does not" replied '.idle.ok'
  check G4 "closing a port over it" "a trial" "no trial" \
    replied '.change.ok and .change.data.state == "trial"'
  check G4 "keep over the connection held since before the change" "the connection is reset" \
    "it got through, or ended another way" replied '.held == "reset"'
  check G4 "keep over a new connection through the proxy" "kept" "refused" replied '.fresh.ok'
  check G4 "the port confirmed through the proxy" "silent" "it answers" shut_both 8101
  check G4 "opening it again" "applied without a trial" "not applied" applies edit tcp-8101 everyone
  proxy_on_ipv6
}
proxy_on_ipv6() {
  local VIA_HOST=$SERVER6 VIA_FROM=$NEAR6
  stage "through a trusted proxy over IPv6"
  check G4 "the way in through the proxy over IPv6" "proxied, from the IPv6 address" \
    "told otherwise" enters proxied "$NEAR6"
  ask held-edit tcp-8101 server
  held_keep "to the proxy over IPv6"
  check G4 "the port confirmed through the proxy over IPv6" "silent" "it answers" shut_both 8101
  check G4 "opening it again through the proxy" "applied without a trial" "not applied" \
    applies edit tcp-8101 everyone
}
way_is() { ask call guard.firewall.get '{}' && replied --arg way "$1" '.data.entry.way == $way'; }

refused_keep() {
  local said
  if said=$("$@" keel guard keep 2>&1); then
    echo "taken: $said"
    return 1
  fi
  echo "$said"
  grep -q 'no new SSH connection' <<<"$said"
}
keep_over_tmux() {
  server "tmux send-keys -t old 'keel guard keep >/root/tmux.out 2>&1; echo over >>/root/tmux.out' Enter" </dev/null
  eventually 20 server 'grep -qx over /root/tmux.out' </dev/null || return 1
  server 'cat /root/tmux.out' </dev/null
  server 'grep -q "no new SSH connection" /root/tmux.out' </dev/null
}
kept_over_ssh() {
  local said
  said=$("${1:-fresh_ssh}" keel guard keep) || return 1
  echo "$said"
  grep -qx 'the change is kept' <<<"$said"
}
loses() {
  replied --argjson who "$1" \
    '.error.key == "guard.refused.locks_out" and ([.error.params.losses[].who] | contains($who))'
}

locks_out() {
  local closed started
  stage "closing the panel, kept over SSH"
  open_session old
  through old tmux new-session -d -s old
  ask edit panel server
  check G5 "closing the panel without accept" "refused, the panel named" \
    "taken, or refused for something else" loses '["panel"]'
  check G5 "closing the panel with accept" "a trial" "no trial" \
    trial_begins edit panel server '[]' '["panel"]'
  ask call guard.firewall.get '{}'
  check G5 "a new connection to the closed panel" "not answered" "answered" \
    replied '.error.key == "stand.timeout"'
  check G5 "keel guard keep in the SSH session from before the change" "refused" "taken" \
    refused_keep through old
  check G5 "keel guard keep in tmux from before the change" "refused" "taken, or no answer" \
    keep_over_tmux
  check G5 "keel guard keep over a new SSH connection" "kept" "refused" kept_over_ssh
  check G5 "the panel after that" "closed, the firewall on" "not so" on_server says_on
  check G5 "the port of the panel from outside" "silent" "it answers" shut_both 1500
  check G5 "opening the panel again with keel ctl" "applied" "refused" on_server open_again panel

  stage "closing the panel and SSH, kept on the console"
  check G5 "the panel after it is opened again" "turns off" "refused" \
    eventually 30 accepted call guard.firewall.off '{}'
  step console "$ROOT_PASSWORD"
  closed=$(jq -c --arg harness "$HARNESS" '. + {ssh: [$harness], panel: "server"}' <<<"$ANSWERS")
  ask on "$closed" '[]'
  check G5 "turning on closed to the neighbour without accept" "refused, the panel and SSH named" \
    "taken, or refused for something else" loses '["panel", "ssh"]'
  check G5 "the same with accept" "a trial" "no trial" trial_begins on "$closed" '["panel", "ssh"]'
  started=$SECONDS
  check G5 "a new SSH connection from the neighbour" "not answered" "answered" \
    shut "$NEAR" "$SERVER" 22
  check G5 "keel guard keep on the serial console, no from root and yes from a user of sudo" \
    "kept on yes alone" "not so" python3 console.py "$WORK/console.sock" "$ROOT_PASSWORD"
  check G5 "the firewall after the console" "on" "not on" on_server says_on
  sleep_until $((started + TRIAL + 15))
  check G5 "the firewall once the trial would have ended" "on" "not on" on_server says_on
  check G5 "SSH from the neighbour by then" "silent" "it answers" shut "$NEAR" "$SERVER" 22
  check G5 "the panel from the neighbour by then" "silent" "it answers" \
    shut "$NEAR" "$SERVER" 1500
}

off_and_removal() {
  stage "keel guard off without the agent and the panel"
  check G12 "the panel stopped and the agent killed" "neither runs" "one runs" on_server stop_keel
  check G12 "keel guard off" "it says that every port is open" "it says otherwise" \
    on_server says_off keel guard off
  check G12 "the table" "gone" "still there" on_server has_no_table
  check G12 "SSH from the neighbour" "open" "not open" opens "$NEAR" "$SERVER" 22
  check G12 "the closed port" "open" "not open" opens_both 8103
  step start_keel
  check G12 "the firewall after the agent is back" "off" "not off" eventually 60 firewall_is off

  stage "uninstall.sh"
  check G12 "turning on before the removal" "a trial" "no trial" trial_begins on "$ANSWERS" '[]'
  check G12 "keep" "kept" "refused" keeps "$(got .data.id)"
  check G12 "the closed port before the removal" "silent" "it answers" shut_both 8103
  step uninstall_keel
  check G12 "after uninstall.sh without --purge" "no table, no unit, no rules in force" \
    "something is left" on_server removed_whole
  check G12 "the closed port after uninstall.sh" "open" "not open" opens_both 8103
  check G12 "the same binary over the versions that are kept" "off" "not off" \
    on_server says_off ./bin/keel guard status
  step uninstall_keel --purge
  check G12 "the rules after --purge" "removed" "still there" \
    server 'test ! -e /var/lib/keel-guard' </dev/null

  install_server
  step enable_guard
  check G12 "a new installation" "no table" "there is one" on_server has_no_table
  check G12 "its firewall" "off" "not off" firewall_is off
  check G12 "a port closed before the removal" "open" "not open" eventually 30 opens_both 8103
}

other_engine() {
  stage "Docker and fail2ban"
  step other_engine
  check G9 "the table of fail2ban" "loaded" "not there" on_server ban_list_is_loaded
  check G9 "turning on beside Docker and fail2ban" "a trial" "refused" \
    trial_begins on '{"tcp-8103":"server"}' '[]'
  check G9 "keep" "kept" "refused" keeps "$(got .data.id)"
  check G9 "the table of fail2ban after that" "still loaded" "gone" on_server ban_list_is_loaded
  check G9 "a closed port beside them" "silent" "it answers" shut_both 8103
  check G7 "Docker publishes a port with the firewall on" "the container runs" "it does not" \
    on_server publish_late
  check G7 "that port over IPv4" "open" "not open" eventually 30 opens "$NEAR" "$SERVER" 8301
  check G7 "that port over IPv6, served by the proxy of the engine" "open within a round of the watch" \
    "not open" eventually 45 opens "$NEAR6" "$SERVER6" 8301
  check G7 "a closed port beside the one of Docker" "silent" "it answers" shut_both 8103
  ask row container-tcp-8301
  check G7 "the port of Docker in the list of the panel" "opened by a container" "told otherwise" \
    replied '.openTo == "container"'
}

collect() {
  local name
  for name in server outside; do
    [ ! -f "$WORK/serial-$name.log" ] || cp "$WORK/serial-$name.log" "$OUT/logs/serial-$name.log"
  done
  [ -f "$WORK/ready-server" ] || return 0
  on_server journal >"$OUT/logs/server-journal.log" 2>&1 || say "could not collect the journal of server"
}

cleanup() {
  local status=$? number
  trap - EXIT
  set +e
  collect
  close_master server "$PANEL_PORT"
  close_master outside "$NODE_PORT"
  stop_machine "$WORK/server.pid"
  stop_machine "$WORK/outside.pid"
  if [ "$status" -ne 0 ]; then
    printf 'FAIL E0 harness — the stand stopped at: %s\n' "$STAGE" >>"$OUT/results.txt"
  fi
  for number in G{1..12}; do
    grep -qx "$number" "$STAND_SEEN" \
      || printf 'FAIL %s coverage — not proven: the run did not get there\n' "$number" >>"$OUT/results.txt"
  done
  render_results "Firewall stand" "What broke"
  rm -rf "$WORK"
  if [ "$STAND_FAILS" -ne 0 ]; then
    printf 'run.sh: %s check(s) failed\n' "$STAND_FAILS" >&2
    [ "$status" -ne 0 ] || status=1
  fi
  say "the stand finished; results in $OUT"
  exit "$status"
}
trap cleanup EXIT

FTP_PASSWORD=$(openssl rand -hex 12)
ROOT_PASSWORD=$(openssl rand -hex 12)
ANSWERS=
LONG=

boot
prepare
install_server
step listeners
step web_proxy
step name_and_mail
step file_server "$FTP_PASSWORD"
step engine
on_server engine_table >"$WORK/engine-before"
nothing_changes
beside_another
turn_on
revert_and_off
containers
services
flush_and_ports
expiry
reboots
over_ipv6
through_a_proxy
locks_out
off_and_removal
other_engine
a_node
