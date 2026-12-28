# shellcheck shell=bash
# shellcheck disable=SC2034
set -euo pipefail

STAND_LOG=${STAND_LOG:-/dev/stderr}
STAND_SEEN=${STAND_SEEN:-/dev/null}
STAND_DECLARED=${STAND_DECLARED:-/dev/null}

MIRROR=${STAND_MIRROR:-mirror.gcr.io/library}
IMG_ALPINE=$MIRROR/alpine:3.20
IMG_NGINX=$MIRROR/nginx:1.27-alpine
IMG_POSTGRES=$MIRROR/postgres:16-alpine
IMG_REGISTRY=$MIRROR/registry:2

log() {
  printf '%s\n' "$*" >>"$STAND_LOG"
}

run_fact() {
  log "+ $*"
  "$@" >>"$STAND_LOG" 2>&1
}

owns() {
  printf '%s\n' "$@" >"$STAND_DECLARED"
}

_emit() {
  local status=$1 number=$2 what=$3 fact=$4
  printf '%s %s %s — %s\n' "$status" "$number" "$what" "$fact"
  printf '%s\n' "$number" >>"$STAND_SEEN"
  log "[$status] $number $what — $fact"
}

ok()   { _emit ok "$1" "$2" "$3"; }
fail() { _emit FAIL "$1" "$2" "$3"; }
note() { _emit note "$1" "$2" "$3"; }

not_proven() { _emit FAIL "$1" "$2" "not proven: $3"; }

verdict() {
  local number=$1 what=$2 hold=$3 broke=$4
  shift 4
  if "$@" >>"$STAND_LOG" 2>&1; then
    ok "$number" "$what" "$hold"
  else
    fail "$number" "$what" "$broke"
  fi
}

eventually() {
  local seconds=$1
  shift
  local deadline=$((SECONDS + seconds))
  until "$@"; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 1
  done
}

require() {
  local cmd
  for cmd in "$@"; do
    command -v "$cmd" >/dev/null 2>&1 || {
      log "missing command: $cmd"
      return 1
    }
  done
}

pull() {
  local ref=$1 cli=${2:-$CLI} i
  for i in 1 2 3; do
    if "$cli" pull "$ref" >>"$STAND_LOG" 2>&1; then
      return 0
    fi
    log "pull of $ref failed (attempt $i); retrying"
    sleep 5
  done
  return 1
}

pull_or_bail() {
  local ref=$1
  shift
  if pull "$ref"; then
    return 0
  fi
  local n
  for n in "$@"; do
    not_proven "$n" "image pull" "image not pulled: $ref"
  done
  exit 0
}

engine_env() {
  # shellcheck disable=SC1091
  . /run/stand/engine.env
}

api() {
  local method=$1 path=$2
  shift 2
  curl -sS --fail-with-body --unix-socket "$SOCK" \
    -X "$method" "http://d/${API}${path}" "$@"
}

KEEL_UID=${KEEL_UID:-61000}
PANEL_CLIENT_UID=${PANEL_CLIENT_UID:-100000}
RANGE_BASE=${RANGE_BASE:-700000000}
RANGE_SIZE=${RANGE_SIZE:-65536}
PROBE=${PROBE:-/usr/local/libexec/keel-stand/probe-open.py}

open_as() {
  local uid=$1 path=$2 out
  out=$(setpriv --reuid="$uid" --regid="$uid" --clear-groups \
    python3 -I "$PROBE" "$path" 2>&1) || true
  if [ "$out" = OPEN ] || [ "${out#errno=}" != "$out" ]; then
    printf '%s\n' "$out"
  else
    printf 'probe-error: %s\n' "${out:-no output}"
  fi
}

probe_or_die() {
  case "$1" in
    probe-error:*)
      log "probe failed: $1"
      printf 'the open probe did not run: %s\n' "$1" >&2
      exit 71
      ;;
  esac
}

IMAGE=debian-13-genericcloud-amd64.qcow2
BASE_URL=${STAND_BASE_URL:-https://cloud.debian.org/images/cloud/trixie/latest}
CACHE=${STAND_CACHE:-$PWD/.cache}
DISK=${STAND_DISK:-24G}
CPUS=${STAND_CPUS:-2}
BOOT_WAIT=${STAND_BOOT_WAIT:-300}

say() { printf '%s\n' "$*"; }
die() { printf '%s: %s\n' "${0##*/}" "$1" >&2; exit 1; }

require_virtualisation() {
  command -v qemu-system-x86_64 >/dev/null || die "qemu-system-x86_64 is missing"
  command -v cloud-localds >/dev/null || die "cloud-localds is missing (cloud-image-utils)"
  [ -e /dev/kvm ] || die "/dev/kvm is missing; this runner has no nested virtualisation"
}

fetch_image() {
  local sums=$CACHE/SHA512SUMS
  mkdir -p "$CACHE"
  if [ ! -f "$CACHE/$IMAGE" ] || [ ! -f "$sums" ]; then
    say "fetching $IMAGE and SHA512SUMS"
    curl -fsSL -o "$sums" "$BASE_URL/SHA512SUMS"
    curl -fsSL -o "$CACHE/$IMAGE" "$BASE_URL/$IMAGE"
  fi
  say "verifying $IMAGE against SHA512SUMS"
  ( cd "$CACHE" && grep "  $IMAGE\$" SHA512SUMS | sha512sum -c - ) \
    || die "checksum of $IMAGE does not match SHA512SUMS"
}

make_key() {
  ssh-keygen -q -t ed25519 -N '' -C stand -f "$KEY"
}

make_seed() {
  local name=$1 seed=$2 network=${3:-} pub
  pub=$(cat "$KEY.pub")
  cat >"$WORK/user-data" <<END
#cloud-config
disable_root: false
ssh_pwauth: false
users:
  - name: root
    ssh_authorized_keys:
      - $pub
END
  printf 'instance-id: %s\nlocal-hostname: %s\n' "$name" "$name" >"$WORK/meta-data"
  cloud-localds ${network:+-N "$network"} "$seed" "$WORK/user-data" "$WORK/meta-data"
}

boot_machine() {
  local overlay=$1 seed=$2 serial=$3 pidfile=$4 mem=$5
  shift 5
  qemu-img create -q -f qcow2 -b "$CACHE/$IMAGE" -F qcow2 "$overlay" "$DISK"
  qemu-system-x86_64 \
    -machine q35,accel=kvm -cpu host -smp "$CPUS" -m "$mem" \
    -nographic -serial "file:$serial" -display none \
    -drive "if=virtio,file=$overlay,format=qcow2" \
    -drive "if=virtio,file=$seed,format=raw" \
    "$@" \
    -pidfile "$pidfile" &
}

stop_machine() {
  local pidfile=$1 pid
  if [ -f "$pidfile" ]; then
    pid=$(cat "$pidfile" 2>/dev/null || true)
    [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  fi
}

machine_ssh() {
  local port=$1
  shift
  ssh -i "$KEY" -p "$port" \
    -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR \
    -o ConnectTimeout=10 \
    root@127.0.0.1 "$@"
}

answers_ssh() {
  local port=$1 pause=$2 pid=${3:-}
  local deadline=$((SECONDS + BOOT_WAIT))
  while [ "$SECONDS" -lt "$deadline" ]; do
    if machine_ssh "$port" true 2>/dev/null; then
      return 0
    fi
    [ -z "$pid" ] || kill -0 "$pid" 2>/dev/null || return 1
    sleep "$pause"
  done
  return 1
}

serial_tail() {
  tail -n 60 "$1" || true
}

boot_id() {
  machine_ssh "$1" cat /proc/sys/kernel/random/boot_id 2>/dev/null </dev/null
}

reboot_machine() {
  local port=$1 pause=$2 earlier found deadline
  earlier=$(boot_id "$port") || return 1
  machine_ssh "$port" systemctl reboot </dev/null || true
  deadline=$((SECONDS + BOOT_WAIT))
  while [ "$SECONDS" -lt "$deadline" ]; do
    sleep "$pause"
    found=$(boot_id "$port") || continue
    if [ -n "$found" ] && [ "$found" != "$earlier" ]; then
      return 0
    fi
  done
  return 1
}

render_results() {
  local title=$1 heading=$2 results=$OUT/results.txt md=$OUT/results.md
  [ -f "$results" ] || die "the machine produced no results"
  local total ok note failc
  total=$(grep -cE '^(ok|FAIL|note) ' "$results" || true)
  ok=$(grep -cE '^ok ' "$results" || true)
  note=$(grep -cE '^note ' "$results" || true)
  failc=$(grep -cE '^FAIL ' "$results" || true)
  {
    printf '# %s\n\n' "$title"
    printf '%s results — %s ok, %s note, **%s FAIL**\n\n' \
      "$total" "$ok" "$note" "$failc"
    printf '| status | number | what | fact |\n|---|---|---|---|\n'
    sed -E 's/^(ok|FAIL|note) ([^ ]+) (.*) — (.*)$/| \1 | \2 | \3 | \4 |/' "$results"
    printf '\n'
    if [ "$failc" -gt 0 ]; then
      printf '## %s\n\n' "$heading"
      grep -E '^FAIL ' "$results" | sed -E 's/^/- /'
    fi
  } >"$md"
  cat "$md"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    cat "$md" >>"$GITHUB_STEP_SUMMARY"
  fi
  STAND_FAILS=$failc
}
