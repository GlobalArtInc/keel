#!/usr/bin/env bash
set -Eeuo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repository=$(cd "$here/../.." && pwd)
. "$here/base.env"

usage() {
  cat <<EOF
usage: deploy/iso/build.sh <out.iso> [--cache <dir>]

Makes the installation ISO of Keel from the netinst image of Debian
$DEBIAN_VERSION: the signature of the Debian checksums and the checksum of the
image are verified, four installer steps and the preseed are appended to both
initrds, and the boot menu is replaced. The boot loader, the kernel and the
packages stay as Debian signed them. Needs curl, gpg, gpgv, xorriso, cpio, gzip
and dpkg-deb.
EOF
}

fail() {
  printf 'build.sh: %s\n' "$1" >&2
  exit 1
}

out=""
cache=""
while [ $# -gt 0 ]; do
  case $1 in
    --cache) [ $# -ge 2 ] || fail "--cache needs a directory"; cache=$2; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    -*) usage >&2; fail "unknown argument: $1" ;;
    *) [ -z "$out" ] || fail "one output file only"; out=$1; shift ;;
  esac
done
[ -n "$out" ] || { usage >&2; exit 2; }
for tool in curl gpg gpgv xorriso cpio gzip dpkg-deb sha256sum md5sum; do
  command -v "$tool" >/dev/null 2>&1 || fail "$tool is not installed"
done

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cache=${cache:-$work/cache}
mkdir -p "$cache" "$(dirname "$out")"

fetch() {
  curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -o "$1.part" "$2" && mv "$1.part" "$1"
}

fetch_debian() {
  local name=$1 file=$2
  fetch "$file" "https://cdimage.debian.org/debian-cd/$DEBIAN_VERSION/amd64/iso-cd/$name" \
    || fetch "$file" "https://cdimage.debian.org/cdimage/archive/$DEBIAN_VERSION/amd64/iso-cd/$name" \
    || fail "$name of Debian $DEBIAN_VERSION cannot be downloaded"
}

verify_base() {
  local home=$work/gnupg found
  fetch_debian SHA256SUMS "$work/SHA256SUMS"
  fetch_debian SHA256SUMS.sign "$work/SHA256SUMS.sign"
  fetch "$work/key.txt" "$DEBIAN_KEY_URL"
  install -d -m 0700 "$home"
  gpg --homedir "$home" --batch --quiet --import "$work/key.txt"
  found=$(gpg --homedir "$home" --batch --with-colons --list-keys | awk -F: '$1 == "pub" { want = 1 } $1 == "fpr" && want { print $10; want = 0 }')
  [ "$found" = "$DEBIAN_KEY_FINGERPRINT" ] \
    || fail "the key at $DEBIAN_KEY_URL has the fingerprint $found, not $DEBIAN_KEY_FINGERPRINT"
  gpg --homedir "$home" --batch --export "$DEBIAN_KEY_FINGERPRINT" >"$work/debian-cd.gpg"
  gpgv --keyring "$work/debian-cd.gpg" "$work/SHA256SUMS.sign" "$work/SHA256SUMS" \
    || fail "SHA256SUMS is not signed by the Debian CD signing key"
  grep -qxF "$DEBIAN_ISO_SHA256  $DEBIAN_ISO" "$work/SHA256SUMS" \
    || fail "SHA256SUMS does not name $DEBIAN_ISO with the pinned checksum"
  [ -f "$cache/$DEBIAN_ISO" ] || fetch_debian "$DEBIAN_ISO" "$cache/$DEBIAN_ISO"
  if ! printf '%s  %s\n' "$DEBIAN_ISO_SHA256" "$cache/$DEBIAN_ISO" | sha256sum -c --strict --quiet; then
    rm -f "$cache/$DEBIAN_ISO"
    fail "$DEBIAN_ISO does not match its checksum"
  fi
}

make_udeb() {
  local name=$1 root=$work/$1
  install -d -m 0755 "$root/DEBIAN"
  sed "s/@VERSION@/$version/" "$here/udeb/$name/control" >"$root/DEBIAN/control"
  install -m 0755 "$here/udeb/$name/postinst" "$root/DEBIAN/postinst"
  install -m 0644 "$here/udeb/$name/templates" "$root/DEBIAN/templates"
  install -D -m 0644 "$here/udeb/$name/templates" "$root/usr/share/keel-setup/$name.templates"
  dpkg-deb --root-owner-group -Zxz --build "$root" "$initrd/keel-iso/$name.udeb"
}

make_initrd() {
  local root=$work/keel-setup files file name
  install -d -m 0755 "$initrd/keel-iso"
  install -m 0644 "$here/preseed.cfg" "$initrd/preseed.cfg"

  install -D -m 0644 "$here/udeb/keel-setup/questions.sh" "$root/usr/lib/keel-setup/questions.sh"
  install -D -m 0755 "$here/udeb/keel-setup/prepare-target" "$root/usr/lib/keel-setup/prepare-target"
  install -D -m 0755 "$here/udeb/keel-setup/finish" "$root/usr/lib/finish-install.d/50keel-setup"
  install -D -m 0755 "$here/udeb/keel-setup/boot-disk" "$root/usr/lib/post-base-installer.d/50keel-boot-disk"
  files=$root/usr/share/keel-setup/target
  while IFS= read -r file; do
    install -D -m 0644 "$here/target/$file" "$files/$file"
  done < <(cd "$here/target" && find . -type f)
  install -D -m 0644 "$repository/deploy/install.sh" "$files/usr/local/lib/keel-setup/install.sh"
  find "$root" -type d -exec chmod 0755 {} +

  install -D -m 0644 "$here/udeb/keel-answers/answers.sh" "$work/keel-answers/usr/lib/keel-setup/answers.sh"
  for name in keel-answers keel-password keel-setup keel-disks; do
    make_udeb "$name"
  done
  (cd "$initrd" && find . -mindepth 1 | LC_ALL=C sort | cpio --quiet -o -H newc -R 0:0) | gzip -9n >"$work/keel.cpio.gz"
}

version=$(sed -nE 's/^version = "([^"]*)".*$/\1/p' "$repository/Cargo.toml" | head -n 1)
[ -n "$version" ] || fail "Cargo.toml names no version"
version=$(tr - '~' <<<"$version")
initrd=$work/initrd
install -d -m 0755 "$initrd"

verify_base
make_initrd

initrds=(install.amd/initrd.gz install.amd/gtk/initrd.gz)
image=$work/image
taken=$work/taken
install -d -m 0755 "$taken"
xorriso -osirrox on -indev "$cache/$DEBIAN_ISO" \
  -extract /install.amd/initrd.gz "$taken/text.gz" \
  -extract /install.amd/gtk/initrd.gz "$taken/graphical.gz" \
  -extract /md5sum.txt "$taken/md5sum.txt"
install -D -m 0644 "$taken/text.gz" "$image/install.amd/initrd.gz"
install -D -m 0644 "$taken/graphical.gz" "$image/install.amd/gtk/initrd.gz"
install -m 0644 "$taken/md5sum.txt" "$image/md5sum.txt"
for file in "${initrds[@]}"; do
  cat "$work/keel.cpio.gz" >>"$image/$file"
done
install -D -m 0644 "$here/boot/grub.cfg" "$image/boot/grub/grub.cfg"
install -D -m 0644 "$here/boot/isolinux.cfg" "$image/isolinux/isolinux.cfg"

changed=("${initrds[@]}" boot/grub/grub.cfg isolinux/isolinux.cfg)
maps=()
for file in "${changed[@]}"; do
  grep -vF "  ./$file" "$image/md5sum.txt" >"$image/md5sum.new"
  (cd "$image" && md5sum "./$file") >>"$image/md5sum.new"
  mv "$image/md5sum.new" "$image/md5sum.txt"
  maps+=(-map "$image/$file" "/$file")
done
maps+=(-map "$image/md5sum.txt" /md5sum.txt)

rm -f "$out"
xorriso -indev "$cache/$DEBIAN_ISO" -outdev "$out" -overwrite on "${maps[@]}" \
  -boot_image any replay -commit
xorriso -indev "$out" -report_el_torito plain -report_system_area plain
(cd "$(dirname "$out")" && sha256sum "$(basename "$out")" >"$(basename "$out").sha256")
printf 'made %s from %s\n' "$out" "$DEBIAN_ISO"
