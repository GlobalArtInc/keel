#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=debian-13-genericcloud-amd64.qcow2
BASE_URL=${STAND_BASE_URL:-https://cloud.debian.org/images/cloud/trixie/latest}
CACHE=${STAND_CACHE:-$PWD/.cache}
SSH_PORT=${STAND_SSH_PORT:-2222}
DISK=${STAND_DISK:-24G}
MEM=${STAND_MEM:-4096}
CPUS=${STAND_CPUS:-2}
BOOT_WAIT=${STAND_BOOT_WAIT:-300}
STEPS=16

usage() {
  cat <<EOF
usage: hack/mariadb-stand/run.sh [--fetch]

Installs and removes MariaDB through the host agent on a live throwaway machine.
It boots a Debian 13 cloud image ($IMAGE, verified against SHA512SUMS
and cached under $CACHE) inside QEMU with KVM, $CPUS cores and $MEM MiB,
reachable only over a one-time SSH key created for this run and forwarded to
127.0.0.1:$SSH_PORT, copies this directory in and runs inside.sh there.
--fetch only brings the image into the cache.

\$STAND_PAYLOAD is a directory with keel, host-agent-tests (the test binary of
keel-host-agent), agent.yaml and keel-privileged.service.

Output goes to \$STAND_OUT (default a temporary directory): results.md for the
step summary and logs/ for the artifact. The exit is not 0 unless all $STEPS
steps reported ok.
EOF
}

say() { printf '%s\n' "$*"; }
die() { printf 'run.sh: %s\n' "$1" >&2; exit 1; }

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) ;;
  '')
    for file in keel host-agent-tests agent.yaml keel-privileged.service; do
      [ -f "${STAND_PAYLOAD:-}/$file" ] || die "\$STAND_PAYLOAD has no $file"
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
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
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

run_inside() {
  local reached=0
  tar -C "$PWD" -cf - . | inside 'mkdir -p /root/stand/bin && tar -C /root/stand -xf -'
  tar -C "$STAND_PAYLOAD" -cf - keel host-agent-tests agent.yaml keel-privileged.service \
    | inside 'tar -C /root/stand/bin -xf -'
  inside 'bash /root/stand/inside.sh' </dev/null 2>&1 | tee "$OUT/transcript.log" || reached=1
  inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -
  return "$reached"
}

render() {
  local results=$OUT/results.txt md=$OUT/results.md number failed=0
  [ -f "$results" ] || die "the machine produced no results"
  {
    printf '# MariaDB stand\n\n'
    printf '```\n'
    cat "$results"
    printf '```\n'
  } >"$md"
  cat "$md"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    cat "$md" >>"$GITHUB_STEP_SUMMARY"
  fi
  for ((number = 1; number <= STEPS; number++)); do
    if ! grep -qE "^ok $number " "$results"; then
      printf 'run.sh: the step %s is not ok\n' "$number" >&2
      failed=1
    fi
  done
  return "$failed"
}

if [ "${1:-}" = --fetch ]; then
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
reached=0
run_inside || reached=1
if [ "$reached" -ne 0 ]; then
  tail -n 80 "$OUT"/logs/*.log || true
fi
render || die "not every step is ok; the logs are in $OUT"
[ "$reached" -eq 0 ] || die "inside.sh did not reach its end"
say "the stand finished; results in $OUT"
