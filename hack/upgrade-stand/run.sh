#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=hack/containers-stand/lib.sh
. ../containers-stand/lib.sh

SSH_PORT=${STAND_SSH_PORT:-2222}
MEM=${STAND_MEM:-4096}
CHANNELS=${STAND_CHANNELS:-https://dl.globalart.hu/keel https://astrum.globalart.hu/repository/keel-releases/keel}
KEEL_FILES=(release.pub channel/version channel/stable/manifest.json)

usage() {
  cat <<END
usage: hack/upgrade-stand/run.sh [--release <directory> | --help]

Boots a clean Debian 13 cloud image in QEMU as the containers stand does and proves the update of the
stable release named in the file stable, with its sha256, to keel of this tree and the way back: see
upgrade.sh. The signed manifest and the archive of that release come from \$STAND_STABLE if it has them,
else from the first of $CHANNELS that answers, and are refused when the sha256 of the archive is not the one of the file. The release
is installed by the install.sh of that archive.

It needs \$STAND_KEEL, a directory with channel/ (a release channel whose stable head is keel of this tree,
built with that key among its release keys, and the file version that names it) and release.pub, the key
the channel is signed with. Output goes to \$STAND_OUT: results.md, logs/ and backup/, the backup of the
panel that the stable release has made. --release only puts the files of the stable release into a
directory that can serve as \$STAND_STABLE.
END
}

read -r STABLE SHA256 <stable
ARCHIVE=keel-$STABLE-x86_64-linux-musl.tar.zst

sum_holds() { (cd "$1" && printf '%s  %s\n' "$SHA256" "$ARCHIVE" | sha256sum -c --strict --quiet); }

download() {
  local file=$1 to=$2 channel
  for channel in $CHANNELS; do
    say "downloading $channel/versions/$STABLE/$file"
    curl -fsSL --proto '=https' --proto-redir '=https' --connect-timeout 15 --max-time 600 \
      --retry 2 --retry-delay 10 --retry-all-errors -o "$to.part" "$channel/versions/$STABLE/$file" \
      && mv "$to.part" "$to" && return
  done
  return 1
}

take_release() {
  local to=$1/versions/$STABLE file
  mkdir -p "$to"
  for file in manifest.json "$ARCHIVE"; do
    [ -f "$to/$file" ] && continue
    download "$file" "$to/$file" || die "could not download $file of keel $STABLE"
  done
  sum_holds "$to" || die "the archive of keel $STABLE does not have the sha256 of the file stable"
  [ "$(jq -er '.payload | @base64d | fromjson | .sha256' "$to/manifest.json")" = "$SHA256" ] \
    || die "the manifest of keel $STABLE names another sha256 than the file stable"
}

case "${1:-}" in
  '') ;;
  -h|--help) usage; exit 0 ;;
  --release)
    [ -n "${2:-}" ] || { usage >&2; exit 2; }
    take_release "$2"
    exit 0 ;;
  *) usage >&2; exit 2 ;;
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
RELEASES=${STAND_STABLE:-$WORK/releases}
mkdir -p "$OUT" "$CACHE"

cleanup() {
  stop_machine "$PIDFILE"
  rm -rf "$WORK"
}
trap cleanup EXIT

inside() { machine_ssh "$SSH_PORT" "$@"; }

copy_stand() {
  local kit=$WORK/kit
  mkdir -p "$kit/channel/versions"
  cp ./*.sh stable ../containers-stand/lib.sh "$kit/"
  cp "$STAND_KEEL/release.pub" "$kit/"
  cp -r "$STAND_KEEL/channel/." "$kit/channel/"
  cp -r "$RELEASES/versions/$STABLE" "$kit/channel/versions/"
  tar -I zstd -xOf "$RELEASES/versions/$STABLE/$ARCHIVE" deploy/install.sh >"$kit/install-stable.sh"
  tar -C "$kit" -cf - . | inside 'mkdir -p /root/stand && tar -C /root/stand --no-same-owner -xf -'
}

require_virtualisation
take_release "$RELEASES"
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

finished=1
inside 'timeout 2700 bash /root/stand/upgrade.sh' </dev/null 2>&1 | tee "$OUT/transcript.log" || finished=
inside 'tar -C /root/stand/out -cf - .' </dev/null | tar -C "$OUT" -xf -
if [ -z "$finished" ]; then
  printf 'FAIL E0 harness — upgrade.sh did not reach its end; see the logs\n' >>"$OUT/results.txt"
fi
render_results "Upgrade stand: keel $STABLE to keel of this tree and back" "What broke"
[ "$STAND_FAILS" -eq 0 ] || die "$STAND_FAILS check(s) failed"
say "the stand finished; results in $OUT"
