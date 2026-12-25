#!/usr/bin/env bash
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt-get install -y -q --no-install-recommends \
  podman buildah crun uidmap fuse-overlayfs netavark aardvark-dns catatonit

systemctl enable --now podman.socket

sock=/run/podman/podman.sock
for _ in $(seq 1 30); do
  [ -S "$sock" ] && break
  sleep 1
done
[ -S "$sock" ] || { echo "podman.socket did not appear" >&2; exit 1; }

graph=$(podman info --format '{{.Store.GraphRoot}}')
version=$(podman info --format '{{.Version.Version}}')

cat >/run/stand/engine.env <<EOF
ENGINE=podman
CLI=podman
FORMAT=podman
SOCK=$sock
API=v5.0.0
COMPAT_API=v1.41
USERNS_REMAP=na
GRAPH_ROOT=$graph
VERSION=$version
EOF

echo "podman $version installed; GraphRoot $graph"
