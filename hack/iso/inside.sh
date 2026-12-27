#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<EOF
usage: inside.sh <command>

Reads the installed system for hack/iso/vm.py: the facts the test compares.

  screen       the text on the first console, without line breaks
  key          the setup key in the journal of the current run of keel.service
  state        what keel-setup.service is doing
  facts        encoding of the database, sshd, boot mode, failed units
  setup <pw>   create the first administrator through the setup link
EOF
}

port=1500
keel=/opt/keel/bin/current

key() {
  local start
  start=$(systemctl show -p InvocationID --value keel.service)
  journalctl "_SYSTEMD_INVOCATION_ID=$start" --no-pager -o cat | { grep -oE 'kok_[0-9a-f]{64}' || true; } | tail -n 1
}

case ${1-} in
  screen) tr '\0' ' ' </dev/vcs1 ;;
  key) key ;;
  state)
    if [ -e /var/lib/keel-setup/done ]; then
      echo "done"
    elif [ -e /run/keel-setup/state ]; then
      cat /run/keel-setup/state
    else
      echo none
    fi
    ;;
  facts)
    echo "encoding=$(cd / && runuser -u postgres -- psql -X -d keel -qAt -c 'SHOW server_encoding')"
    echo "permitrootlogin=$(sshd -T | sed -n 's/^permitrootlogin //p')"
    echo "hostname=$(hostname)"
    echo "accounts=$(awk -F: '$2 ~ /^\$/ { print $1 }' /etc/shadow | tr '\n' ' ' | sed 's/ $//')"
    echo "version=$("$keel" --version)"
    echo "products=$(cd / && runuser -u keel -- "$keel" product list | tr '\n' ';')"
    echo "failed=$(systemctl list-units --failed --no-legend --plain | awk '{ print $1 }' | tr '\n' ' ')"
    echo "firmware=$([ -d /sys/firmware/efi ] && echo uefi || echo bios)"
    secure=$(od -An -tu1 -j4 -N1 /sys/firmware/efi/efivars/SecureBoot-* 2>/dev/null | tr -d ' ' || true)
    echo "secureboot=${secure:-0}"
    ;;
  setup)
    curl -sS -o /dev/null -w '%{http_code}\n' --cacert /var/lib/keel/tls/cert.pem -X POST -H 'Content-Type: application/json' \
      --data "{\"key\":\"$(key)\",\"login\":\"first\",\"password\":\"$2\"}" "https://127.0.0.1:$port/api/v1/call/keel.setup.admin"
    ;;
  *) usage >&2; exit 2 ;;
esac
