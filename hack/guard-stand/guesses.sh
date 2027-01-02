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
fail2ban of Debian on it, turns the protection from guessing on and guesses passwords of sshd, postfix,
dovecot and vsftpd from another network namespace, over IPv4 and IPv6. It says for every service after how
many refused guesses the address is blocked and what the block closes; that the allowlist, the server itself
and somebody named in a crafted login or a forged line are never blocked; that the allowlist and the blocks
come back after nft flush ruleset and after a reboot; and that turning off and uninstall.sh leave nothing.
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

tar -cf - guesses-server.sh guess.py ask.py -C ../containers-stand lib.sh \
  | inside 'mkdir -p /root/stand/bin && tar -C /root/stand --no-same-owner -xf -'
tar -C "$STAND_KEEL" -cf - keel deploy | inside 'tar -C /root/stand/bin --no-same-owner -xf -'

part() {
  inside "timeout 3000 bash /root/stand/guesses-server.sh $1" </dev/null 2>&1 \
    | tee -a "$OUT/transcript.log" && return
  printf 'FAIL E0 harness — guesses-server.sh %s did not reach its end; see the logs\n' "$1" >>"$WORK/broken"
}
part before
if reboot_machine "$SSH_PORT" 2; then
  part after
else
  printf 'FAIL E0 harness — the machine did not come back after the reboot\n' >>"$WORK/broken"
fi
inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -
if [ -e "$WORK/broken" ]; then
  tail -n 80 "$OUT"/logs/stand-*.log || true
  cat "$WORK/broken" >>"$OUT/results.txt"
fi
render_results "Guard stand: guessed passwords" "What broke"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS check(s) failed"
say "the stand finished; results in $OUT"
