# shellcheck shell=bash
# shellcheck disable=SC2034

PANEL_PORT=${STAND_PANEL_SSH_PORT:-2222}
NODE_PORT=${STAND_NODE_SSH_PORT:-2223}
WIRE_PORT=${STAND_WIRE_PORT:-12377}
PANEL_OUTER_MAC=52:54:00:77:01:01
NODE_OUTER_MAC=52:54:00:77:01:02
PANEL_WIRE_MAC=52:54:00:77:02:01
NODE_WIRE_MAC=52:54:00:77:02:02
PANEL_ADDRESS=10.77.0.1
NODE_ADDRESS=10.77.0.2
declare -A QEMU=()
declare -A STARTED=()

now_ms() { date +%s%3N; }
span() { printf '%d.%d s' "$(($1 / 1000))" "$(($1 % 1000 / 100))"; }
since() { span "$(($(now_ms) - $1))"; }
panel() { machine_ssh "$PANEL_PORT" "$@"; }
node() { machine_ssh "$NODE_PORT" "$@"; }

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
