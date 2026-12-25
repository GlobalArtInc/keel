#!/usr/bin/env bash
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt-get install -y -q --no-install-recommends docker.io docker-cli

systemctl enable --now docker.service
sock=/var/run/docker.sock
for _ in $(seq 1 30); do
  [ -S "$sock" ] && break
  sleep 1
done
[ -S "$sock" ] || { echo "docker.sock did not appear" >&2; exit 1; }

api=$(docker version --format '{{.Server.APIVersion}}')
version=$(docker version --format '{{.Server.Version}}')
graph=$(docker info --format '{{.DockerRootDir}}')
remap=$(docker info --format '{{range .SecurityOptions}}{{println .}}{{end}}' | grep -c userns || true)
[ "$remap" -gt 0 ] && remap=true || remap=false

cat >/run/stand/engine.env <<EOF
ENGINE=docker-deb
CLI=docker
FORMAT=docker
SOCK=$sock
API=v$api
COMPAT_API=v$api
USERNS_REMAP=$remap
GRAPH_ROOT=$graph
VERSION=$version
EOF

echo "docker $version (Debian) installed; DockerRootDir $graph; userns-remap $remap"
