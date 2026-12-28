#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
PANEL_PORT=1500
MEM=${STAND_MEM:-4096}
FRONTEND=${STAND_FRONTEND:-}
KEEL_FILES=(keel deploy/install.sh deploy/uninstall.sh deploy/agent.yaml
  deploy/config-sample.yaml deploy/systemd/keel.service)

usage() {
  cat <<EOF
usage: hack/components-stand/run.sh [--fetch | --failures]

Boots a clean Debian 13 cloud image in QEMU as the containers stand does, installs a panel
with demo alone, turns the product panel on, which installs the web server, and then turns
FTP, DNS and mail on from Installation, Components through keel ctl: see turn-on.sh.

With --failures it proves instead that turning on survives a held lock of dpkg, a cut mirror,
a killed panel and agent, foreign servers and stale package lists: see failures.sh.

It needs \$STAND_KEEL, a directory with the binary keel, built with the products demo, dns
and panel, and the directory deploy. With \$STAND_FRONTEND, the frontend directory with its
dependencies and chromium installed, and a binary that embeds the built shell, it also takes
screenshots of the action bar, of the window before an installation and of the row while it
installs, and holds the bar to one Turn on: see screens.mjs. Output goes to \$STAND_OUT: results.md, logs/ and screens/. --fetch only
downloads and verifies the image.
EOF
}

FAILURES=
case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
  --failures) FAILURES=1 ;;
  '') ;;
  *) usage >&2; exit 2 ;;
esac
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
TUNNEL=
SCREENS_PID=
mkdir -p "$OUT/screens" "$CACHE"

cleanup() {
  local pid
  for pid in $SCREENS_PID $TUNNEL; do
    pkill -P "$pid" 2>/dev/null || true
    kill "$pid" 2>/dev/null || true
  done
  stop_machine "$PIDFILE"
  rm -rf "$WORK"
}
trap cleanup EXIT

inside() { machine_ssh "$SSH_PORT" "$@"; }

phase() {
  inside "STAND_PASSWORD=${2:-} bash /root/stand/turn-on.sh $1" </dev/null 2>&1 \
    | tee -a "$OUT/transcript.log"
}

panel_answers() { curl -ksf -o /dev/null --max-time 5 "https://127.0.0.1:$PANEL_PORT/readyz"; }
confirm_is_shot() { [ -f "$OUT/screens/ready" ] || ! kill -0 "$SCREENS_PID" 2>/dev/null; }

start_screens() {
  local password
  password=$(openssl rand -hex 16)
  phase admin "$password" || return 1
  machine_ssh "$SSH_PORT" -N -L "127.0.0.1:$PANEL_PORT:127.0.0.1:$PANEL_PORT" </dev/null &
  TUNNEL=$!
  eventually 30 panel_answers || return 1
  STAND_SCREENS=$OUT/screens STAND_URL=https://127.0.0.1:$PANEL_PORT STAND_PASSWORD=$password \
    node screens.mjs >"$OUT/screens.log" 2>&1 &
  SCREENS_PID=$!
  eventually 180 confirm_is_shot
}

judge_screens() {
  local status=1
  if [ -n "$SCREENS_PID" ]; then
    status=0
    wait "$SCREENS_PID" || status=$?
    SCREENS_PID=
    cat "$OUT/screens.log"
  fi
  rm -f "$OUT/screens/ready"
  STAND_LOG=$OUT/transcript.log verdict I1 "one Turn on in the action bar, and the screenshots" \
    "one, and all taken at 1440 and 390" "see screens.log" test "$status" -eq 0 \
    | tee -a "$WORK/outside.txt"
}

boot_stand() {
  boot_machine "$1" "$SEED" "$SERIAL" "$PIDFILE" "$MEM" \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
    -device virtio-net-pci,netdev=n0
  MACHINE=$!
  answers_ssh "$SSH_PORT" 5 "$MACHINE" && return 0
  serial_tail "$SERIAL"
  return 1
}

copy_stand() {
  tar -C .. -cf - components-stand/turn-on.sh components-stand/failures.sh containers-stand/lib.sh \
    | inside 'rm -rf /root/stand && mkdir -p /root/stand/bin && tar -C /root/stand --strip-components=1 -xf -' \
    && tar -C "$STAND_KEEL" -cf - keel deploy | inside 'tar -C /root/stand/bin -xf -'
}

machine_is_gone() { ! kill -0 "$MACHINE" 2>/dev/null; }

power_off() {
  inside 'sync && systemctl poweroff' </dev/null || true
  eventually 180 machine_is_gone
}

collect() {
  local found=$WORK/found
  rm -rf "$found"
  mkdir -p "$found" "$OUT/logs"
  inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$found" -xf - || return 1
  cp "$found"/logs/* "$OUT/logs/" || return 1
  [ ! -f "$found/results.txt" ] || cat "$found/results.txt" >>"$OUT/results.txt"
}

lost() {
  printf 'FAIL E0 harness — the scenario %s did not reach its end; see the logs\n' "$1" \
    | tee -a "$OUT/results.txt"
}

scenario_on() {
  local name=$1 disk=$2 backing=$3 kept=$4 status=0
  say "=== $name"
  if ! CACHE=${backing%/*} IMAGE=${backing##*/} boot_stand "$disk"; then
    stop_machine "$PIDFILE"
    lost "$name"
    return 1
  fi
  if [ "$name" = panel ]; then
    copy_stand || status=1
  fi
  if [ "$status" -eq 0 ]; then
    inside "rm -f /root/stand/out/results.txt; timeout 1800 bash /root/stand/failures.sh $name" \
      </dev/null 2>&1 | tee -a "$OUT/transcript.log" || status=1
  fi
  collect || status=1
  if [ "$status" -ne 0 ]; then
    tail -n 80 "$OUT/logs/failures-$name.log" || true
    lost "$name"
  fi
  if [ "$kept" = kept ]; then
    power_off || status=1
  fi
  if ! machine_is_gone; then
    stop_machine "$PIDFILE"
    eventually 60 machine_is_gone || status=1
  fi
  return "$status"
}

fail_together() {
  local name
  for name in "$@"; do
    lost "$name"
  done
}

prove_failures() {
  local name panel=$WORK/panel.qcow2 web=$WORK/web.qcow2
  local on_panel=(kill-panel kill-agent foreign ftp-off stale-lists) on_web=(lock network)
  if ! scenario_on panel "$panel" "$CACHE/$IMAGE" kept; then
    fail_together web "${on_web[@]}" "${on_panel[@]}"
    return
  fi
  if scenario_on web "$web" "$panel" kept; then
    for name in "${on_web[@]}"; do
      scenario_on "$name" "$WORK/$name.qcow2" "$web" dropped || true
      rm -f "$WORK/$name.qcow2"
    done
  else
    fail_together "${on_web[@]}"
  fi
  for name in "${on_panel[@]}"; do
    scenario_on "$name" "$WORK/$name.qcow2" "$panel" dropped || true
    rm -f "$WORK/$name.qcow2"
  done
}

require_virtualisation
fetch_image
make_key
make_seed stand "$SEED"

if [ -n "$FAILURES" ]; then
  prove_failures
  render_results "Components failure stand" "What broke"
  [ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS promise(s) of Turn on broke under failures"
  say "the stand finished; results in $OUT"
  exit 0
fi

boot_stand "$OVERLAY" || die "the machine did not answer over SSH within ${BOOT_WAIT}s"
copy_stand

broke=
if ! phase before; then
  broke=before
else
  if [ -n "$FRONTEND" ]; then
    start_screens || say "the screenshots could not be started"
  fi
  phase mail || broke=mail
  if [ -n "$FRONTEND" ]; then
    judge_screens
  fi
fi

inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -
if [ -n "$broke" ]; then
  tail -n 60 "$OUT"/logs/*.log || true
  printf 'FAIL E0 harness — the phase %s did not reach its end; see the logs\n' "$broke" \
    >>"$OUT/results.txt"
fi
if [ -f "$WORK/outside.txt" ]; then
  cat "$WORK/outside.txt" >>"$OUT/results.txt"
fi
render_results "Components stand" "What broke"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS promise(s) of Turn on broke"
say "the stand finished; results in $OUT"
