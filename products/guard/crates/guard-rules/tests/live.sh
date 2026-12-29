#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../../../../.."

STAND_CPUS=${STAND_CPUS:-4}
# shellcheck source=hack/containers-stand/lib.sh
. hack/containers-stand/lib.sh

NFT=1.1.3
TESTS=7
MEM=2048
SSH_PORT=${STAND_SSH_PORT:-2222}

usage() {
  cat <<EOF
usage: products/guard/crates/guard-rules/tests/live.sh

Loads the tables the crate writes into the kernel of Debian 13 and proves that the
kernel itself returns the former rules. It builds the test binary here, boots a
throwaway Debian 13 cloud image ($IMAGE, verified against
SHA512SUMS and cached under \$STAND_CACHE) inside QEMU with KVM, reachable only
over a one-time SSH key at 127.0.0.1:$SSH_PORT, and runs tests/live.rs there, with a
pair of network namespaces for each test. The tests refuse another kernel.
EOF
}

case "${1:-}" in
  '') ;;
  -h | --help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

WORK=$(mktemp -d)
KEY=$WORK/key
PIDFILE=$WORK/qemu.pid

cleanup() {
  stop_machine "$PIDFILE"
  rm -rf "$WORK"
}
trap cleanup EXIT

inside() { machine_ssh "$SSH_PORT" "$@"; }

require_virtualisation
built=$(cargo test --package keel-guard-rules --test live --no-run --message-format json)
live=$(jq -er 'select(.target.name == "live" and .executable != null) | .executable' <<<"$built")

fetch_image
make_key
make_seed guard "$WORK/seed.img"
boot_machine "$WORK/disk.qcow2" "$WORK/seed.img" "$WORK/serial.log" "$PIDFILE" "$MEM" \
  -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
  -device virtio-net-pci,netdev=n0
if ! answers_ssh "$SSH_PORT" 3; then
  serial_tail "$WORK/serial.log"
  die "the machine did not answer over SSH within ${BOOT_WAIT}s"
fi

inside 'cloud-init status --wait >/dev/null || true
  export DEBIAN_FRONTEND=noninteractive
  apt-get -o DPkg::Lock::Timeout=120 update -q
  apt-get -o DPkg::Lock::Timeout=120 install -y -q --no-install-recommends iproute2 nftables' \
  </dev/null >"$WORK/apt.log" 2>&1 || { cat "$WORK/apt.log"; die "nftables is not installed"; }
inside 'cat >/usr/local/bin/live && chmod 0755 /usr/local/bin/live' <"$live"

found=$(inside nft --version </dev/null)
say "$found on $(inside uname -sr </dev/null)"
case "$found" in
  "nftables v$NFT "*) ;;
  *) die "Debian 13 brings $found and not $NFT" ;;
esac

inside 'ip netns add first && live --ignored --nocapture' </dev/null 2>&1 | tee "$WORK/live.log"
grep -qF "test result: ok. $TESTS passed" "$WORK/live.log" || die "not every test ran"
