#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
MEM=${STAND_MEM:-4096}

usage() {
  cat <<EOF
usage: hack/guard-stand/guesses.sh [--fetch]

Boots a clean Debian 13 cloud image in QEMU with KVM, installs keel with the product panel and
fail2ban of Debian on it, and guesses passwords of sshd, postfix, dovecot and vsftpd from another
network namespace, over IPv4 and IPv6. It says for every service whether fail2ban sees the refusals
as the service writes them, whether it calls the action file it is given with the address of the
guesser, and whether a crafted login name makes it call that file with the address of somebody else.
See guesses-server.sh.

It needs \$STAND_KEEL, a directory with the binary keel, built with the products panel and guard, and
the directory deploy. Output goes to \$STAND_OUT: results.md and logs/. --fetch only downloads and
verifies the image.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
  '') ;;
  *) usage >&2; exit 2 ;;
esac
for file in keel deploy/install.sh deploy/agent.yaml; do
  [ -f "${STAND_KEEL:-}/$file" ] || die "\$STAND_KEEL has no $file"
done

OUT=${STAND_OUT:-$(mktemp -d)}
WORK=$(mktemp -d)
KEY=$WORK/id_ed25519
mkdir -p "$OUT"

# shellcheck disable=SC2329
clean() {
  stop_machine "$WORK/qemu.pid"
  rm -rf "$WORK"
}
trap clean EXIT

inside() { machine_ssh "$SSH_PORT" "$@"; }

require_virtualisation
fetch_image
make_key
make_seed stand "$WORK/seed.img"
boot_machine "$WORK/disk.qcow2" "$WORK/seed.img" "$WORK/serial.log" "$WORK/qemu.pid" "$MEM" \
  -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
  -device virtio-net-pci,netdev=n0
answers_ssh "$SSH_PORT" 5 "$!" || {
  serial_tail "$WORK/serial.log"
  die "the machine did not answer over SSH within ${BOOT_WAIT}s"
}

tar -cf - guesses-server.sh guess.py -C ../containers-stand lib.sh \
  | inside 'mkdir -p /root/stand/bin && tar -C /root/stand --no-same-owner -xf -'
tar -C "$STAND_KEEL" -cf - keel deploy | inside 'tar -C /root/stand/bin --no-same-owner -xf -'

finished=1
inside 'timeout 3000 bash /root/stand/guesses-server.sh' </dev/null 2>&1 \
  | tee "$OUT/transcript.log" || finished=
inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -
if [ -z "$finished" ]; then
  tail -n 80 "$OUT/logs/stand.log" || true
  printf 'FAIL E0 harness — guesses-server.sh did not reach its end; see the logs\n' \
    >>"$OUT/results.txt"
fi
render_results "Guard stand: guessed passwords" "What broke"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS check(s) failed"
say "the stand finished; results in $OUT"
