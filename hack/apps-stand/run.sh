#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
MEM=${STAND_MEM:-6144}
DISK=${STAND_DISK:-32G}
CATALOG=../../products/containers/crates/containers-apps/catalog
KEEL_FILES=(keel deploy/install.sh deploy/uninstall.sh deploy/agent.yaml
  deploy/config-sample.yaml deploy/systemd/keel.service)

usage() {
  cat <<END
usage: hack/apps-stand/run.sh <app>
       hack/apps-stand/run.sh --fetch

  app is a directory of $CATALOG

Proves on a clean Debian 13 in QEMU that the description of one application of the catalog
works: it installs a panel, turns the product containers on and installs the application with
the functions containers.stack.* alone. setup.yaml is saved and applied, its one-off service
ends with 0, compose.yaml is applied to the same stack, the administrator signs in with the
generated password, the web installer and the registration are closed, the data survives a
reboot, and the stack and its volumes are removed without leftovers. The generated passwords
are searched for in the command lines of all processes, in the logs of the containers, in the
journal and in the database of the panel.

It needs \$STAND_KEEL, a directory with the binary keel, built with the products containers
and demo, and the directory deploy. Output goes to \$STAND_OUT: results.md and logs/.
END
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
  '') usage >&2; exit 2 ;;
esac
app=$1
[ -f "$CATALOG/$app/app.yaml" ] || die "the catalog has no application $app"
for file in "${KEEL_FILES[@]}"; do
  [ -f "${STAND_KEEL:-}/$file" ] || die "\$STAND_KEEL has no $file"
done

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

inside() { machine_ssh "$SSH_PORT" "$@"; }

phase() {
  inside "$1" </dev/null 2>&1 | tee -a "$OUT/transcript.log"
}

require_virtualisation
fetch_image
make_key
make_seed stand "$SEED"
boot_machine "$OVERLAY" "$SEED" "$SERIAL" "$PIDFILE" "$MEM" \
  -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
  -device virtio-net-pci,netdev=n0
if ! answers_ssh "$SSH_PORT" 5; then
  serial_tail "$SERIAL"
  die "the machine did not answer over SSH within ${BOOT_WAIT}s"
fi

tar -cf - turn-on.sh app.py watch.py \
  | inside 'rm -rf /root/stand && mkdir -p /root/stand/bin /root/stand/catalog && tar -C /root/stand -xf -'
tar -C ../containers-stand -cf - lib.sh | inside 'tar -C /root/stand -xf -'
tar -C "$CATALOG" -cf - "$app" | inside 'tar -C /root/stand/catalog -xf -'
tar -C "$STAND_KEEL" -cf - keel deploy | inside 'tar -C /root/stand/bin -xf -'

broke=
if ! phase "bash /root/stand/turn-on.sh $app"; then
  broke=turn-on
elif ! phase "python3 -I /root/stand/app.py before $app"; then
  broke=before
elif ! reboot_machine "$SSH_PORT" 5; then
  serial_tail "$SERIAL"
  broke=reboot
elif ! phase "python3 -I /root/stand/app.py after $app"; then
  broke=after
fi

if ! inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -; then
  serial_tail "$SERIAL"
  die "the results could not be taken from the machine"
fi
if [ -n "$broke" ]; then
  tail -n 80 "$OUT"/logs/*.log || true
  printf 'FAIL E0 harness — the phase %s did not reach its end; see the logs\n' "$broke" \
    >>"$OUT/results.txt"
fi
render_results "Apps stand: $app" "What broke"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS promise(s) of the description broke for $app"
say "the stand finished for $app; results in $OUT"
