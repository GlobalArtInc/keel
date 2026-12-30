#!/usr/bin/env bash
set -euo pipefail

MIRROR=${STAND_MIRROR:-mirror.gcr.io/library}
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
VERSIONS=(12 13)
LIMIT=2400
REBOOT=75
POWER_CUT=76

usage() {
  cat <<EOT
usage: hack/access-stand/run.sh <part> <keel>

Proves a part of what the accounts of the sites may do on a server against the systemd of Debian 12
and of Debian 13. Each runs as a container with systemd as its first process, both at once.

<part> is the name of a script beside this one, schedule for schedule.sh. A script that ends with
$REBOOT is called again after a reboot of its container, one that ends with $POWER_CUT after a power
cut.

<keel> is the binary built for x86_64-unknown-linux-musl with the features panel and access. The
stand needs docker and a machine nobody works on: the containers are privileged.
EOT
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  run|*[!a-z]*|'') usage >&2; exit 2 ;;
esac
part=$1
[ -f "$HERE/$part.sh" ] || { usage >&2; exit 2; }
keel=$(realpath "${2:?the binary of keel}")
[ -x "$keel" ] || { echo "run.sh: $2 is not a program" >&2; exit 1; }

logs=$(mktemp -d)
# shellcheck disable=SC2329
clean() {
  docker rm -f "${VERSIONS[@]/#/keel-access-}" >/dev/null 2>&1 || true
  rm -rf "$logs"
}
trap clean EXIT

answers() {
  local deadline=$((SECONDS + 90))
  until docker exec "$1" sh -c 'systemctl is-active multi-user.target && systemctl is-active ssh.service' \
    >/dev/null 2>&1; do
    if [ "$SECONDS" -ge "$deadline" ]; then
      echo "systemd or sshd of $1 does not answer"
      return 1
    fi
    sleep 1
  done
}

proves() {
  local name=$1 code=0
  while answers "$name"; do
    code=0
    timeout "$LIMIT" docker exec "$name" bash "/stand/$part.sh" || code=$?
    case $code in
      "$REBOOT") docker kill --signal SIGRTMIN+3 "$name" >/dev/null && timeout 90 docker wait "$name" >/dev/null ;;
      "$POWER_CUT") docker kill "$name" >/dev/null ;;
      *) return "$code" ;;
    esac || return 1
    docker start "$name" >/dev/null || return 1
  done
  return 1
}

on_debian() {
  local version=$1 name=keel-access-$1
  docker build -q -t "$name" - <<EOT || return 1
FROM $MIRROR/debian:$version
RUN apt-get update -q \\
  && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \\
    systemd systemd-sysv dbus login passwd procps sudo iproute2 openssh-server openssh-client \\
    postfix curl jq \\
  && postconf -e defer_transports=smtp inet_interfaces=loopback-only \\
  && rm -f /usr/sbin/policy-rc.d \\
  && systemctl mask getty.target
CMD ["/bin/sh", "-c", "mount --make-rshared / && cat /proc/sys/kernel/random/uuid >/etc/stand-boot-id && mount --bind /etc/stand-boot-id /proc/sys/kernel/random/boot_id && exec /sbin/init"]
EOT
  docker run -d --name "$name" --privileged --cgroupns=private --tmpfs /run \
    --volume "$keel:/usr/local/bin/keel:ro" --volume "$ROOT/deploy:/deploy:ro" \
    --volume "$HERE:/stand:ro" "$name" || return 1
  if proves "$name"; then
    echo "ok: $part on Debian $version"
    return
  fi
  echo "FAIL: $part on Debian $version"
  docker exec "$name" systemctl --no-pager --failed || true
  docker exec "$name" journalctl --no-pager -u ssh.service -u ssh.socket -u keel-privileged.service |
    grep -v ' outcome=ok' | tail -n 120 || true
  docker logs --tail 40 "$name" || true
  return 1
}

going=()
for version in "${VERSIONS[@]}"; do
  on_debian "$version" >"$logs/$version" 2>&1 &
  going+=("$!")
done
failed=0
for place in "${!VERSIONS[@]}"; do
  wait "${going[$place]}" || failed=1
  cat "$logs/${VERSIONS[$place]}"
done
exit "$failed"
