#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<END
usage: upgrade.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it lib.sh, stable, channel/, a
release channel with the stable release and, as its stable head, keel of this tree, release.pub, the key
that head is signed with, and install-stable.sh, the installer of the stable release.

The stable release is installed with the products panel and dns by its own installer, from this machine.
It is filled through its API (see seed.sh), proved as it is and backed up. Then it is updated as a person
does it, with keel update check and keel update apply, the root unit taking the key of the run, and proved
again; then keel privileged update rollback returns to the stable release, which is proved once more: see
checks.sh. A check that fails prints what it got and the end of the journal, without passwords and keys.
END
}

case "${1:-}" in
  '') ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

mkdir -p out/logs out/backup work
export STAND_LOG=$PWD/out/logs/stand.log
# shellcheck source=hack/containers-stand/lib.sh
. ./lib.sh
export DEBIAN_FRONTEND=noninteractive

read -r STABLE _ <stable
AFTER=$(cat channel/version)
KEEL=/opt/keel/bin/current
PANEL=https://127.0.0.1:1500
CURRENT_COOKIE=__Host-Http-keel_session
CERT=/var/lib/keel/tls/cert.pem
OFFER=/srv/upgrade-stand
OFFER_PORT=8475
DROP_IN=/etc/systemd/system/keel-update.service.d/stand.conf
BACKUP=/var/lib/keel/backups/panel-$STABLE.tar.zst
UNITS=(-u keel.service -u keel-privileged.service -u keel-update.service)
: >work/secrets

redaction() {
  printf 's|kok_[0-9a-f]\\{16,\\}|[redacted]|g\n'
  printf 's|\\(keel_session=\\)[^; "]*|\\1[redacted]|g\n'
  sed 's/.*/s|&|[redacted]|g/' work/secrets
}
redact() { sed -f <(redaction); }
scrub() {
  local file
  for file in out/logs/*.log out/results.txt; do
    [ ! -f "$file" ] || sed -i -f <(redaction) "$file"
  done
}
trap scrub EXIT

shows_failure() {
  {
    printf -- '--- what check %s got\n' "$1"
    tail -n 40 work/answer
    printf -- '--- the end of the journal of keel\n'
    journalctl "${UNITS[@]}" --no-pager -n 40 -o short-iso
    printf -- '---\n'
  } | redact >&2
}

must() {
  local number=$1 what=$2
  shift 2
  if "$@" >work/answer 2>&1; then
    redact <work/answer >>"$STAND_LOG"
    ok "$number" "$what" "it does"
  else
    redact <work/answer >>"$STAND_LOG"
    fail "$number" "$what" "it does not"
    shows_failure "$number"
    return 1
  fi
}
prove() { must "$@" || true; }

as_keel() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" "$@"); }
ctl() { as_keel ctl "$@" --out json 2>>"$STAND_LOG"; }

calls() {
  local jar=$1 function=$2
  curl -sS -m 30 --cacert "$CERT" -b "$jar" -c "$jar" -H 'Content-Type: application/json' \
    --data-binary @- "$PANEL/api/v1/call/$function"
}

panel_says() {
  local ready version
  ready=$(curl -s -m 10 -o /dev/null -w '%{http_code}' --cacert "$CERT" "$PANEL/readyz") || true
  version=$(curl -s -m 10 --cacert "$CERT" "$PANEL/api/v1/boot" | jq -r '.keel.version') || true
  printf '/readyz answers %s, /api/v1/boot names %s, %s is expected\n' "$ready" "$version" "$1"
  [ "$ready" = 200 ] && [ "$version" = "$1" ]
}

is_on() {
  local version=$1 pid running unit
  pid=$(systemctl show --value --property MainPID keel.service)
  running=$(readlink "/proc/$pid/exe") || true
  unit=$(systemctl is-active keel-update.service) || true
  printf 'keel --version: %s; the service runs %s; keel-update.service is %s\n' \
    "$("$KEEL" --version)" "$running" "$unit"
  [ "$("$KEEL" --version)" = "keel $version" ] && [ "$running" = "/opt/keel/versions/$version/keel" ] \
    && [ "$unit" = inactive ] && panel_says "$version" && ctl keel.account.list
}

prepares_machine() {
  cloud-init status --wait || true
  hostnamectl set-hostname stand.test && printf '127.0.1.1 stand.test stand\n' >>/etc/hosts \
    && apt-get -o DPkg::Lock::Timeout=300 update -q \
    && apt-get -o DPkg::Lock::Timeout=300 install -y -q --no-install-recommends \
      jq curl openssl bind9-dnsutils
}

offers_the_channel() {
  mkdir -p "$OFFER" && cp -r channel release.pub "$OFFER/" && chmod -R a+rX "$OFFER" \
    && systemd-run --quiet --unit=stand-channel /usr/bin/python3 -I -m http.server \
      --bind 127.0.0.1 --directory "$OFFER/channel" "$OFFER_PORT" \
    && eventually 30 curl -fsS -m 5 -o /dev/null "http://127.0.0.1:$OFFER_PORT/versions/$STABLE/manifest.json"
}

installs_the_stable_release() {
  offers_the_channel || return 1
  if ! bash install-stable.sh --product panel,dns --listen 127.0.0.1:1500 --yes --version "$STABLE" \
    --channel-url "http://127.0.0.1:$OFFER_PORT" --insecure-rehearsal-channel >work/install.log 2>&1; then
    tail -n 40 work/install.log
    return 1
  fi
  eventually 60 is_on "$STABLE"
}

backs_the_panel_up() {
  runuser -u keel -- mkdir -p "${BACKUP%/*}" && as_keel backup --out "$BACKUP" \
    && cp "$BACKUP" "out/backup/panel-backup-$STABLE.tar.zst"
}

is_offered_the_update() {
  local answer
  answer=$(as_keel update check --out json) || true
  printf '%s\n' "$answer"
  jq -e --arg from "$STABLE" --arg to "$AFTER" \
    '.data.running == $from and .data.available == $to and .data.allowed == true' <<<"$answer"
}

applies_the_update() {
  local answer
  mkdir -p "${DROP_IN%/*}"
  cat >"$DROP_IN" <<END
[Service]
ExecStart=
ExecStart=$KEEL privileged update --from-request --channel-url http://127.0.0.1:$OFFER_PORT/ --insecure-rehearsal-channel --release-key $OFFER/release.pub
END
  systemctl daemon-reload || return 1
  answer=$(as_keel update apply --wait --out json) || true
  printf '%s\n' "$answer"
  jq -e --arg to "$AFTER" '.data.state == "done" and .data.result.to == $to' <<<"$answer" \
    && eventually 300 is_on "$AFTER"
}

rolls_back() {
  rm -f "$DROP_IN" && systemctl daemon-reload && "$KEEL" privileged update rollback \
    && eventually 300 is_on "$STABLE"
}

# shellcheck source=hack/upgrade-stand/seed.sh
. ./seed.sh
# shellcheck source=hack/upgrade-stand/checks.sh
. ./checks.sh

scenario() {
  local mark
  must P1 "a clean Debian 13 gets what the stand needs" prepares_machine || return 0
  must P2 "install.sh of keel $STABLE installs the products panel and dns" installs_the_stable_release \
    || return 0
  seeds || return 0
  proves B "$STABLE"
  prove K1 "keel backup of keel $STABLE" backs_the_panel_up
  must K2 "the state before the update is written down" remembers || return 0

  must U0 "keel update check offers keel $AFTER and allows it" is_offered_the_update || return 0
  mark=$(date +%s)
  must U1 "keel update apply ends and keel $AFTER runs" applies_the_update || return 0
  proves U "$AFTER"
  stays_quiet U "$mark"

  mark=$(date +%s)
  must R0 "keel privileged update rollback returns to keel $STABLE" rolls_back || return 0
  proves R "$STABLE"
  stays_quiet R "$mark"
}

scenario | tee -a out/results.txt
