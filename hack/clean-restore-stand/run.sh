#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
S3_PORT=${STAND_S3_PORT:-9000}
S3_IMAGE=${STAND_S3_IMAGE:-versity/versitygw:v1.12.0}
S3_NAME=clean-restore-s3
MEM=${STAND_MEM:-4096}
KEEL_FILES=(keel deploy/install.sh deploy/uninstall.sh deploy/agent.yaml
  deploy/config-sample.yaml deploy/systemd/keel.service)

usage() {
  cat <<EOF
usage: hack/clean-restore-stand/run.sh [--fetch]

Proves that a whole server comes back from its backup on a clean machine. An S3 service runs
in docker on this host. Server A is a clean Debian 13 image in QEMU with a panel, customers,
sites, databases, an FTP account, a schedule and a certificate; its sites and its panel are
backed up into the storage and the machine is thrown away. Server B is another clean image
with the panel alone, which keel backup fetch and keel restore bring back. Two copies of that
disk then restore all sites: one to the end, one with the panel killed while a site unpacks.
Everything is judged by content: see inside.sh.

It needs \$STAND_KEEL, a directory with the binary keel, built with the product panel and the feature access, which brings
the schedule, and the
directory deploy, and docker and the aws command. Output goes to \$STAND_OUT: results.md,
results.txt and logs/. --fetch only downloads and verifies the image.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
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
SERIAL=$WORK/serial.log
PIDFILE=$WORK/qemu.pid
MACHINE=
mkdir -p "$OUT/logs" "$CACHE" "$WORK/facts" "$WORK/s3"

cleanup() {
  stop_machine "$PIDFILE"
  docker logs "$S3_NAME" >"$OUT/logs/s3.log" 2>&1 || true
  docker rm -f "$S3_NAME" >/dev/null 2>&1 || true
  sudo rm -rf "$WORK"
}
trap cleanup EXIT

inside() { machine_ssh "$SSH_PORT" "$@"; }
machine_is_gone() { ! kill -0 "$MACHINE" 2>/dev/null; }
password() { printf 'Pw-%s' "$(openssl rand -hex 12)"; }

secrets() {
  local name
  for name in ADMIN_PASSWORD CUSTOMER_PASSWORD DB_PASSWORD PG_PASSWORD FTP_PASSWORD COPIES_PASSWORD; do
    printf '%s=%s\n' "$name" "$(password)"
  done
  printf 'S3_KEY=stand%s\nS3_SECRET=%s\n' "$(openssl rand -hex 6)" "$(openssl rand -hex 20)"
}

s3_answers() { curl -s -o /dev/null --max-time 5 "http://127.0.0.1:$S3_PORT/"; }

start_storage() {
  local key secret
  key=$(sed -n 's/^S3_KEY=//p' "$WORK/stand.env")
  secret=$(sed -n 's/^S3_SECRET=//p' "$WORK/stand.env")
  docker rm -f "$S3_NAME" >/dev/null 2>&1 || true
  docker run -d --name "$S3_NAME" -p "$S3_PORT:7070" -v "$WORK/s3:/data" \
    -e "ROOT_ACCESS_KEY=$key" -e "ROOT_SECRET_KEY=$secret" "$S3_IMAGE" posix /data >/dev/null
  eventually 60 s3_answers || die "the storage did not answer"
  AWS_ACCESS_KEY_ID=$key AWS_SECRET_ACCESS_KEY=$secret AWS_DEFAULT_REGION=us-east-1 \
    aws --endpoint-url "http://127.0.0.1:$S3_PORT" s3 mb s3://copies
}

start_machine() {
  local disk=$1 backing=$2
  CACHE=${backing%/*} IMAGE=${backing##*/} boot_machine "$disk" "$SEED" "$SERIAL" "$PIDFILE" "$MEM" \
    -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
    -device virtio-net-pci,netdev=n0
  MACHINE=$!
  answers_ssh "$SSH_PORT" 5 "$MACHINE" && return 0
  serial_tail "$SERIAL"
  return 1
}

power_off() {
  inside 'sync && systemctl poweroff' </dev/null || true
  if ! eventually 180 machine_is_gone; then
    stop_machine "$PIDFILE"
    eventually 60 machine_is_gone
  fi
}

copy_stand() {
  tar -C "$PWD" -cf - inside.sh | inside 'rm -rf /root/stand && mkdir -p /root/stand/bin && tar -C /root/stand -xf -' \
    && tar -C ../containers-stand -cf - lib.sh | inside 'tar -C /root/stand -xf -' \
    && tar -C "$WORK" -cf - stand.env facts | inside 'tar -C /root/stand -xf -' \
    && tar -C "$STAND_KEEL" -cf - keel deploy | inside 'tar -C /root/stand/bin -xf -'
}

lost() {
  printf 'FAIL E0 harness — the phase %s did not reach its end; see the logs\n' "$1" >>"$OUT/results.txt"
}

phase() {
  local name=$1 status=0 found=$WORK/found
  say "=== $name"
  inside "rm -rf /root/stand/out; timeout 2400 bash /root/stand/inside.sh $name" </dev/null 2>&1 \
    | tee -a "$OUT/transcript.log" || status=1
  rm -rf "$found"
  mkdir -p "$found"
  inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$found" -xf - || status=1
  cp "$found"/logs/* "$OUT/logs/" || status=1
  if [ -f "$found/results.txt" ]; then
    sed "s/^\([^ ]*\) /\1 $name:/" "$found/results.txt" >>"$OUT/results.txt"
  fi
  if [ "$status" -ne 0 ]; then
    tail -n 60 "$OUT/logs/$name.log" || true
    lost "$name"
  fi
  return "$status"
}

take_facts() {
  inside 'tar -C /root/stand/facts -cf - .' </dev/null | tar -C "$WORK/facts" -xf -
  [ -s "$WORK/facts/ids.env" ]
}

reached() { grep -qE "^ok $1:$2 " "$OUT/results.txt"; }

old_server() {
  if ! start_machine "$WORK/old.qcow2" "$CACHE/$IMAGE" || ! copy_stand; then
    lost old
    return 1
  fi
  phase old || true
  reached old B4 || return 1
  take_facts || return 1
  power_off
  rm -f "$WORK/old.qcow2"
}

new_server() {
  if ! start_machine "$WORK/new.qcow2" "$CACHE/$IMAGE" || ! copy_stand; then
    lost restore
    return 1
  fi
  phase restore || true
  reached restore R2 || return 1
  power_off
}

scenario() {
  local name=$1
  if start_machine "$WORK/$name.qcow2" "$WORK/new.qcow2"; then
    phase "$name" || true
  else
    lost "$name"
  fi
  stop_machine "$PIDFILE"
  eventually 60 machine_is_gone || return 1
  rm -f "$WORK/$name.qcow2"
}

require_virtualisation
fetch_image
make_key
make_seed stand "$SEED"
: >"$OUT/results.txt"
secrets >"$WORK/stand.env"
start_storage

if ! old_server; then
  say "the old server is not ready, so nothing can be restored"
elif ! new_server; then
  say "the panel is not ready on the new server, so the sites are not restored"
else
  scenario whole
  scenario killed
fi

render_results "Clean restore stand" "What did not come back as promised"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS check(s) of the restore on a clean machine failed"
say "the stand finished; results in $OUT"
