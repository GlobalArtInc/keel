#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

usage() {
  cat <<EOF
usage: inside.sh <engine>

Runs inside the throwaway Debian 13 machine as root. It installs the common
tools and the named engine, then runs the checks that fit the engine with
their own logs, collecting result lines into out/results.txt, raw logs into
out/logs and inspect snapshots into out/inspect. run.sh copies this tree in
and pulls out/ back.

engine is one of podman, docker-deb, docker-29 (the single-engine matrix,
which runs every check but 60, 80, 85 and 90), or both (Podman and Docker on one machine,
which runs only check 60). Checks 80, 85 and 90 need the keel binary, so they run with the
setup of run.sh. A promise the run could not prove turns red: a
check that exits non-zero, and any number a check declared with "owns" but
produced no line for, become FAIL. Not meant to run on a workstation.
EOF
}

engine=${1:-}
case "$engine" in
  podman|docker-deb|docker-29|both) ;;
  *) usage >&2; exit 2 ;;
esac

export DEBIAN_FRONTEND=noninteractive
OUT=$PWD/out
mkdir -p "$OUT/logs" "$OUT/inspect"
export STAND_OUT_INSPECT=$OUT/inspect

say() { printf '%s\n' "$*"; }

say "installing common tools"
apt-get update -q
apt-get install -y -q --no-install-recommends \
  python3 jq curl ca-certificates nftables iproute2 iptables \
  util-linux uidmap openssl apache2-utils e2fsprogs

install -d -m 0755 /run/stand
PROBE_DIR=/usr/local/libexec/keel-stand
install -d -m 0755 "$PROBE_DIR"
install -m 0755 probe-open.py "$PROBE_DIR/probe-open.py"

MIRROR=${STAND_MIRROR:-mirror.gcr.io/library}
prepull() {
  local cli=$1
  shift
  local img
  say "pre-pulling images: $*"
  for img in "$@"; do
    "$cli" pull "$MIRROR/$img" >>"$OUT/logs/prepull.log" 2>&1 &
  done
  wait
}

if [ "$engine" = both ]; then
  say "installing engine: podman (docker is added by check 60)"
  bash engines/install-podman.sh
  prepull podman alpine:3.20 || true
  checks=(checks/60-network-coexist.sh)
else
  say "installing engine: $engine"
  bash "engines/install-$engine.sh"
  cli=$(. /run/stand/engine.env >/dev/null 2>&1; printf '%s' "${CLI:-}")
  if [ "$engine" = podman ]; then
    prepull "$cli" alpine:3.20 nginx:1.27-alpine postgres:16-alpine registry:2 || true
  else
    prepull "$cli" alpine:3.20 nginx:1.27-alpine || true
  fi
  checks=()
  for c in checks/*.sh; do
    case "$(basename "$c")" in
      60-network-coexist.sh|80-terminal.sh|85-signals.sh|90-node-hold.sh) continue ;;
    esac
    checks+=("$c")
  done
fi

: >"$OUT/results.txt"
for c in "${checks[@]}"; do
  name=$(basename "$c" .sh)
  log=$OUT/logs/$name.log
  seen=$OUT/logs/$name.seen
  decl=$OUT/logs/$name.declared
  : >"$log"
  : >"$seen"
  : >"$decl"
  say "== $name =="
  if STAND_LOG=$log STAND_SEEN=$seen STAND_DECLARED=$decl \
      bash "$c" >>"$OUT/results.txt" 2>>"$log"; then
    rc=0
  else
    rc=$?
  fi
  if [ -s "$decl" ]; then
    while read -r num; do
      grep -qxF "$num" "$seen" || printf 'FAIL %s coverage — not proven: the check produced no result line for %s\n' \
        "$num" "$num" >>"$OUT/results.txt"
    done <"$decl"
  fi
  if [ "$rc" -ne 0 ]; then
    printf 'FAIL %s harness — the check exited %s; see logs/%s.log\n' \
      "$name" "$rc" "$name" >>"$OUT/results.txt"
  fi
done

cp -f /run/stand/engine.env "$OUT/engine.env" 2>/dev/null || true
say "checks done"
