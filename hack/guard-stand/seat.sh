#!/usr/bin/env bash
set -euo pipefail

MIRROR=${STAND_MIRROR:-mirror.gcr.io/library}
TERMINAL=tty9
PROOF=a_login_session_on_a_console_is_known_to_be_one

usage() {
  cat <<EOF
usage: hack/guard-stand/seat.sh <test-binary>

Asks the login manager of Debian 12 and of Debian 13 the way keel guard keep does. Each runs
as a container with systemd as its first process, and the test tests/seat.rs of
keel-guard-agent, built for x86_64-unknown-linux-musl, runs in a login session on
/dev/$TERMINAL of it. It needs docker and a machine nobody works on: the containers are
privileged.
EOF
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  '') usage >&2; exit 2 ;;
esac
binary=$(realpath "$1")
[ -x "$binary" ] || { echo "seat.sh: $1 is not a program" >&2; exit 1; }
[ -c "/dev/$TERMINAL" ] || { echo "seat.sh: this machine has no /dev/$TERMINAL" >&2; exit 1; }

started=()
clean() { [ "${#started[@]}" -eq 0 ] || docker rm -f "${started[@]}" >/dev/null || true; }
trap clean EXIT

answers() {
  local name=$1 deadline=$((SECONDS + 60))
  until docker exec "$name" loginctl list-sessions >/dev/null 2>&1; do
    if [ "$SECONDS" -ge "$deadline" ]; then
      echo "the login manager of $name does not answer"
      return 1
    fi
    sleep 1
  done
}

proves() {
  local name=$1 said
  answers "$name" || return 1
  docker exec "$name" loginctl --version || return 1
  timeout 60 docker exec "$name" systemd-run --wait --unit=seat \
    --property=User=root --property=PAMName=login \
    --property="TTYPath=/dev/$TERMINAL" --property=StandardInput=tty \
    --property=StandardOutput=file:/seat.log --property=StandardError=file:/seat.log \
    --setenv="SEAT_TERMINAL=$TERMINAL" /seat --ignored --exact "$PROOF" || return 1
  said=$(docker exec "$name" cat /seat.log) || return 1
  grep -q '^test result: ok\. 1 passed' <<<"$said"
}

on_debian() {
  local version=$1 name=keel-seat-$1 status=0
  docker build -q -t "$name" - <<EOF || return 1
FROM $MIRROR/debian:$version
RUN apt-get update -q \\
  && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \\
    systemd systemd-sysv libpam-systemd dbus login \\
  && systemctl mask getty.target
CMD ["/sbin/init"]
EOF
  docker run -d --name "$name" --privileged --cgroupns=private --tmpfs /run \
    --volume "$binary:/seat:ro" "$name" || return 1
  started+=("$name")
  if proves "$name"; then
    echo "ok: the console of Debian $version is known"
  else
    status=1
    echo "FAIL: the console of Debian $version is not known"
    docker exec "$name" cat /seat.log || true
    docker exec "$name" journalctl --no-pager -n 80 || true
    docker logs --tail 40 "$name" || true
  fi
  return "$status"
}

failed=0
for version in 12 13; do
  on_debian "$version" || failed=1
done
exit "$failed"
