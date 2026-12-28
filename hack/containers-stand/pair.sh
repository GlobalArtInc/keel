#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh

PANEL_PORT=${STAND_PANEL_SSH_PORT:-2222}
NODE_PORT=${STAND_NODE_SSH_PORT:-2223}
WIRE_PORT=${STAND_WIRE_PORT:-12377}
PANEL_MEM=3072
NODE_MEM=3072
NODE_MEM_LOWERED=2048
PANEL_OUTER_MAC=52:54:00:77:01:01
NODE_OUTER_MAC=52:54:00:77:01:02
PANEL_WIRE_MAC=52:54:00:77:02:01
NODE_WIRE_MAC=52:54:00:77:02:02
PANEL_ADDRESS=10.77.0.1
NODE_ADDRESS=10.77.0.2
SECOND_ADDRESS=10.77.0.9
SERVICE_PORT=8080
SINK_PORT=9000
TRANSFER_MIB=256

declare -A WHAT=(
  [P1]="SSH of panel ready"
  [P2]="SSH of node ready"
  [P3]="both machines ready"
  [P4]="cores of the runner and memory of the machines"
  [P5]="free memory of the runner before the start"
  [P6]="free memory of the runner with both machines ready"
  [P7]="lowest free memory of the runner during the run"
  [P8]="ping from panel to node"
  [P9]="ping from node to panel"
  [P10]="transfer of $TRANSFER_MIB MiB from panel to node"
  [P11]="port of node from the second address of panel without a rule"
  [P12]="port of node from the address of panel with the rule"
  [P13]="port of node from the second address of panel with the rule"
  [P14]="port of node from node itself with the rule"
  [P15]="SSH of node after its reboot"
  [P16]="address of node after its reboot"
  [P17]="ping both ways after the reboot of node"
)

usage() {
  cat <<EOF
usage: hack/containers-stand/pair.sh [--fetch]

Probes whether one runner can hold two Debian 13 machines that see each other. It
boots panel and node inside QEMU with KVM from the image run.sh uses. The first
card of each reaches the runner only, with SSH forwarded to 127.0.0.1:$PANEL_PORT
and 127.0.0.1:$NODE_PORT. The second cards are joined by a QEMU socket on
127.0.0.1:$WIRE_PORT: panel is $PANEL_ADDRESS and $SECOND_ADDRESS, node is
$NODE_ADDRESS.

It measures the time to SSH, the free memory of the runner, ping and the speed of
$TRANSFER_MIB MiB over the second cards, whether an nft rule on node lets in only
$PANEL_ADDRESS, and whether the address is back after node reboots. It does not
build or check Keel. node gets $NODE_MEM_LOWERED MiB instead of $NODE_MEM when the runner has less
free memory than the two machines ask for.

--fetch only downloads and verifies the image.

Output goes to \$STAND_OUT (default a temporary directory): results.md for the
step summary, logs/ for the artifact.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  ''|--fetch) ;;
  *) usage >&2; exit 2 ;;
esac

if [ "${1:-}" = --fetch ]; then
  fetch_image
  say "the image is cached under $CACHE"
  exit 0
fi

require_virtualisation
fetch_image

OUT=${STAND_OUT:-$(mktemp -d)}
WORK=$(mktemp -d)
KEY=$WORK/id_ed25519
STAND_LOG=$OUT/logs/pair.log
STAND_SEEN=$WORK/seen
STAND_FAILS=0
SAMPLER=
UP=1
declare -A QEMU=()
declare -A STARTED=()
mkdir -p "$OUT/logs"
: >"$OUT/results.txt"
: >"$STAND_SEEN"

record() { "$@" | tee -a "$OUT/results.txt"; }
passed() { record ok "$1" "${WHAT[$1]}" "$2"; }
broke() { record fail "$1" "${WHAT[$1]}" "$2"; }
measured() { record note "$1" "${WHAT[$1]}" "$2"; }

now_ms() { date +%s%3N; }
span() { printf '%d.%d s' "$(($1 / 1000))" "$(($1 % 1000 / 100))"; }
since() { span "$(($(now_ms) - $1))"; }
free_kib() { awk '$1 == "MemAvailable:" { print $2 }' /proc/meminfo; }
mib() { printf '%d MiB' "$(($1 / 1024))"; }

sample_memory() {
  while true; do
    free_kib >>"$WORK/memory"
    sleep 1
  done
}

panel() { machine_ssh "$PANEL_PORT" "$@"; }
node() { machine_ssh "$NODE_PORT" "$@"; }

finish() {
  local number lowest
  if [ -s "$WORK/memory" ]; then
    lowest=$(awk 'NR == 1 || $1 < least { least = $1 } END { print least }' "$WORK/memory")
    measured P7 "$(mib "$lowest") available"
  fi
  for number in P{1..17}; do
    grep -qx "$number" "$STAND_SEEN" \
      || record not_proven "$number" "${WHAT[$number]}" "the run did not get there"
  done
}

collect() {
  local name
  for name in panel node; do
    if [ -f "$WORK/serial-$name.log" ]; then
      cp "$WORK/serial-$name.log" "$OUT/logs/serial-$name.log"
    fi
    [ -f "$WORK/ready-$name" ] || continue
    "$name" 'journalctl --no-pager; ip -d address; ip route; nft list ruleset' \
      </dev/null >"$OUT/logs/machine-$name.log" 2>&1 \
      || say "could not collect the logs of $name"
  done
}

cleanup() {
  local status=$?
  trap - EXIT
  set +e
  [ -z "$SAMPLER" ] || kill "$SAMPLER" 2>/dev/null
  finish
  collect
  stop_machine "$WORK/panel.pid"
  stop_machine "$WORK/node.pid"
  render_results "Two machines probe" "Failed checks"
  rm -rf "$WORK"
  if [ "$STAND_FAILS" -ne 0 ]; then
    printf 'pair.sh: %s check(s) failed\n' "$STAND_FAILS" >&2
    [ "$status" -ne 0 ] || status=1
  fi
  say "the probe finished; results in $OUT"
  exit "$status"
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
  printf '      - %s/24\n' "$@"
}

start_machine() {
  local name=$1 port=$2 mem=$3 wire=$4 outer_mac=$5 wire_mac=$6
  shift 6
  network_config "$outer_mac" "$wire_mac" "$@" >"$WORK/network-$name"
  make_seed "$name" "$WORK/seed-$name.img" "$WORK/network-$name"
  STARTED[$name]=$(now_ms)
  boot_machine "$WORK/disk-$name.qcow2" "$WORK/seed-$name.img" \
    "$WORK/serial-$name.log" "$WORK/$name.pid" "$mem" \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$port-:22" \
    -device "virtio-net-pci,netdev=n0,mac=$outer_mac" \
    -netdev "socket,id=n1,$wire" \
    -device "virtio-net-pci,netdev=n1,mac=$wire_mac"
  QEMU[$name]=$!
}

wire_listens() { grep -q . <<<"$(ss -Hltn "sport = :$WIRE_PORT")"; }

await_machine() {
  local name=$1 port=$2
  if answers_ssh "$port" 1 "${QEMU[$name]}"; then
    now_ms >"$WORK/ready-$name"
  fi
}

report_ready() {
  local name=$1 number=$2
  if [ -f "$WORK/ready-$name" ]; then
    passed "$number" "$(span $(($(cat "$WORK/ready-$name") - STARTED[$name]))) from the start of its QEMU"
    return 0
  fi
  broke "$number" "no answer over SSH within ${BOOT_WAIT}s, or QEMU exited"
  say "---- $name: serial log tail ----"
  serial_tail "$WORK/serial-$name.log"
  return 1
}

start_both() {
  local before memory waiter_panel waiter_node last
  before=$(free_kib)
  memory="panel $PANEL_MEM MiB, node $NODE_MEM MiB"
  if [ "$before" -lt $(((PANEL_MEM + NODE_MEM) * 1024)) ]; then
    NODE_MEM=$NODE_MEM_LOWERED
    memory="panel $PANEL_MEM MiB, node lowered to $NODE_MEM MiB because the runner had less free than both ask for"
  fi
  measured P4 "$(nproc) cores on the runner, $CPUS for each machine; $memory"
  measured P5 "$(mib "$before") available"
  sample_memory &
  SAMPLER=$!

  make_key
  start_machine panel "$PANEL_PORT" "$PANEL_MEM" "listen=127.0.0.1:$WIRE_PORT" \
    "$PANEL_OUTER_MAC" "$PANEL_WIRE_MAC" "$PANEL_ADDRESS" "$SECOND_ADDRESS"
  eventually 30 wire_listens || say "QEMU of panel does not listen on 127.0.0.1:$WIRE_PORT"
  start_machine node "$NODE_PORT" "$NODE_MEM" "connect=127.0.0.1:$WIRE_PORT" \
    "$NODE_OUTER_MAC" "$NODE_WIRE_MAC" "$NODE_ADDRESS"

  await_machine panel "$PANEL_PORT" &
  waiter_panel=$!
  await_machine node "$NODE_PORT" &
  waiter_node=$!
  wait "$waiter_panel" "$waiter_node"

  report_ready panel P1 || UP=0
  report_ready node P2 || UP=0
  if [ "$UP" -eq 0 ]; then
    broke P3 "one of the two is not up"
    return 0
  fi
  last=$(sort -n "$WORK/ready-panel" "$WORK/ready-node" | tail -n 1)
  passed P3 "$(span $((last - STARTED[panel]))) from the start of the first QEMU"
  measured P6 "$(mib "$(free_kib)") available"
}

wire_script() {
  cat <<'EOF'
import socket
import sys
import time


def listen(address, port):
    server = socket.create_server((address, int(port)))
    while True:
        peer, _ = server.accept()
        with peer:
            try:
                peer.sendall(b"answers\n")
            except OSError as error:
                print(error, file=sys.stderr, flush=True)


def knock(source, address, port):
    try:
        with socket.create_connection((address, int(port)), 3, (source, 0)) as peer:
            said = peer.makefile("rb").readline()
    except TimeoutError:
        print("timeout")
    except OSError as error:
        print(f"errno={error.errno}")
    else:
        print("open" if said == b"answers\n" else "silent")


def sink(address, port):
    server = socket.create_server((address, int(port)))
    peer, _ = server.accept()
    with peer:
        received = 0
        while chunk := peer.recv(1 << 20):
            received += len(chunk)
        peer.sendall(f"{received}\n".encode())


def send(source, address, port, mebibytes):
    total = int(mebibytes) << 20
    block = bytes(1 << 20)
    with socket.create_connection((address, int(port)), 60, (source, 0)) as peer:
        started = time.monotonic()
        for _ in range(int(mebibytes)):
            peer.sendall(block)
        peer.shutdown(socket.SHUT_WR)
        received = int(peer.makefile("rb").readline())
    spent = time.monotonic() - started
    if received != total:
        sys.exit(f"sent {total} bytes, {received} arrived")
    print(f"{spent:.2f} s, {int(mebibytes) / spent:.1f} MiB/s")


{"listen": listen, "knock": knock, "sink": sink, "send": send}[sys.argv[1]](*sys.argv[2:])
EOF
}

prepare() {
  local name
  for name in panel node; do
    wire_script | "$name" 'cat >/root/wire.py' || say "wire.py did not reach $name"
    if ! "$name" 'cloud-init status --wait; export DEBIAN_FRONTEND=noninteractive
      apt-get update -q && apt-get install -y -q --no-install-recommends nftables iputils-ping' \
      </dev/null >"$OUT/logs/install-$name.log" 2>&1; then
      say "the tools did not install on $name"
      serial_tail "$OUT/logs/install-$name.log"
    fi
  done
}

ping_once() {
  local from=$1 source=$2 target=$3
  "$from" ping -c 1 -W 2 -I "$source" "$target" </dev/null >>"$STAND_LOG" 2>&1
}

pings() {
  local number=$1 from=$2 source=$3 target=$4 said
  eventually 30 ping_once "$from" "$source" "$target" || true
  if said=$("$from" ping -c 5 -i 0.2 -W 2 -I "$source" "$target" </dev/null 2>>"$STAND_LOG"); then
    passed "$number" "$(tail -n 2 <<<"$said" | paste -sd ' ' -)"
  else
    broke "$number" "no answer from $target to $source"
  fi
  log "$said"
}

node_listens() { grep -q . <<<"$(node "ss -Hltn 'sport = :$1'" </dev/null)"; }

start_on_node() {
  local unit=$1
  shift
  node systemd-run --collect --unit="$unit" /usr/bin/python3 /root/wire.py "$@" \
    </dev/null >>"$STAND_LOG" 2>&1
}

transfer() {
  local said
  if ! start_on_node pair-sink sink "$NODE_ADDRESS" "$SINK_PORT" \
    || ! eventually 30 node_listens "$SINK_PORT"; then
    broke P10 "the receiver on node did not start listening"
    return 0
  fi
  if said=$(panel timeout 180 python3 /root/wire.py send \
    "$PANEL_ADDRESS" "$NODE_ADDRESS" "$SINK_PORT" "$TRANSFER_MIB" </dev/null 2>>"$STAND_LOG"); then
    passed P10 "$said"
  else
    broke P10 "the transfer did not end, see pair.log"
  fi
}

expect_knock() {
  local number=$1 from=$2 source=$3 wanted=$4 said
  said=$("$from" python3 /root/wire.py knock "$source" "$NODE_ADDRESS" "$SERVICE_PORT" \
    </dev/null 2>>"$STAND_LOG") || said="no result"
  if [ "$said" = "$wanted" ]; then
    passed "$number" "$said from $source"
    return 0
  fi
  broke "$number" "$said from $source, expected $wanted"
  return 1
}

firewall() {
  local control=1
  if ! start_on_node pair-listen listen "$NODE_ADDRESS" "$SERVICE_PORT" \
    || ! eventually 30 node_listens "$SERVICE_PORT"; then
    broke P11 "the listener on node did not start listening"
    return 0
  fi
  expect_knock P11 panel "$SECOND_ADDRESS" open || control=0
  if ! node nft -f - >>"$STAND_LOG" 2>&1 <<EOF
table inet keel_pair {
  chain input {
    type filter hook input priority 0; policy accept;
    iifname "lo" accept
    ip daddr $NODE_ADDRESS tcp dport $SERVICE_PORT ip saddr != $PANEL_ADDRESS drop
  }
}
EOF
  then
    broke P12 "nft on node did not take the rule, see pair.log"
    return 0
  fi
  node nft list ruleset </dev/null >>"$STAND_LOG" 2>&1 || log "could not list the rules of node"
  expect_knock P12 panel "$PANEL_ADDRESS" open || true
  if [ "$control" -eq 1 ]; then
    expect_knock P13 panel "$SECOND_ADDRESS" timeout || true
  fi
  expect_knock P14 node "$NODE_ADDRESS" open || true
}

node_has_address() {
  grep -qF " $NODE_ADDRESS/24 " <<<"$(node ip -4 -o address show </dev/null 2>>"$STAND_LOG")"
}

pings_both() {
  ping_once panel "$PANEL_ADDRESS" "$NODE_ADDRESS" && ping_once node "$NODE_ADDRESS" "$PANEL_ADDRESS"
}

reboot_node() {
  local started
  started=$(now_ms)
  if ! reboot_machine "$NODE_PORT" 1; then
    broke P15 "not back within ${BOOT_WAIT}s"
    serial_tail "$WORK/serial-node.log"
    return 0
  fi
  passed P15 "$(since "$started") from the reboot command"
  if ! eventually 60 node_has_address; then
    broke P16 "$NODE_ADDRESS is not there 60s after SSH came back"
    return 0
  fi
  passed P16 "$NODE_ADDRESS is there $(since "$started") after the reboot command"
  if eventually 60 pings_both; then
    passed P17 "both answer $(since "$started") after the reboot command"
  else
    broke P17 "no answer 60s after the address came back"
  fi
}

trap cleanup EXIT

start_both
if [ "$UP" -eq 1 ]; then
  prepare
  pings P8 panel "$PANEL_ADDRESS" "$NODE_ADDRESS"
  pings P9 node "$NODE_ADDRESS" "$PANEL_ADDRESS"
  transfer
  firewall
  reboot_node
fi
