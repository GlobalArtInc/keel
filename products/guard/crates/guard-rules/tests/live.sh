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
pair of network namespaces for each test. The tests refuse another kernel. Then the
agent of keel-guard-agent turns the firewall of that machine on, keeps it and turns
it off, with a listener that stands in for the panel.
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
built=$(cargo test --package keel-guard-rules --package keel-guard-agent --test live \
  --no-run --message-format json)
live_of() {
  jq -er --arg crate "/$1/" 'select(.target.name == "live" and .executable != null)
    | select(.target.src_path | contains($crate)) | .executable' <<<"$built"
}
live=$(live_of guard-rules)
agent=$(live_of guard-agent)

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
inside 'cat >/usr/local/bin/agent && chmod 0755 /usr/local/bin/agent' <"$agent"

found=$(inside nft --version </dev/null)
say "$found on $(inside uname -sr </dev/null)"
case "$found" in
  "nftables v$NFT "*) ;;
  *) die "Debian 13 brings $found and not $NFT" ;;
esac

inside 'ip netns add first && live --ignored --nocapture' </dev/null 2>&1 | tee "$WORK/live.log"
grep -qF "test result: ok. $TESTS passed" "$WORK/live.log" || die "not every test ran"

inside 'ip netns add client
  ip link add near type veth peer name far netns client
  ip addr add 192.0.2.1/24 dev near && ip link set near up
  ip -n client addr add 192.0.2.10/24 dev far && ip -n client link set far up
  mkdir -p /etc/keel && echo "listen: 0.0.0.0:1500" >/etc/keel/config.yaml
  systemd-run --quiet --unit keel.service python3 -m http.server 1500
  systemd-run --quiet --unit other.service python3 -m http.server 1502
  for port in 1500 1502; do
    for _ in $(seq 50); do ss -Hltn "sport = :$port" | grep -q . && break; sleep 0.2; done
  done
  agent --ignored --nocapture' </dev/null 2>&1 | tee "$WORK/agent.log"
grep -qF "test result: ok. 1 passed" "$WORK/agent.log" || die "the agent did not pass"
