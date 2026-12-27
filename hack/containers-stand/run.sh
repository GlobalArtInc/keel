#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

ENGINES="podman docker-deb docker-29 both"
IMAGE=debian-13-genericcloud-amd64.qcow2
BASE_URL=${STAND_BASE_URL:-https://cloud.debian.org/images/cloud/trixie/latest}
CACHE=${STAND_CACHE:-$PWD/.cache}
SSH_PORT=${STAND_SSH_PORT:-2222}
OUTER_PORT=${STAND_OUTER_PORT:-2280}
SITE_PORT=18080
DISK=${STAND_DISK:-24G}
MEM=${STAND_MEM:-4096}
CPUS=${STAND_CPUS:-2}
BOOT_WAIT=${STAND_BOOT_WAIT:-300}
KEEL_FILES=(keel reboot agent.yaml uninstall.sh keel-privileged.service)

usage() {
  cat <<EOF
usage: hack/containers-stand/run.sh <engine>
       hack/containers-stand/run.sh <setup-podman|setup-podman-bind|setup-docker>

  engine is one of: $ENGINES

Learns, on a live throwaway machine, the facts the container agent is designed
around: whether the separation of containers from the server holds and whether
Podman behaves as planned. It boots a Debian 13 cloud image
($IMAGE, verified against SHA512SUMS and cached under
$CACHE) inside QEMU with KVM, $CPUS cores and $MEM MiB, reachable only over a
one-time SSH key created for this run and forwarded to 127.0.0.1:$SSH_PORT. It
copies this directory in, installs the named engine, runs every file under
checks/ as root, and collects their logs and inspect snapshots.

setup-podman, setup-podman-bind (the same beside BIND of Debian) and setup-docker
run only the check of checks/ that opens terminals, 80. They need \$STAND_KEEL, a
directory with the binaries keel and reboot, agent.yaml, uninstall.sh and
keel-privileged.service, prepare the machine with keel containers setup, make
containers, open terminals in them, reboot the machine and look at what came up: see
reboot.sh. 127.0.0.1:$OUTER_PORT is forwarded to the port of a container, and QEMU makes
it come from 10.0.2.2: the address of the panel at first, a stranger after the panel has
moved to another address.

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

say() { printf '%s\n' "$*"; }
die() { printf 'run.sh: %s\n' "$1" >&2; exit 1; }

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

SSH_OPTS=(-i "$KEY" -p "$SSH_PORT"
  -o StrictHostKeyChecking=no
  -o UserKnownHostsFile=/dev/null
  -o LogLevel=ERROR
  -o ConnectTimeout=10)

cleanup() {
  if [ -f "$PIDFILE" ]; then
    local pid
    pid=$(cat "$PIDFILE" 2>/dev/null || true)
    [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

fetch_image() {
  local sums=$CACHE/SHA512SUMS
  if [ ! -f "$CACHE/$IMAGE" ] || [ ! -f "$sums" ]; then
    say "fetching $IMAGE and SHA512SUMS"
    curl -fsSL -o "$sums" "$BASE_URL/SHA512SUMS"
    curl -fsSL -o "$CACHE/$IMAGE" "$BASE_URL/$IMAGE"
  fi
  say "verifying $IMAGE against SHA512SUMS"
  ( cd "$CACHE" && grep "  $IMAGE\$" SHA512SUMS | sha512sum -c - ) \
    || die "checksum of $IMAGE does not match SHA512SUMS"
}

make_seed() {
  ssh-keygen -q -t ed25519 -N '' -C stand -f "$KEY"
  local pub
  pub=$(cat "$KEY.pub")
  cat >"$WORK/user-data" <<EOF
#cloud-config
disable_root: false
ssh_pwauth: false
users:
  - name: root
    ssh_authorized_keys:
      - $pub
EOF
  printf 'instance-id: stand\nlocal-hostname: stand\n' >"$WORK/meta-data"
  cloud-localds "$SEED" "$WORK/user-data" "$WORK/meta-data"
}

boot() {
  qemu-img create -q -f qcow2 -b "$CACHE/$IMAGE" -F qcow2 "$OVERLAY" "$DISK"
  qemu-system-x86_64 \
    -machine q35,accel=kvm -cpu host -smp "$CPUS" -m "$MEM" \
    -nographic -serial "file:$SERIAL" -display none \
    -drive "if=virtio,file=$OVERLAY,format=qcow2" \
    -drive "if=virtio,file=$SEED,format=raw" \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22,hostfwd=tcp:127.0.0.1:$OUTER_PORT-:$SITE_PORT" \
    -device virtio-net-pci,netdev=n0 \
    -pidfile "$PIDFILE" &
}

wait_ssh() {
  local deadline=$((SECONDS + BOOT_WAIT))
  while [ "$SECONDS" -lt "$deadline" ]; do
    if ssh "${SSH_OPTS[@]}" root@127.0.0.1 true 2>/dev/null; then
      say "the machine answers over SSH"
      return 0
    fi
    sleep 5
  done
  say "---- serial log tail ----"
  tail -n 60 "$SERIAL" || true
  die "the machine did not answer over SSH within ${BOOT_WAIT}s"
}

inside() { ssh "${SSH_OPTS[@]}" root@127.0.0.1 "$@"; }

boot_id() { inside cat /proc/sys/kernel/random/boot_id 2>/dev/null </dev/null; }

reboot_inside() {
  local earlier found deadline
  earlier=$(boot_id)
  inside systemctl reboot </dev/null || true
  deadline=$((SECONDS + BOOT_WAIT))
  while [ "$SECONDS" -lt "$deadline" ]; do
    sleep 5
    found=$(boot_id) || continue
    if [ -n "$found" ] && [ "$found" != "$earlier" ]; then
      say "the machine is back after the reboot"
      return 0
    fi
  done
  tail -n 60 "$SERIAL" || true
  die "the machine is not back within ${BOOT_WAIT}s after the reboot"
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
  # shellcheck source=hack/containers-stand/lib.sh
  . lib.sh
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

run_inside() {
  tar -C "$PWD" -cf - . | ssh "${SSH_OPTS[@]}" root@127.0.0.1 \
    'rm -rf /root/stand && mkdir -p /root/stand && tar -C /root/stand -xf -'
  ssh "${SSH_OPTS[@]}" root@127.0.0.1 \
    "bash /root/stand/inside.sh $engine" 2>&1 | tee "$OUT/transcript.log"
  ssh "${SSH_OPTS[@]}" root@127.0.0.1 \
    'tar -C /root/stand/out -cf - .' | tar -C "$OUT" -xf -
}

render() {
  local results=$OUT/results.txt md=$OUT/results.md
  [ -f "$results" ] || die "the machine produced no results"
  local total ok note failc
  total=$(grep -cE '^(ok|FAIL|note) ' "$results" || true)
  ok=$(grep -cE '^ok ' "$results" || true)
  note=$(grep -cE '^note ' "$results" || true)
  failc=$(grep -cE '^FAIL ' "$results" || true)
  {
    printf '# Containers stand: %s\n\n' "$engine"
    printf '%s results — %s ok, %s note, **%s FAIL**\n\n' \
      "$total" "$ok" "$note" "$failc"
    printf '| status | number | what | fact |\n|---|---|---|---|\n'
    sed -E 's/^(ok|FAIL|note) ([^ ]+) (.*) — (.*)$/| \1 | \2 | \3 | \4 |/' "$results"
    printf '\n'
    if [ "$failc" -gt 0 ]; then
      printf '## Broken promises\n\n'
      grep -E '^FAIL ' "$results" | sed -E 's/^/- /'
    fi
  } >"$md"
  cat "$md"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    cat "$md" >>"$GITHUB_STEP_SUMMARY"
  fi
  [ "$failc" -eq 0 ] || die "$failc protection promise(s) broke on $engine"
}

if [ "$engine" = --fetch ]; then
  fetch_image
  say "the image is cached under $CACHE"
  exit 0
fi

command -v qemu-system-x86_64 >/dev/null || die "qemu-system-x86_64 is missing"
command -v cloud-localds >/dev/null || die "cloud-localds is missing (cloud-image-utils)"
[ -e /dev/kvm ] || die "/dev/kvm is missing; this runner has no nested virtualisation"

fetch_image
make_seed
boot
wait_ssh
case "$engine" in
  setup-*) run_setup ;;
  *) run_inside ;;
esac
render
say "the stand finished for $engine; results in $OUT"
