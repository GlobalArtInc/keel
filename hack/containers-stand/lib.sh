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
