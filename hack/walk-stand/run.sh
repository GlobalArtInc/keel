#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
PANEL_PORT=1500
MEM=${STAND_MEM:-4096}
PREPARE_LIMIT=${STAND_PREPARE_LIMIT:-900}
PREPARE_ATTEMPTS=2
SEED_LIMIT=900
COPY_LIMIT=180
JOURNAL_LIMIT=60
WALK_SECONDS=${STAND_SECONDS:-1100}
KEEL_FILES=(keel deploy/install.sh deploy/uninstall.sh deploy/agent.yaml
  deploy/config-sample.yaml deploy/systemd/keel.service)

usage() {
  cat <<TEXT
usage: hack/walk-stand/run.sh [--fetch]

Boots a clean Debian 13 cloud image in QEMU, installs one product, fills it with a reseller, two
users and their data, and photographs every screen the server gives to one role, through a browser
on this machine: see screens.mjs.

It needs \$STAND_PRODUCT (panel or dns), \$STAND_ROLE (admin, admin-en, reseller, user or guest),
\$STAND_KEEL, a directory with the binary keel built with panel and dns and the built shell, and the
directory deploy, and \$STAND_FRONTEND, the frontend directory with its dependencies and chromium
installed. Output goes to \$STAND_OUT: screens/<product>/<role>/<width>/*.png,
screens/walk-<product>-<role>.json and the logs of the machine and of the browser. The browser stops
after $WALK_SECONDS s (\$STAND_SECONDS). --fetch only downloads and verifies the image.
TEXT
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
  '') ;;
  *) usage >&2; exit 2 ;;
esac
case "${STAND_PRODUCT:-}" in panel|dns) ;; *) die "\$STAND_PRODUCT is not panel or dns" ;; esac
case "${STAND_ROLE:-}" in admin|admin-en|reseller|user|guest) ;; *) die "\$STAND_ROLE is not a role of the walk" ;; esac
[ -n "${STAND_FRONTEND:-}" ] || die "\$STAND_FRONTEND is not set"
for file in "${KEEL_FILES[@]}"; do
  [ -f "${STAND_KEEL:-}/$file" ] || die "\$STAND_KEEL has no $file"
done

OUT=${STAND_OUT:-$(mktemp -d)}
WORK=$(mktemp -d)
KEY=$WORK/id_ed25519
PIDFILE=$WORK/qemu.pid
QEMU=
mkdir -p "$OUT/screens" "$CACHE"

power_off() {
  stop_machine "$PIDFILE"
  [ -z "$QEMU" ] || wait "$QEMU" || true
  QEMU=
  rm -f "$PIDFILE"
}

cleanup() {
  power_off
  rm -rf "$WORK"
}
trap cleanup EXIT

bounded() {
  local limit=$1
  shift
  timeout -k 10 "$limit" ssh -i "$KEY" -p "$SSH_PORT" \
    -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR \
    -o ConnectTimeout=10 \
    -o ServerAliveInterval=15 \
    root@127.0.0.1 "$@"
}

redacted() {
  sed -u -E 's/kok_[0-9a-f]+/kok_<redacted>/g'
}

journal() {
  bounded "$JOURNAL_LIMIT" 'bash /root/stand/server.sh journal' </dev/null 2>&1 | redacted >"$OUT/journal.log" ||
    say "the journal was not read" >&2
}

prepare() {
  local attempt=$1 status=0
  local log=$OUT/prepare-$attempt.log
  boot_machine "$WORK/disk-$attempt.qcow2" "$WORK/seed.img" "$WORK/serial.log" \
    "$PIDFILE" "$MEM" \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22,hostfwd=tcp:127.0.0.1:$PANEL_PORT-:$PANEL_PORT" \
    -device virtio-net-pci,netdev=n0
  QEMU=$!
  if ! answers_ssh "$SSH_PORT" 5 "$QEMU"; then
    serial_tail "$WORK/serial.log"
    say "attempt $attempt: the machine did not answer over SSH within ${BOOT_WAIT}s" >&2
    return 1
  fi
  if ! tar -C .. -cf - walk-stand/server.sh containers-stand/lib.sh \
    | bounded "$COPY_LIMIT" 'rm -rf /root/stand && mkdir -p /root/stand/bin && tar -C /root/stand --strip-components=1 -xf -'; then
    say "attempt $attempt: the stand was not copied to the machine within ${COPY_LIMIT}s" >&2
    return 1
  fi
  if ! tar -C "$STAND_KEEL" -cf - keel deploy | bounded "$COPY_LIMIT" 'tar -C /root/stand/bin -xf -'; then
    say "attempt $attempt: keel was not copied to the machine within ${COPY_LIMIT}s" >&2
    return 1
  fi
  bounded "$PREPARE_LIMIT" "bash /root/stand/server.sh prepare $STAND_PRODUCT" </dev/null 2>&1 \
    | redacted | tee "$log" || status=$?
  [ "$status" -ne 0 ] || return 0
  say "attempt $attempt: the installation ended with status $status (124 is the limit of ${PREPARE_LIMIT}s)" >&2
  journal
  return 1
}

walk() {
  local phase=$1 key=${2:-} status=0
  STAND_URL=https://127.0.0.1:$PANEL_PORT STAND_PASSWORD=$password STAND_OUT=$OUT \
    STAND_PHASE=$phase STAND_SETUP_KEY=$key STAND_SECONDS=$WALK_SECONDS \
    timeout -k 30 "$((WALK_SECONDS + 120))" node screens.mjs 2>&1 | redacted | tee "$OUT/walk-$phase.log" || status=$?
  [ "$status" -eq 0 ] || {
    journal
    die "the walk of the phase $phase ended with status $status (124 is the time limit)"
  }
}

require_virtualisation
fetch_image
make_key
make_seed "walk-$STAND_PRODUCT" "$WORK/seed.img"
attempt=1
until prepare "$attempt"; do
  power_off
  [ "$attempt" -lt "$PREPARE_ATTEMPTS" ] || die "the machine was not prepared in $PREPARE_ATTEMPTS attempts"
  attempt=$((attempt + 1))
done

password=$(openssl rand -hex 16)
if [ "$STAND_ROLE" = guest ]; then
  setup_key=$(bounded "$JOURNAL_LIMIT" 'bash /root/stand/server.sh key' </dev/null)
  walk setup "$setup_key"
fi

status=0
bounded "$SEED_LIMIT" "STAND_PASSWORD=$password bash /root/stand/server.sh seed $STAND_PRODUCT" </dev/null 2>&1 \
  | redacted | tee "$OUT/seed.log" || status=$?
[ "$status" -eq 0 ] || {
  journal
  die "the data was not seeded (status $status, 124 is the limit of ${SEED_LIMIT}s)"
}
grep '^==> stand: seed skipped: ' "$OUT/seed.log" >"$OUT/screens/seed-skipped-$STAND_PRODUCT-$STAND_ROLE.txt" || true

walk screens
journal
say "the screens are in $OUT/screens"
