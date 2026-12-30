#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh

ENGINES="podman docker-deb docker-29 both"
SSH_PORT=${STAND_SSH_PORT:-2222}
OUTER_PORT=${STAND_OUTER_PORT:-2280}
SITE_PORT=18080
MEM=${STAND_MEM:-4096}
PROFILE=../../products/containers/crates/containers-agent/src/containers-default.profile
KEEL_FILES=(keel reboot agent.yaml uninstall.sh keel-privileged.service)
TURN_ON_FILES=(keel deploy/install.sh deploy/uninstall.sh deploy/agent.yaml
  deploy/config-sample.yaml deploy/systemd/keel.service)

usage() {
  cat <<EOF
usage: hack/containers-stand/run.sh <engine>
       hack/containers-stand/run.sh <setup-podman|setup-podman-bind|setup-docker>
       hack/containers-stand/run.sh <turn-on-clean|turn-on-docker|turn-on-open-podman>

  engine is one of: $ENGINES

Learns, on a live throwaway machine, the facts the container agent is designed
around: whether the separation of containers from the server holds and whether
Podman behaves as planned. It boots a Debian 13 cloud image
($IMAGE, verified against SHA512SUMS and cached under
$CACHE) inside QEMU with KVM, $CPUS cores and $MEM MiB, reachable only over a
one-time SSH key created for this run and forwarded to 127.0.0.1:$SSH_PORT. It
copies this directory in, installs the named engine, runs every file under
checks/ as root, and collects their logs and inspect snapshots. The AppArmor profile Keel
loads for Podman goes along, and check 35 compares it with the one of Podman.

setup-podman, setup-podman-bind (the same beside BIND of Debian) and setup-docker
run only the checks of checks/ that need keel itself, 80, 85 and 90. They need \$STAND_KEEL, a
directory with the binaries keel and reboot, agent.yaml, uninstall.sh and
keel-privileged.service, prepare the machine with keel containers setup, make
containers, open terminals in them, reboot the machine and look at what came up: see
reboot.sh. 127.0.0.1:$OUTER_PORT is forwarded to the port of a container, and QEMU makes
it come from 10.0.2.2: the address of the panel at first, a stranger after the panel has
moved to another address.

turn-on-clean, turn-on-docker and turn-on-open-podman turn the product containers on from
the panel: see turn-on.sh. They need \$STAND_KEEL with the binary keel, built with the
products containers and demo, and the directory deploy. turn-on-clean reboots the machine.

Each check prints result lines

  ok|FAIL|note <number> <what> — <fact>

and writes its raw facts to its own log. A FAIL is a broken protection promise
and turns the job red. A note is an expected observation that is not a promise,
for instance "the escape chain reproduces on Docker without userns-remap".

Output goes to \$STAND_OUT (default a temporary directory): results.md for the
step summary, logs/ and inspect/ for the artifact. Nothing outside the
throwaway machine is touched; the stand protects Keel's own product.
EOF
}

engine=${1:-}
case "$engine" in
  -h|--help) usage; exit 0 ;;
  --fetch) ;;
  podman|docker-deb|docker-29|both) ;;
  setup-podman|setup-podman-bind|setup-docker)
    for file in "${KEEL_FILES[@]}"; do
      [ -f "${STAND_KEEL:-}/$file" ] || die "\$STAND_KEEL has no $file"
    done
    ;;
  turn-on-clean|turn-on-docker|turn-on-open-podman)
    for file in "${TURN_ON_FILES[@]}"; do
      [ -f "${STAND_KEEL:-}/$file" ] || die "\$STAND_KEEL has no $file"
    done
    ;;
  *) usage >&2; exit 2 ;;
esac

OUT=${STAND_OUT:-$(mktemp -d)}
WORK=$(mktemp -d)
KEY=$WORK/id_ed25519
SEED=$WORK/seed.img
OVERLAY=$WORK/disk.qcow2
SERIAL=$WORK/serial.log
PIDFILE=$WORK/qemu.pid
mkdir -p "$OUT" "$CACHE"

cleanup() {
  stop_machine "$PIDFILE"
  rm -rf "$WORK"
}
trap cleanup EXIT

boot() {
  boot_machine "$OVERLAY" "$SEED" "$SERIAL" "$PIDFILE" "$MEM" \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22,hostfwd=tcp:127.0.0.1:$OUTER_PORT-:$SITE_PORT" \
    -device virtio-net-pci,netdev=n0
}

wait_ssh() {
  if answers_ssh "$SSH_PORT" 5; then
    say "the machine answers over SSH"
    return 0
  fi
  say "---- serial log tail ----"
  serial_tail "$SERIAL"
  die "the machine did not answer over SSH within ${BOOT_WAIT}s"
}

inside() { machine_ssh "$SSH_PORT" "$@"; }

reboot_inside() {
  if reboot_machine "$SSH_PORT" 5; then
    say "the machine is back after the reboot"
    return 0
  fi
  serial_tail "$SERIAL"
  die "the machine is not back within ${BOOT_WAIT}s after the reboot"
}

send_profile() {
  if [ -f "$PROFILE" ]; then
    inside "cat >/root/stand/${PROFILE##*/}" <"$PROFILE"
  fi
}

phase_inside() {
  inside "bash /root/stand/reboot.sh $1 ${engine#setup-}" </dev/null 2>&1 \
    | tee -a "$OUT/transcript.log"
}

terminal_inside() {
  inside "set -o pipefail; cd /root/stand && STAND_LOG=\$PWD/out/logs/terminal.log \
    bash checks/80-terminal.sh ${engine#setup-} | tee -a out/results.txt" </dev/null 2>&1 \
    | tee -a "$OUT/transcript.log"
}

outside_answers() {
  local said
  said=$(timeout 5 bash -c "exec 3<>/dev/tcp/127.0.0.1/$OUTER_PORT && head -n 1 <&3") || true
  [ "$said" = answers ]
}

outside_is_closed() { ! outside_answers; }

from_outside() (
  mkdir -p "$OUT/logs"
  export STAND_LOG=$OUT/logs/outside.log
  verdict C6 "$@" | tee -a "$WORK/outside.txt" "$OUT/transcript.log"
)

after_reboot() {
  phase_inside after || return 1
  from_outside "the port from another machine with the address of the panel" \
    "open" "closed" outside_answers || return 1
  phase_inside stranger || return 1
  from_outside "the port from another machine that is not the panel" \
    "closed" "open" outside_is_closed || return 1
  phase_inside leave
}

run_setup() {
  local failed=0
  tar -C "$PWD" -cf - . | inside \
    'rm -rf /root/stand && mkdir -p /root/stand/bin && tar -C /root/stand -xf -'
  tar -C "$STAND_KEEL" -cf - "${KEEL_FILES[@]}" | inside 'tar -C /root/stand/bin -xf -'
  send_profile
  { phase_inside before && terminal_inside; } || failed=1
  if [ "$failed" -eq 0 ]; then
    reboot_inside
    after_reboot || failed=1
  fi
  inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -
  if [ -f "$WORK/outside.txt" ]; then
    cat "$WORK/outside.txt" >>"$OUT/results.txt"
  fi
  if [ "$failed" -ne 0 ]; then
    tail -n 60 "$OUT"/logs/*.log || true
    die "the check of the setup did not reach its end"
  fi
}

turn_on_inside() {
  inside "bash /root/stand/turn-on.sh $1 ${engine#turn-on-}" </dev/null 2>&1 \
    | tee -a "$OUT/transcript.log"
}

run_turn_on() {
  local broke=
  tar -C "$PWD" -cf - . | inside \
    'rm -rf /root/stand && mkdir -p /root/stand/bin && tar -C /root/stand -xf -'
  tar -C "$STAND_KEEL" -cf - keel deploy | inside 'tar -C /root/stand/bin -xf -'
  if ! turn_on_inside before; then
    broke=before
  elif [ "$engine" = turn-on-clean ]; then
    reboot_inside
    turn_on_inside after || broke=after
  fi
  inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -
  if [ -n "$broke" ]; then
    tail -n 60 "$OUT"/logs/*.log || true
    printf 'FAIL E0 harness — the phase %s did not reach its end; see the logs\n' "$broke" \
      >>"$OUT/results.txt"
  fi
}

run_inside() {
  tar -C "$PWD" -cf - . | inside \
    'rm -rf /root/stand && mkdir -p /root/stand && tar -C /root/stand -xf -'
  send_profile
  inside "bash /root/stand/inside.sh $engine" 2>&1 | tee "$OUT/transcript.log"
  inside 'tar -C /root/stand/out -cf - .' | tar -C "$OUT" -xf -
}

render() {
  render_results "Containers stand: $engine" "Broken promises"
  [ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS protection promise(s) broke on $engine"
}

if [ "$engine" = --fetch ]; then
  fetch_image
  say "the image is cached under $CACHE"
  exit 0
fi

require_virtualisation

fetch_image
make_key
make_seed stand "$SEED"
boot
wait_ssh
case "$engine" in
  setup-*) run_setup ;;
  turn-on-*) run_turn_on ;;
  *) run_inside ;;
esac
render
say "the stand finished for $engine; results in $OUT"
