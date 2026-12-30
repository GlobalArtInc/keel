#!/usr/bin/env bash
set -euo pipefail

MIRROR=${STAND_MIRROR:-mirror.gcr.io/library}
LOG=$(mktemp)

usage() {
  cat <<EOT
usage: hack/jobs-stand/run.sh <test-binary>

Runs the jobs of the agent against the systemd of Debian 12 and of Debian 13. Each runs as a
container with systemd as its first process and Postfix beside it, and tests/jobs_systemd.rs of
keel-host-agent, built for x86_64-unknown-linux-musl, runs in it as root. It needs docker and a
machine nobody works on: the containers are privileged.
EOT
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  '') usage >&2; exit 2 ;;
esac
binary=$(realpath "$1")
[ -x "$binary" ] || { echo "run.sh: $1 is not a program" >&2; exit 1; }

started=()
clean() {
  rm -f "$LOG"
  [ "${#started[@]}" -eq 0 ] || docker rm -f "${started[@]}" >/dev/null || true
}
trap clean EXIT

answers() {
  local name=$1 deadline=$((SECONDS + 90))
  until docker exec "$name" sh -c 'systemctl list-units >/dev/null && postfix status' >/dev/null 2>&1; do
    if [ "$SECONDS" -ge "$deadline" ]; then
      echo "systemd or Postfix of $name does not answer"
      return 1
    fi
    sleep 1
  done
}

proves() {
  local name=$1
  answers "$name" || return 1
  docker exec "$name" systemctl --version || return 1
  docker exec "$name" test -g /usr/sbin/postdrop || return 1
  timeout 900 docker exec "$name" /jobs --ignored --test-threads=1 --show-output | tee "$LOG" || return 1
  grep -q '^test result: ok\. [1-9]' "$LOG"
}

on_debian() {
  local version=$1 name=keel-jobs-$1 status=0
  docker build -q -t "$name" - <<EOT || return 1
FROM $MIRROR/debian:$version
RUN apt-get update -q \\
  && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \\
    systemd systemd-sysv dbus login passwd procps postfix \\
  && postconf -e defer_transports=smtp inet_interfaces=loopback-only \\
  && systemctl mask getty.target
CMD ["/bin/sh", "-c", "mount --make-rshared / && exec /sbin/init"]
EOT
  docker run -d --name "$name" --privileged --cgroupns=private --tmpfs /run \
    --volume "$binary:/jobs:ro" "$name" || return 1
  started+=("$name")
  if proves "$name"; then
    echo "ok: the jobs of the agent on Debian $version"
  else
    status=1
    echo "FAIL: the jobs of the agent on Debian $version"
    docker exec "$name" systemctl --no-pager --failed || true
    docker exec "$name" journalctl --no-pager -n 120 || true
    docker logs --tail 40 "$name" || true
  fi
  return "$status"
}

failed=0
for version in 12 13; do
  on_debian "$version" || failed=1
done
exit "$failed"
