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
PEBBLE=pebble-2.10.1-linux-amd64.tar.gz
PEBBLE_URL=https://github.com/letsencrypt/pebble/releases/download/v2.10.1/pebble-linux-amd64.tar.gz
PEBBLE_SUM=4f2fcb5bca8c85c9cf73ad140fccfc0d2be40bd81ab99879c79b7b8a0b4f70ed

fetch_pebble() {
  mkdir -p "$CACHE"
  [ -f "$CACHE/$PEBBLE" ] || curl -fsSL -o "$CACHE/$PEBBLE" "$PEBBLE_URL"
  printf '%s  %s\n' "$PEBBLE_SUM" "$CACHE/$PEBBLE" | sha256sum -c - \
    || die "checksum of $PEBBLE does not match"
}

usage() {
  cat <<END
usage: hack/apps-stand/run.sh <app> <podman|docker> [life|registry]
       hack/apps-stand/run.sh --fetch

  app is a directory of $CATALOG

Proves on a clean Debian 13 in QEMU that a person can have one application of the catalog with
the functions containers.app.*: it installs a panel on the given engine, turns the products
panel and containers on, and installs the application with a domain and a certificate from an
ACME test server inside the machine. The panel is restarted in both phases of the
installation. Nothing answers on the port or the domain before the administrator exists; the
administrator signs in over HTTPS with the generated password, which is shown once; the web
installer and the registration are closed. The application is removed keeping its data and
brought back, survives a reboot, and is removed with its data without leftovers. The
generated passwords are searched for in the command lines of all processes, in the logs of
the containers, in the journal and in the database of the panel with its task logs and audit.

That is the scenario life, the one taken when none is named. The scenario registry installs the
same application while the registries of its images lead nowhere: the installation ends as
failed, nothing is served and no container is made, containers.app.retry brings it to running
once the registries answer again, and a second failed installation is removed with its data
without leftovers.

It needs \$STAND_KEEL, a directory with the binary keel, built with the products containers,
panel and demo, and the directory deploy. Output goes to \$STAND_OUT: results.md and logs/.
END
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; fetch_pebble; say "the image and pebble are cached under $CACHE"; exit 0 ;;
  '') usage >&2; exit 2 ;;
esac
app=$1
engine=${2:-}
case "$engine" in
  podman|docker) ;;
  *) usage >&2; exit 2 ;;
esac
scenario=${3:-life}
case "$scenario" in
  life) title="Apps stand: $app on $engine" ;;
  registry) title="Apps stand: $app on $engine, registry unreachable" ;;
  *) usage >&2; exit 2 ;;
esac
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
fetch_pebble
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
inside 'cat >/root/stand/pebble.tar.gz' <"$CACHE/$PEBBLE"
tar -C ../containers-stand -cf - lib.sh | inside 'tar -C /root/stand -xf -'
tar -C "$CATALOG" -cf - "$app" | inside 'tar -C /root/stand/catalog -xf -'
tar -C "$STAND_KEEL" -cf - keel deploy | inside 'tar -C /root/stand/bin -xf -'

broke=
if ! phase "bash /root/stand/turn-on.sh $app $engine"; then
  broke=turn-on
elif [ "$scenario" = registry ]; then
  phase "python3 -I /root/stand/app.py registry $app $engine" || broke=registry
elif ! phase "python3 -I /root/stand/app.py before $app $engine"; then
  broke=before
elif ! reboot_machine "$SSH_PORT" 5; then
  serial_tail "$SERIAL"
  broke=reboot
elif ! phase "python3 -I /root/stand/app.py after $app $engine"; then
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
render_results "$title" "What broke"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS check(s) broke for $app on $engine"
say "the stand finished for $app on $engine, scenario $scenario; results in $OUT"
