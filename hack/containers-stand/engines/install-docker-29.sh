#!/usr/bin/env bash
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
install -m 0755 -d /etc/apt/keyrings
curl -fsSL https://download.docker.com/linux/debian/gpg \
  -o /etc/apt/keyrings/docker.asc
chmod a+r /etc/apt/keyrings/docker.asc
arch=$(dpkg --print-architecture)
codename=$(. /etc/os-release && echo "$VERSION_CODENAME")
cat >/etc/apt/sources.list.d/docker.list <<EOF
deb [arch=$arch signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/debian $codename stable
EOF

install -d -m 0755 /etc/docker
cat >/etc/docker/daemon.json <<'EOF'
{
  "features": { "containerd-snapshotter": true }
}
EOF

apt-get update -q
want=$(apt-cache madison docker-ce | awk '/5:29\./{print $3; exit}')
[ -n "$want" ] || { echo "no docker-ce 29.x in the repository" >&2; exit 1; }
apt-get install -y -q --no-install-recommends \
  "docker-ce=$want" "docker-ce-cli=$want" containerd.io docker-compose-plugin

systemctl enable --now docker.service
sock=/var/run/docker.sock
for _ in $(seq 1 30); do
  [ -S "$sock" ] && break
  sleep 1
done
[ -S "$sock" ] || { echo "docker.sock did not appear" >&2; exit 1; }

api=$(docker version --format '{{.Server.APIVersion}}')
version=$(docker version --format '{{.Server.Version}}')
docker_root=$(docker info --format '{{.DockerRootDir}}')
driver=$(docker info --format '{{.Driver}}')
remap=$(docker info --format '{{range .SecurityOptions}}{{println .}}{{end}}' | grep -c userns || true)
[ "$remap" -gt 0 ] && remap=true || remap=false
graph=/var/lib/containerd
case "$driver" in
  *containerd*) graph=/var/lib/containerd ;;
  *) graph=$docker_root ;;
esac

cat >/run/stand/engine.env <<EOF
ENGINE=docker-29
CLI=docker
FORMAT=docker
SOCK=$sock
API=v$api
COMPAT_API=v$api
USERNS_REMAP=$remap
GRAPH_ROOT=$graph
DOCKER_ROOT_DIR=$docker_root
STORAGE_DRIVER=$driver
VERSION=$version
EOF

echo "docker $version (official) installed; driver $driver; images under $graph; volumes under $docker_root"
