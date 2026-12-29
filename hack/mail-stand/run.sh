#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
MEM=${STAND_MEM:-2048}
ROOT=../..
SIGNER=products/panel/src/setup/mail/signer
UNIT=deploy/systemd/keel-mail-filter.service
FILES=("$SIGNER/rspamd.conf" "$SIGNER/sign.lua" "$SIGNER/keel-panel-origin" "$SIGNER/master.cf"
  "$UNIT")

usage() {
  cat <<EOF
usage: hack/mail-stand/run.sh [--fetch]

Boots a clean Debian 13 cloud image in QEMU as the containers stand does and proves the files
that sign the mail of the programs of a server: $SIGNER and
$UNIT. Nothing of keel is built: inside.sh applies the files
to Postfix and rspamd of Debian, and says which letters are signed, that every letter arrives
whatever happens to the signer, and who may reach its socket and keys.

Output goes to \$STAND_OUT: results.md and logs/. --fetch only downloads and verifies the image.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
  '') ;;
  *) usage >&2; exit 2 ;;
esac
for file in "${FILES[@]}"; do
  [ -f "$ROOT/$file" ] || die "$file is missing"
done

OUT=${STAND_OUT:-$(mktemp -d)}
WORK=$(mktemp -d)
KEY=$WORK/id_ed25519
SEED=$WORK/seed.img
SERIAL=$WORK/serial.log
PIDFILE=$WORK/qemu.pid
mkdir -p "$OUT" "$CACHE"

cleanup() {
  stop_machine "$PIDFILE"
  rm -rf "$WORK"
}
trap cleanup EXIT

inside() { machine_ssh "$SSH_PORT" "$@"; }

copy_stand() {
  local kit=$WORK/kit
  mkdir -p "$kit"
  cp inside.sh ../containers-stand/lib.sh "$ROOT/$UNIT" "$kit/"
  cp -r "$ROOT/$SIGNER" "$kit/signer"
  tar -C "$kit" -cf - . | inside 'mkdir -p /root/stand && tar -C /root/stand --no-same-owner -xf -'
}

require_virtualisation
fetch_image
make_key
make_seed stand "$SEED"
boot_machine "$WORK/disk.qcow2" "$SEED" "$SERIAL" "$PIDFILE" "$MEM" \
  -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
  -device virtio-net-pci,netdev=n0
answers_ssh "$SSH_PORT" 5 "$!" || {
  serial_tail "$SERIAL"
  die "the machine did not answer over SSH within ${BOOT_WAIT}s"
}
copy_stand

finished=1
inside 'bash /root/stand/inside.sh' </dev/null 2>&1 | tee "$OUT/transcript.log" || finished=
inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -
if [ -z "$finished" ]; then
  tail -n 80 "$OUT/logs/mail.log" || true
  printf 'FAIL E0 harness — inside.sh did not reach its end; see the logs\n' >>"$OUT/results.txt"
fi
render_results "Mail stand" "What broke"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS check(s) failed"
say "the stand finished; results in $OUT"
