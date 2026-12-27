#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

usage() {
  cat <<EOF
usage: products/containers/crates/containers-agent/tests/live.sh <docker|podman>

Runs the operations of the agent of a server against a live engine: Docker 26
with userns-remap or Podman 5.4.2, both as Debian 13 packages them. It builds the
test binaries here, starts a throwaway privileged Debian 13 container with
systemd in the Docker of this machine, installs the engine inside, pulls two
versions of one image and runs tests/live.rs and the tests of tests/root.rs that
need root in it. The container and its volumes are removed at the end, the image
keel-agent-<engine> stays. Meant for a Linux runner, where a binary built outside
also runs inside.
EOF
}

engine=${1:-}
case "$engine" in
  docker) packages=(docker.io docker-cli) version=26.1.5 ;;
  podman) packages=(podman catatonit crun netavark aardvark-dns uidmap) version=5.4.2 ;;
  -h | --help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

MIRROR=mirror.gcr.io/library
IMAGES=("$MIRROR/alpine:3.20" "$MIRROR/alpine:3.21")
MACHINE=keel-agent-$engine-$$

die() {
  printf 'live.sh: %s\n' "$1" >&2
  exit 1
}

inside() { docker exec "$MACHINE" "$@"; }

cleanup() {
  local status=$?
  if [ "$status" -ne 0 ]; then
    inside journalctl --no-pager --lines 80 >&2 || true
  fi
  docker rm --force --volumes "$MACHINE" >/dev/null 2>&1 || true
}

eventually() {
  local what=$1
  shift
  for _ in $(seq 60); do
    if inside "$@" >/dev/null 2>&1; then return 0; fi
    sleep 1
  done
  die "$what"
}

binary_of() {
  jq -er --arg name "$1" \
    'select(.target.name == $name and .executable != null) | .executable' <<<"$built"
}

built=$(cargo test --package keel-containers-agent --test live --test root \
  --no-run --message-format json)
live=$(binary_of live)
root=$(binary_of root)

trap cleanup EXIT
docker build --quiet --tag "keel-agent-$engine" - >/dev/null <<EOF
FROM $MIRROR/debian:13
RUN apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q \
  --no-install-recommends systemd systemd-sysv dbus iptables nftables ca-certificates ${packages[*]}
CMD ["/sbin/init"]
EOF
docker run --detach --name "$MACHINE" --privileged --cgroupns private \
  --tmpfs /run --tmpfs /run/lock --tmpfs /tmp:exec \
  --volume /var/lib/docker --volume /var/lib/containers "keel-agent-$engine" >/dev/null
eventually "systemd does not start" systemctl list-units

if [ "$engine" = docker ]; then
  inside systemctl stop docker.socket docker.service
  inside mkdir -p /etc/docker
  inside sh -c 'echo "{ \"userns-remap\": \"default\" }" >/etc/docker/daemon.json'
  inside systemctl start docker.service
  socket=/run/docker.sock
else
  inside mkdir -p /run/keel-containers
  socket=/run/keel-containers/podman.sock
  inside systemd-run --quiet --unit keel-podman \
    podman system service --time=0 "unix://$socket"
fi
eventually "the engine does not answer" test -S "$socket"
eventually "the engine does not answer" "$engine" version
found=$(inside "$engine" version --format '{{.Client.Version}}')
case "$found" in
  "$version"*) ;;
  *) die "Debian 13 brings $engine $found and not $version" ;;
esac

for image in "${IMAGES[@]}"; do
  for attempt in 1 2 3; do
    if inside "$engine" pull --quiet "$image"; then break; fi
    if [ "$attempt" = 3 ]; then die "$image is not pulled"; fi
    sleep 5
  done
done

if [ "$engine" = podman ]; then
  inside chmod 0700 /var/lib/containers/storage
fi
inside mkdir -m 0755 /srv/containers
docker cp "$live" "$MACHINE:/usr/local/bin/live"
docker cp "$root" "$MACHINE:/usr/local/bin/root"
inside root --ignored
docker exec --env "KEEL_TEST_ENGINE=$engine" "$MACHINE" live --ignored --nocapture
