#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
CARD=52:54:00:00:77:01
PANEL_PORT=1500
READY="kvm libvirt isolation storages bridges"

usage() {
  cat <<EOF
usage: hack/vm-stand/run.sh <install|setup|neighbour|bridge|bridge-static|bridge-ifupdown|machine>
       hack/vm-stand/run.sh --fetch

Proves keel vm setup on a real Debian 13 with a real libvirt: a throwaway machine in QEMU
that has /dev/kvm of its own, a second disk and one network card. It needs
\$STAND_KEEL, a directory with the binary keel, built with the products vm and demo, and the directory
deploy. The scenario install needs the binary with the built shell in it and \$STAND_FRONTEND, the
frontend directory with its dependencies and chromium installed. Output goes to \$STAND_OUT:
results.md, logs/ and screens/.

install: a clean server gets the installer alone and an archive with keel, as from a release. The
installer refuses a volume and a bridge that are not there and changes nothing, the commands it names
make the volume, and one command brings the panel and prepares the server. A machine is made, let into
by SSH and deleted. Then a browser on this machine reaches the panel through a forwarded port: the setup
link makes the administrator, who makes a machine on the screen with a password, is let into it by SSH
with that password and deletes it with the button, see browser.mjs. At last the server restarts
under a machine that runs: its guest has to go off by itself before the agent and the panel do
and before the volume is unmounted, and the machine runs again without anybody.
setup: a server with Keel that has another product than vm. The check before the setup, --check, the commands of the
screen for the volume, a source of backports under another key, a setup that is killed and
repeated, the packages without libvirt-daemon-system and a machine they run, the hold, a
backup as keel, a reboot, and a boot without the disk of fstab.
neighbour: libvirt of Debian 13 with a running machine of somebody else and virbr0. The installer brings
the panel although keel vm setup stops there, and what its report says finishes the server.
bridge, bridge-static, bridge-ifupdown: the lines keel vm setup --check prints for a bridge are
put into the settings of the network as they are, over a lease in netplan, over a fixed address
in netplan and over ifupdown; cloud-init writes its settings again at every start. The machine
has to stay in reach by SSH, after a reboot too.
machine: the panel of a server keel vm setup prepared brings images of the catalogue from the mirrors
of their distributions, makes a machine and is let into its guest by SSH, powers it off and on, takes a
second one back in the middle of its creation, deletes the first one, measures the least memory the
images start with, and restarts the server: the machines that ran start again by themselves, the one
that was off stays off.

When the server does not come back the scenario ends there, and a check that was not reached is
a FAIL that says not proven. --fetch only downloads and
verifies the image.
EOF
}

numbered() {
  local prefix=$1 id
  for id in $READY; do printf '%s-%s ' "$prefix" "$id"; done
}
scenario=${1:-}
volume_size=16G
case "$scenario" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
  install)
    mem=6144
    CPUS=4
    wanted="K1 H1 H2 H3 L1 L2 N1 K3 K4 K5 $(numbered Q) Q-hold Q-access Q1 Q2 Q3 D1 D2 D3 D4 D5 D6
      E1 M1 M2 M3 M4 M5 Z1 Z2 Z3 Z4 Z5
      B1 B2 B3 B4 B5 B6 B7 B8 B9 B10 B11 B12 B13 B14 B15 R1 R2 R3 R4 R5 R6 R7 R8"
    ;;
  setup)
    mem=6144
    wanted="K1 K2 K3 A1 A2 S1 S2 S3 S4 S5 S6 F1 F2 F3 F4 F5 N1 B1 B2 B3 B4 B5 I1 I4 I2 I3
      P1 P2 P3 P4 $(numbered C) C-hold C-all C-agent C-probe R1 R2 R3 R4 A3 P5 P6 P7 P8 P9
      U1 U2 U3 T0 T1 $(numbered T) T2 W1 W2 W3 W4 W5 W6 W7 W8 W9 V0 V1 $(numbered V) V2"
    ;;
  neighbour)
    mem=6144
    wanted="K1 G1 G2 G3 G4 G5 G6 G7 F1 F2 F3 F4 F5 N1 H1 H2 H3 H4 H5 H6 H7 H8 H9 H10 H11 $(numbered H)
      H-hold H12 H13 J0 J1 $(numbered J)"
    ;;
  bridge|bridge-static|bridge-ifupdown)
    mem=3072
    wanted="K1 L0 L1 L2 L3 L4 L5 L6 L7 M0 M1 M2"
    ;;
  machine)
    mem=8192
    CPUS=4
    volume_size=32G
    wanted="K1 K3 F1 F2 F3 F4 F5 N1 Q1 $(numbered Q) D1 D2 D3 D4 D5 D6 E1 E2
      M1 M2 M3 M4 M5 M6 M7 M8 M9 P1 P2 P3 P4 X1 X2 X3 X4 X5 Z1 Z2 Z3 Z4 Z5 Z6 Y1 R1 E3 E4 Y2
      R2 R3 R4 R5 R6 R7"
    ;;
  upgrade)
    mem=8192
    CPUS=4
    volume_size=32G
    wanted="UP1 UP2 UM1 UP3 UP4 UP5 UP6 UP7 UP8 UP9 UP10 UP11 UP12 UM2 UP13 UP14 UP15 UP16 UP17 UM3
      K1 K3 F1 N1 Q1 $(numbered Q) D1 D2 D3 D4 D5 D6 E1 E2 M1 M2 M3 M4 M5 M6 M7 M8 M9 P1 P2 P3 P4
      X1 X2 X3 X4 X5 Z1 Z2 Z3 Z4 Z5 Z6 Y1 R1 E3 E4 Y2 R2 UP18 R3 R4 R5 R6 R7 UM4 UP19"
    ;;
  *) usage >&2; exit 2 ;;
esac
for file in keel deploy/install.sh deploy/agent.yaml deploy/config-sample.yaml \
  deploy/systemd/keel.service; do
  [ -f "${STAND_KEEL:-}/$file" ] || die "\$STAND_KEEL has no $file"
done
if [ "$scenario" = install ]; then
  [ -d "${STAND_FRONTEND:-}/node_modules/@playwright/test" ] \
    || die "\$STAND_FRONTEND has no installed @playwright/test"
fi

require_virtualisation
fetch_image

OUT=${STAND_OUT:-$(mktemp -d)}
WORK=$(mktemp -d)
KEY=$WORK/id_ed25519
PIDFILE=$WORK/qemu.pid
SERIAL=
STARTS=0
STAND_LOG=$OUT/logs/stand.log
mkdir -p "$OUT/logs"
: >"$OUT/transcript.log"

cleanup() {
  stop_machine "$PIDFILE"
  rm -rf "$WORK"
}
trap cleanup EXIT

inside() {
  ssh -i "$KEY" -p "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR -o ConnectTimeout=10 -o ServerAliveInterval=10 -o ServerAliveCountMax=6 \
    root@127.0.0.1 "$@"
}
check() {
  local said
  said=$(verdict "$@")
  tee -a "$OUT/transcript.log" <<<"$said"
  [ "${said%% *}" = ok ]
}

network_of_the_seed() {
  local card=$1
  cat <<EOF
version: 1
config:
  - type: physical
    name: $card
    mac_address: "$CARD"
    subnets:
      - type: static
        address: 10.0.2.15/24
        gateway: 10.0.2.2
        dns_nameservers: [10.0.2.3]
EOF
}
make_disks() {
  local network=
  case "$scenario" in
    bridge-static) network=$WORK/network; network_of_the_seed eth0 >"$network" ;;
    bridge-ifupdown) network=$WORK/network; network_of_the_seed enp0s16 >"$network" ;;
    neighbour) make_seed guest "$WORK/guest-seed.img" ;;
  esac
  make_seed stand "$WORK/seed.img" "$network"
  qemu-img create -q -f qcow2 -b "$CACHE/$IMAGE" -F qcow2 "$WORK/disk.qcow2" "$DISK"
  qemu-img create -q -f qcow2 "$WORK/volume.qcow2" "$volume_size"
}
power_on() {
  local -a volume=()
  if [ "${1:-}" != without-volume ]; then
    volume=(-drive "if=none,id=volume,file=$WORK/volume.qcow2,format=qcow2"
      -device "virtio-blk-pci,drive=volume,serial=keel-vm,addr=0x11")
  fi
  STARTS=$((STARTS + 1))
  SERIAL=$WORK/serial-$STARTS.log
  qemu-system-x86_64 \
    -machine q35,accel=kvm -cpu host -smp "$CPUS" -m "$mem" \
    -nographic -serial "file:$SERIAL" -display none \
    -drive "if=virtio,file=$WORK/disk.qcow2,format=qcow2" \
    -drive "if=virtio,file=$WORK/seed.img,format=raw,readonly=on" \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
    -device "virtio-net-pci,netdev=n0,mac=$CARD,addr=0x10" \
    "${volume[@]}" \
    -pidfile "$PIDFILE" &
  QEMU=$!
}
may_go_down() {
  local held
  inside systemd-inhibit --list --no-pager </dev/null >>"$STAND_LOG" 2>&1 || return 1
  held=$(inside busctl get-property org.freedesktop.login1 /org/freedesktop/login1 \
    org.freedesktop.login1.Manager BlockInhibited </dev/null 2>>"$STAND_LOG") || return 1
  log "held against: $held"
  [[ $held != *shutdown* ]]
}
power_off() {
  local deadline
  eventually 600 may_go_down
  deadline=$((SECONDS + BOOT_WAIT))
  inside systemctl poweroff </dev/null || true
  while kill -0 "$QEMU" 2>/dev/null; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 2
  done
  wait "$QEMU" || true
}
in_reach() { answers_ssh "$SSH_PORT" 5 "$QEMU"; }
restarts() { eventually 600 may_go_down && reboot_machine "$SSH_PORT" 5; }

send_the_archive() {
  tar -C "$STAND_KEEL" -cf - keel deploy -C deploy config-sample.yaml | zstd -q -T0 \
    | inside 'cat >/root/stand/keel.tar.zst'
  inside 'mkdir /root/stand/alone && cat >/root/stand/alone/install.sh' \
    <"$STAND_KEEL/deploy/install.sh"
}
send() {
  inside 'rm -rf /root/stand && mkdir -p /root/stand/bin'
  tar -C "$PWD" -cf - . | inside 'tar -C /root/stand -xf -'
  tar -C ../containers-stand -cf - lib.sh | inside 'tar -C /root/stand -xf -'
  tar -C ../../products/vm/crates/vm-images -cf - catalog.json | inside 'tar -C /root/stand -xf -'
  case "$scenario" in
    install) send_the_archive ;;
    upgrade)
      tar -C "$STAND_KEEL" -cf - keel deploy | inside 'tar -C /root/stand/bin -xf -'
      inside 'mkdir -p /root/stand/upgrade'
      tar -C "$STAND_UPGRADE" -cf - . | inside 'tar -C /root/stand/upgrade --no-same-owner -xf -'
      ;;
    *) tar -C "$STAND_KEEL" -cf - keel deploy | inside 'tar -C /root/stand/bin -xf -' ;;
  esac
}
send_the_guest() {
  inside 'cat >/root/stand/guest.qcow2' <"$CACHE/$IMAGE"
  inside 'cat >/root/stand/guest-seed.img' <"$WORK/guest-seed.img"
}
phase() {
  say "=== $*"
  inside "bash /root/stand/inside.sh $*" </dev/null 2>&1 | tee -a "$OUT/transcript.log"
}

setup() {
  local began
  phase setup
  check T0 "the server after a reboot" "in reach" "out of reach" restarts
  phase setup_rebooted
  power_off
  power_on without-volume
  began=$SECONDS
  check W1 "a server that has lost the disk of fstab" "it starts, SSH answers" \
    "it does not start" in_reach
  note W1 "the start without the disk" "SSH answered after $((SECONDS - began)) seconds" \
    | tee -a "$OUT/transcript.log"
  phase volume_gone
  power_off
  power_on
  check V0 "the server with the disk back" "in reach" "out of reach" in_reach
  phase volume_back
}
install() {
  local status=0
  phase install
  browser || status=$?
  phase before_reboot
  check R3 "the server after a reboot" "in reach" "out of reach" restarts
  phase after_reboot
  return "$status"
}
neighbour() {
  send_the_guest
  phase neighbour
  check J0 "the server after a reboot" "in reach" "out of reach" restarts
  phase neighbour_rebooted
}
machine() {
  phase machine
  check R3 "the server after a reboot" "in reach" "out of reach" restarts
  phase machine_rebooted
}
panel_step() {
  local tunnel status=0
  mkdir -p "$OUT/screens"
  ssh -i "$KEY" -p "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR -o ExitOnForwardFailure=yes -o ServerAliveInterval=10 -N \
    -L "127.0.0.1:$PANEL_PORT:127.0.0.1:$PANEL_PORT" root@127.0.0.1 &
  tunnel=$!
  if eventually 60 panel_answers; then
    STAND_KEY=$KEY STAND_SSH_PORT=$SSH_PORT STAND_PANEL_PORT=$PANEL_PORT STAND_PASSWORD=$PASSWORD \
      STAND_SCREENS=$OUT/screens node ../vm-release-check/panel.mjs "$1" 2>&1 \
      | tee -a "$OUT/transcript.log" || status=$?
  else
    say "the panel does not answer through the forwarded port"
    status=1
  fi
  kill "$tunnel" || true
  wait "$tunnel" 2>/dev/null || true
  return "$status"
}
upgrade() {
  PASSWORD=$(openssl rand -hex 16)
  phase upgrade_before
  panel_step setup || true
  phase upgrade_update
  phase upgrade_after
  panel_step updated || true
  check R0 "the updated server after a reboot" "in reach" "out of reach" restarts
  phase upgrade_rebooted
  phase upgrade_rollback
  phase upgrade_enable
  panel_step enabled || true
  phase upgrade_machine
  check R3 "the server after a reboot" "in reach" "out of reach" restarts
  phase machine_rebooted
  panel_step machines || true
  phase upgrade_back
}
panel_answers() {
  curl -ks -o /dev/null "https://127.0.0.1:$PANEL_PORT/readyz"
}
browser() {
  local tunnel status=0
  mkdir -p "$OUT/screens"
  ssh -i "$KEY" -p "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR -o ExitOnForwardFailure=yes -o ServerAliveInterval=10 -N \
    -L "127.0.0.1:$PANEL_PORT:127.0.0.1:$PANEL_PORT" root@127.0.0.1 &
  tunnel=$!
  if eventually 60 panel_answers; then
    STAND_KEY=$KEY STAND_SSH_PORT=$SSH_PORT STAND_PANEL_PORT=$PANEL_PORT \
      STAND_SCREENS=$OUT/screens node browser.mjs 2>&1 | tee -a "$OUT/transcript.log" || status=$?
  else
    say "the panel does not answer through the forwarded port"
    status=1
  fi
  kill "$tunnel" || true
  return "$status"
}
settings_are_in() { inside test -e /root/stand/out/applied </dev/null 2>/dev/null; }
bridge() {
  phase bridge "$1"
  restarts
  phase advice
  phase apply
  if [ "$1" = ifupdown ]; then
    eventually 120 settings_are_in
    check L0 "the server after the lines and the restart they ask for" "in reach" \
      "out of reach, its console is in the log" restarts
  else
    check L0 "the server after the lines and the command they name" "in reach" \
      "out of reach, its console is in the log" eventually 180 settings_are_in
  fi
  phase bridged
  check M0 "the server after a reboot" "in reach" "out of reach, its console is in the log" restarts
  phase bridge_rebooted
}
run_scenario() {
  power_on
  in_reach || { tail -n 60 "$SERIAL"; die "the machine did not answer over SSH within ${BOOT_WAIT}s"; }
  send
  case "$scenario" in
    install) install ;;
    setup) setup ;;
    neighbour) neighbour ;;
    bridge|bridge-static) bridge netplan ;;
    bridge-ifupdown) bridge ifupdown ;;
    machine) machine ;;
    upgrade) upgrade ;;
  esac
}

collect() {
  inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf - || say "the logs stay in the machine"
  local file
  for file in "$WORK"/serial-*.log; do
    grep -avE 'ssh-(ed25519|rsa|dss)|ecdsa-|SHA256:|SSH HOST KEY' "$file" >"$OUT/logs/${file##*/}" || true
  done
}
not_reached() {
  local id
  for id in $wanted; do
    grep -qE "^(ok|FAIL|note) $id " "$OUT/results.txt" \
      || printf 'FAIL %s this check — not proven: it was not reached\n' "$id" >>"$OUT/results.txt"
  done
}
has_no_secrets() {
  ! grep -raEl 'BEGIN [A-Z ]*PRIVATE KEY|setup\?key=[^*]' "$OUT"
}

make_key
make_disks
run_scenario &
status=0
wait "$!" || status=$?
collect
grep -E '^(ok|FAIL|note) ' "$OUT/transcript.log" >"$OUT/results.txt" || true
not_reached
if ! has_no_secrets; then
  rm -rf "$OUT"
  die "a key is among the logs, so nothing of them is kept"
fi
render_results "Machines stand: $scenario" "Broken or not proven"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS check(s) of $scenario broke or were not proven"
[ "$status" -eq 0 ] || die "the scenario $scenario ended with $status before its end"
say "the stand finished for $scenario; results in $OUT"
