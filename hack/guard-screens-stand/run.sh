#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
PANEL_PORT=1500
MEM=${STAND_MEM:-4096}
PREPARE_LIMIT=${STAND_PREPARE_LIMIT:-600}
PREPARE_ATTEMPTS=2
COPY_LIMIT=180
JOURNAL_LIMIT=60
SCREENS_LIMIT=900
KEEL_FILES=(keel deploy/install.sh deploy/uninstall.sh deploy/agent.yaml
  deploy/config-sample.yaml deploy/systemd/keel.service)

usage() {
  cat <<EOF
usage: hack/guard-screens-stand/run.sh [--fetch]

Boots a clean Debian 13 cloud image in QEMU, installs a panel, turns the product guard on beside a
web server, mail, DNS, databases and a container, and takes the screen Server, Firewall in every state at 1440
and 390 pixels, in the light and the dark theme, once in Russian and once in English on a fresh
machine each, through a browser on this machine: see screens.mjs. The panel is reached through a
forwarded port, so the server sees every connection of the browser as a new one from outside.

It needs \$STAND_KEEL, a directory with the binary keel, built with the products demo, containers and
guard and the built shell, and the directory deploy, and \$STAND_FRONTEND, the frontend directory with its
dependencies and chromium installed. Output goes to \$STAND_OUT: screens/ and, for each language,
screens-<lang>.log, transcript-<lang>-<attempt>.log and journal-<lang>-<attempt>.log. A machine that is not
prepared within $PREPARE_LIMIT s (\$STAND_PREPARE_LIMIT) is thrown away and prepared once more.
--fetch only downloads and verifies the image.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
  '') ;;
  *) usage >&2; exit 2 ;;
esac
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

journal() {
  bounded "$JOURNAL_LIMIT" 'bash /root/stand/server.sh journal' </dev/null >"$OUT/journal-$1.log" 2>&1 ||
    say "the journal of $1 was not read" >&2
}

prepare() {
  local lang=$1 password=$2 attempt=$3 status=0
  local log=$OUT/transcript-$lang-$attempt.log
  boot_machine "$WORK/disk-$lang.qcow2" "$WORK/seed-$lang.img" "$WORK/serial-$lang.log" \
    "$PIDFILE" "$MEM" \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22,hostfwd=tcp:127.0.0.1:$PANEL_PORT-:$PANEL_PORT" \
    -device virtio-net-pci,netdev=n0
  QEMU=$!
  if ! answers_ssh "$SSH_PORT" 5 "$QEMU"; then
    serial_tail "$WORK/serial-$lang.log"
    say "attempt $attempt for $lang: the machine did not answer over SSH within ${BOOT_WAIT}s" >&2
    return 1
  fi
  if ! tar -C .. -cf - guard-screens-stand/server.sh containers-stand/lib.sh \
    | bounded "$COPY_LIMIT" 'rm -rf /root/stand && mkdir -p /root/stand/bin && tar -C /root/stand --strip-components=1 -xf -'; then
    say "attempt $attempt for $lang: the stand was not copied to the machine within ${COPY_LIMIT}s" >&2
    return 1
  fi
  if ! tar -C "$STAND_KEEL" -cf - keel deploy | bounded "$COPY_LIMIT" 'tar -C /root/stand/bin -xf -'; then
    say "attempt $attempt for $lang: keel was not copied to the machine within ${COPY_LIMIT}s" >&2
    return 1
  fi
  bounded "$PREPARE_LIMIT" "STAND_PASSWORD=$password STAND_LANG=$lang bash /root/stand/server.sh prepare" \
    </dev/null 2>&1 | tee "$log" || status=$?
  [ "$status" -ne 0 ] || return 0
  say "attempt $attempt for $lang: the preparation ended with status $status (124 is the limit of ${PREPARE_LIMIT}s)" >&2
  say "it stopped at: $(grep '^==> stand: ' "$log" | tail -n 1 || true)" >&2
  tail -n 5 "$log" >&2
  journal "$lang-$attempt"
  return 1
}

require_virtualisation
fetch_image
make_key
for lang in ru en; do
  make_seed "stand-$lang" "$WORK/seed-$lang.img"
  password=$(openssl rand -hex 16)
  attempt=1
  until prepare "$lang" "$password" "$attempt"; do
    power_off
    [ "$attempt" -lt "$PREPARE_ATTEMPTS" ] || die "the machine for $lang was not prepared in $PREPARE_ATTEMPTS attempts"
    attempt=$((attempt + 1))
  done

  status=0
  STAND_SCREENS=$OUT/screens STAND_URL=https://127.0.0.1:$PANEL_PORT STAND_PASSWORD=$password \
    STAND_LANG=$lang STAND_SSH_PORT=$SSH_PORT STAND_SSH_KEY=$KEY \
    timeout -k 30 "$SCREENS_LIMIT" node screens.mjs 2>&1 | tee "$OUT/screens-$lang.log" || status=$?
  journal "$lang-$attempt"
  power_off
  [ "$status" -eq 0 ] || die "the screens in $lang were not all taken as they should be (status $status, 124 is the limit of ${SCREENS_LIMIT}s)"
done
say "the screens are in $OUT/screens"
