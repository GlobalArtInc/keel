#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
PANEL_PORT=${STAND_PANEL_PORT:-1500}
PANEL=mail.stand.test:$PANEL_PORT
READER=box@beta.test
MEM=${STAND_MEM:-4096}
CHANNEL=${STAND_CHANNEL:-https://dl.globalart.hu/keel}
CHANNEL_WAIT=${STAND_CHANNEL_WAIT:-300}
ROOT=../..
SIGNS_NOTHING=0.8.0-rc.75
SENDS_NOTHING=0.8.0-rc.90
READS_NOTHING=0.8.0-rc.97
KEEPS_NOTHING=0.8.0-rc.102
BEFORE=
SCENARIO=
KEEL_FILES=(bin/keel bin/deploy/install.sh bin/deploy/uninstall.sh bin/deploy/agent.yaml
  bin/deploy/systemd/keel-mail-filter.service bin/deploy/systemd/keel-webmail.service release.pub channel/version channel/beta/manifest.json)

usage() {
  cat <<EOF
usage: hack/mail-stand/run.sh <fresh | panel | update | sending | submit | sending-update | webmail | webmail-update |
                              boxes-update | --fetch |
                              --releases <directory>>

Boots a clean Debian 13 cloud image in QEMU as the containers stand does and proves the signer of
the mail that the programs of a server send, as the product panel sets it up.

fresh installs keel of this tree: which letters are signed, that every letter arrives whatever
happens to the signer, who may reach its socket and keys, and what the agent does with the keys and
the table when the panel user asks it: see fresh.sh.

panel installs keel of this tree with the products dns and panel and makes two accounts with a site and
a mail domain each: which letters the panel signs by itself, and what becomes of the keys, the records
and the table when a user, a key or a domain goes: see panel.sh.

update installs keel $SIGNS_NOTHING, a release without the signer, or the one \$STAND_BEFORE names, updates
it to keel of this tree and finishes the row Mail of the components, with letters on their way all
the time, and says that the domains made before it are signed then: see update.sh. The signed manifest
and the archive of that release are taken here first, from \$STAND_RELEASES if it has them and the
archive has the sha256 that the manifest names, else from the channel for up to $CHANNEL_WAIT s, and the
machine gets them from itself; its installer verifies the signature and the checksum as always.

sending installs keel of this tree: who may send from a mail program, over 465 and 587, and from which
address, and what the setup does beside a submission of somebody else: see sending.sh.

submit installs keel of this tree with the products dns and panel: which letters of a mail program are
signed, which From is refused, how many recipients an hour a mailbox has, the same for a letter written at
/webmail, and what happens while the signer or dovecot is away: see submit.sh.

sending-update installs keel $SENDS_NOTHING, a release whose mailboxes only receive, or the one
\$STAND_BEFORE names, updates it as update does and finishes the row Mail: see sending-update.sh.

webmail installs keel of this tree, reads a mailbox through /webmail of the panel and sends from there: what
reaches the mail client and what comes back, who reaches the socket it sends over, what its process may touch, what goes on while it is stopped, and what is there
after a reboot of the machine: see webmail.sh. Before the reboot a person signs in to it, reads a letter and
sends one with a file in Chromium, Firefox and WebKit of this machine, which needs the dependencies of frontend/, those browsers of playwright and the
name mail.stand.test for 127.0.0.1: see frontend/e2e/webmail/client.spec.ts. The socket the client sends over is
then turned off for the tests marked @reads-only, which find nothing to write with, and turned on again.

webmail-update installs keel $READS_NOTHING, a release whose mailboxes are not read in the browser, or the one
\$STAND_BEFORE names, updates it as update does, says that the update alone changes nothing of the mail and
finishes the row Mail: see webmail-update.sh.

boxes-update installs keel $KEEPS_NOTHING, a release whose client knows one mailbox and no settings, or the one
\$STAND_BEFORE names, lets postfix send over another server by hand, updates it as update does, says that
the mailbox is read and sends in the browser before the row Mail is finished and has a second one beside it
after that: see boxes-update.sh.

It needs \$STAND_KEEL, a directory with bin/ (the binary keel, built with the products dns and
panel and with webmail, and the directory deploy), channel/ (a release channel with that keel for the beta channel, and the file
version that names it) and release.pub, the key the channel is signed with. Output goes to
\$STAND_OUT: results.md and logs/. --fetch only downloads and verifies the image. --releases only puts the
files of the releases the updates start from into a directory that can serve as \$STAND_RELEASES.
EOF
}

archive_of() { printf 'keel-%s-x86_64-linux-musl.tar.zst' "$1"; }

is_whole() {
  local directory=$RELEASES/versions/$1 archive sum
  archive=$(archive_of "$1")
  [ -f "$directory/manifest.json" ] && [ -f "$directory/$archive" ] || return 1
  sum=$(jq -er '.payload | @base64d | fromjson | .sha256' "$directory/manifest.json") || return 1
  (cd "$directory" && printf '%s  %s\n' "$sum" "$archive" | sha256sum -c --strict --quiet)
}

download_release_file() {
  local to=$RELEASES/versions/$1/$2 url=$CHANNEL/versions/$1/$2 left status
  MISSED="the channel is not reachable: $url"
  while left=$((CHANNEL_DEADLINE - SECONDS)) && [ "$left" -gt 0 ]; do
    if status=$(curl -fsSL --proto '=https' --proto-redir '=https' --connect-timeout 15 \
      --max-time "$left" -w '%{http_code}' -o "$to.part" "$url"); then
      mv "$to.part" "$to"
      return
    fi
    case $status in
      [45]??) MISSED="the channel answers $status for $url" ;;
      2??) MISSED="the download broke off: $url" ;;
      *) MISSED="the channel is not reachable: $url" ;;
    esac
    [[ $status != 4?? ]] || break
    sleep 5
  done
  rm -f "$to.part"
  return 1
}

take_release() {
  if is_whole "$1"; then
    say "keel $1 is taken from $RELEASES"
    return
  fi
  mkdir -p "$RELEASES/versions/$1"
  say "downloading keel $1 from $CHANNEL"
  download_release_file "$1" manifest.json && download_release_file "$1" "$(archive_of "$1")" || return 1
  is_whole "$1" && return
  MISSED="the archive of keel $1 is not the one its manifest names: $CHANNEL"
  return 1
}

take_all_releases() {
  local version missed=
  CHANNEL_DEADLINE=$((SECONDS + CHANNEL_WAIT))
  for version in "$SIGNS_NOTHING" "$SENDS_NOTHING" "$READS_NOTHING" "$KEEPS_NOTHING"; do
    take_release "$version" || missed=$MISSED
  done
  [ -z "$missed" ] || die "$missed"
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --fetch) fetch_image; say "the image is cached under $CACHE"; exit 0 ;;
  --releases)
    [ -n "${2:-}" ] || { usage >&2; exit 2; }
    RELEASES=$2
    take_all_releases
    exit 0 ;;
  fresh|panel|update|sending|submit|sending-update|webmail|webmail-update|boxes-update) SCENARIO=$1 ;;
  *) usage >&2; exit 2 ;;
esac
case $SCENARIO in
  update) BEFORE=${STAND_BEFORE:-$SIGNS_NOTHING} ;;
  sending-update) BEFORE=${STAND_BEFORE:-$SENDS_NOTHING} ;;
  webmail-update) BEFORE=${STAND_BEFORE:-$READS_NOTHING} ;;
  boxes-update) BEFORE=${STAND_BEFORE:-$KEEPS_NOTHING} ;;
esac
for file in "${KEEL_FILES[@]}"; do
  [ -f "${STAND_KEEL:-}/$file" ] || die "\$STAND_KEEL has no $file"
done

OUT=${STAND_OUT:-$(mktemp -d)}
WORK=$(mktemp -d)
KEY=$WORK/id_ed25519
SEED=$WORK/seed.img
SERIAL=$WORK/serial.log
PIDFILE=$WORK/qemu.pid
RELEASE=$WORK/before
RELEASES=${STAND_RELEASES:-$WORK/releases}
CHANNEL_DEADLINE=0
MISSED=
mkdir -p "$OUT" "$CACHE"

cleanup() {
  stop_machine "$PIDFILE"
  rm -rf "$WORK"
}
trap cleanup EXIT

inside() { machine_ssh "$SSH_PORT" "$@"; }

release_before() {
  CHANNEL_DEADLINE=$((SECONDS + CHANNEL_WAIT))
  if ! take_release "$BEFORE"; then
    fail P0 "the files of keel $BEFORE" "$MISSED" | tee "$OUT/results.txt"
    render_results "Mail stand: $SCENARIO" "What broke"
    die "$MISSED"
  fi
  mkdir -p "$RELEASE/versions"
  cp -r "$RELEASES/versions/$BEFORE" "$RELEASE/versions/"
}

installer_of_the_release() {
  local tag=refs/tags/keel-v$BEFORE
  git -C "$ROOT" cat-file -e "$tag" 2>/dev/null \
    || git -C "$ROOT" fetch -q --depth 1 origin "$tag:$tag" || die "there is no $tag"
  git -C "$ROOT" show "$tag:deploy/install.sh"
}

copy_stand() {
  local kit=$WORK/kit part=bin
  mkdir -p "$kit"
  cp ./*.sh ./*.py ../containers-stand/lib.sh "$kit/"
  if [ -n "$BEFORE" ]; then
    part=channel
    cp "$STAND_KEEL/release.pub" "$kit/"
    installer_of_the_release >"$kit/install-before.sh"
    mv "$RELEASE" "$kit/before"
  fi
  tar -C "$kit" -cf - . | inside 'mkdir -p /root/stand && tar -C /root/stand --no-same-owner -xf -'
  tar -C "$STAND_KEEL" -cf - "$part" | inside 'tar -C /root/stand --no-same-owner -xf -'
}

require_virtualisation
[ -z "$BEFORE" ] || release_before
fetch_image
make_key
make_seed stand "$SEED"
boot_machine "$WORK/disk.qcow2" "$SEED" "$SERIAL" "$PIDFILE" "$MEM" \
  -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
  -device virtio-net-pci,netdev=n0
answers_ssh "$SSH_PORT" 5 "$!" || {
  serial_tail "$SERIAL"
  die "the machine did not answer over SSH within ${BOOT_WAIT}s"
}
copy_stand

run_inside() {
  inside "STAND_BEFORE=$BEFORE timeout 2400 bash /root/stand/$SCENARIO.sh $*" </dev/null 2>&1 \
    | tee -a "$OUT/transcript.log"
}

password_of_the_reader() {
  # shellcheck disable=SC2016
  inside 'bash -c '\''. /root/stand/work/passwords && printf %s "${PASSWORDS[$1]}"'\'' -- '"$READER" </dev/null
}
browses() {
  local password=$1
  shift
  (
    cd "$ROOT/frontend"
    env "KEEL_E2E_URL=https://$PANEL" "KEEL_E2E_MAIL_LOGIN=$READER" "KEEL_E2E_MAIL_PASSWORD=$password" \
      pnpm exec playwright test -c e2e/webmail/playwright.config.ts client "$@"
  )
}
turns_the_way_out() {
  inside "systemctl $1 keel-webmail-submit.socket && /opt/keel/bin/current panel setup mail" </dev/null \
    && eventually 30 curl -skfo /dev/null "https://$PANEL/webmail/"
}
reads_in_browsers() {
  local password way status=0
  password=$(password_of_the_reader) && [ -n "$password" ] || return 1
  inside -N -L "127.0.0.1:$PANEL_PORT:127.0.0.1:1500" </dev/null >"$OUT/tunnel.log" 2>&1 &
  way=$!
  eventually 15 curl -sko /dev/null "https://$PANEL/readyz" || status=1
  browses "$password" --grep-invert @reads-only || status=1
  turns_the_way_out "disable --now" || status=1
  browses "$password" --grep @reads-only || status=1
  turns_the_way_out enable || status=1
  pkill -P "$way" || status=1
  return "$status"
}

finished=1
: >"$OUT/transcript.log"
run_inside || finished=
refused=
if [ "$SCENARIO" = webmail ] && [ -n "$finished" ]; then
  reads_in_browsers 2>&1 | tee -a "$OUT/transcript.log" || refused=1
  if ! reboot_machine "$SSH_PORT" 5; then
    serial_tail "$SERIAL"
    die "the machine is not back within ${BOOT_WAIT}s after the reboot"
  fi
  say "the machine is back after the reboot"
  run_inside --after-reboot || finished=
fi
inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -
if [ "$SCENARIO" = webmail ] && [ -n "$finished" ]; then
  browsers="a person who reads a letter in Chromium, Firefox and WebKit, follows its link, sends one with a file and finds nothing to write with once the socket is off"
  if [ -z "$refused" ]; then
    ok W5 "$browsers" "it all works, and the policies refuse nothing"
  else
    fail W5 "$browsers" "it does not; see the transcript"
  fi >>"$OUT/results.txt"
fi
if [ -z "$finished" ]; then
  tail -n 80 "$OUT/logs/mail.log" || true
  printf 'FAIL E0 harness — %s.sh did not reach its end; see the logs\n' "$SCENARIO" \
    >>"$OUT/results.txt"
fi
render_results "Mail stand: $SCENARIO" "What broke"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS check(s) failed"
say "the stand finished; results in $OUT"
