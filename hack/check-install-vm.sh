#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=debian-13-genericcloud-amd64.qcow2
BASE_URL=https://cloud.debian.org/images/cloud/trixie/latest
CACHE=${CHECK_CACHE:-$PWD/.cache}
OUT=${CHECK_OUT:-$(mktemp -d)}
SSH_PORT=2222
DISK=24G
MEM=4096
CPUS=4
BOOT_WAIT=300

say() { printf '%s\n' "$*"; }
die() { printf 'check-install-vm.sh: %s\n' "$1" >&2; exit 1; }

job=${1:-}
case $job in
  fresh) args=(fresh "${TARGET:?}") ;;
  update) args=(update "${FROM:?}" "${TARGET:?}") ;;
  *) die "usage: hack/check-install-vm.sh fresh|update, with TARGET and FROM set" ;;
esac
for version in "${args[@]:1}"; do
  [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "not a version: $version"
done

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
  ssh-keygen -q -t ed25519 -N '' -C check -f "$KEY"
  local pub
  pub=$(cat "$KEY.pub")
  cat >"$WORK/user-data" <<SEED_DATA
#cloud-config
disable_root: false
ssh_pwauth: false
users:
  - name: root
    ssh_authorized_keys:
      - $pub
SEED_DATA
  printf 'instance-id: check\nlocal-hostname: check\n' >"$WORK/meta-data"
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

inside() { ssh "${SSH_OPTS[@]}" root@127.0.0.1 "$@"; }

wait_ssh() {
  local deadline=$((SECONDS + BOOT_WAIT))
  while [ "$SECONDS" -lt "$deadline" ]; do
    if inside true 2>/dev/null </dev/null; then
      say "the machine answers over SSH"
      return 0
    fi
    sleep 5
  done
  say "---- serial log tail ----"
  tail -n 60 "$SERIAL" || true
  die "the machine did not answer over SSH within ${BOOT_WAIT}s"
}

command -v qemu-system-x86_64 >/dev/null || die "qemu-system-x86_64 is missing"
command -v cloud-localds >/dev/null || die "cloud-localds is missing (cloud-image-utils)"
[ -e /dev/kvm ] || die "/dev/kvm is missing; this runner has no nested virtualisation"

fetch_image
make_seed
boot
wait_ssh
inside 'cloud-init status --wait' </dev/null >/dev/null 2>&1 || true
tar -cf - check-install-inside.sh panel-vm.sh | inside 'rm -rf /root/check && mkdir -p /root/check && tar -C /root/check -xf -'

status=0
inside "bash /root/check/check-install-inside.sh ${args[*]}" </dev/null 2>&1 | tee "$OUT/transcript.log" || status=1
if [ "$status" -ne 0 ]; then
  inside "journalctl -u 'keel*' --no-pager" </dev/null 2>&1 \
    | sed -E 's/(kok|kat)_[0-9a-zA-Z]+/\1_hidden/g' >"$OUT/journal.log" || say "the journal could not be read"
  die "the check failed; see $OUT"
fi
