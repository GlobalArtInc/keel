#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)

usage() {
  cat <<EOF
usage: hack/node-stand/release.sh <keel binary> <keel-release binary> <out>

Makes the rehearsal channel of the node stand out of one binary of keel, signed with a key
made for this run, through hack/release.py --dry-run, so that an archive carries what the
one of a release carries.

V1 to V4 are the version of the binary with the last digit of its third number set to s, s+1,
s+2 and s+3, where s is that digit capped at 6: the version string is replaced by one of the
same length, so the length of the binary stays. V3 is broken on purpose: its keel is a shell
script that prints its version, hands agent check to the installed V2 and exits 1 for
everything else. V1, V2 and V4 work. Every release asks for V1 as the least version to upgrade
from.

<out>/channel is what a server reads, <out>/keys/release.pub the key it verifies with and
<out>/versions.env names V1, V2, V3 and V4. <out>/keys/release.key stays on the runner.
EOF
}

die() { printf '%s: %s\n' "${0##*/}" "$1" >&2; exit 1; }

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
esac
[ $# -eq 3 ] || { usage >&2; exit 2; }
keel=$(realpath "$1")
tool=$(realpath "$2")
mkdir -p "$3"
out=$(realpath "$3")

said=$("$keel" --version) || die "$keel does not run"
built=${said#keel }
[[ $built =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)(-[0-9A-Za-z.-]+)?$ ]] || die "$keel names no version: \"$said\""
major=${BASH_REMATCH[1]} minor=${BASH_REMATCH[2]} patch=${BASH_REMATCH[3]} pre=${BASH_REMATCH[4]}
digit=${patch: -1}
[ "$digit" -le 6 ] || digit=6
versions=()
for step in 0 1 2 3; do
  versions+=("$major.$minor.${patch%?}$((digit + step))$pre")
done
v1=${versions[0]} v2=${versions[1]} v3=${versions[2]} v4=${versions[3]}
for version in "${versions[@]}"; do
  [ ${#version} -eq ${#built} ] \
    || die "$version is not as long as $built, so it cannot be written into the binary"
done

mkdir -p "$out/bin/$v1" "$out/bin/$v2" "$out/bin/$v3" "$out/bin/$v4" "$out/keys"
chmod 0700 "$out/keys"

for version in "$v1" "$v2" "$v4"; do
  if [ "$version" = "$built" ]; then
    cp "$keel" "$out/bin/$version/keel"
  else
    python3 -I - "$keel" "$out/bin/$version/keel" "$built" "$version" <<'PY'
import sys

source, target, old, new = sys.argv[1:]
with open(source, "rb") as handle:
    content = handle.read()
found = content.count(old.encode())
if found == 0:
    sys.exit(f"{source} does not carry the string {old}")
content = content.replace(old.encode(), new.encode())
if old.encode() in content:
    sys.exit(f"the string {old} is still in the binary of {new}")
with open(target, "wb") as handle:
    handle.write(content)
print(f"{new}: replaced {found} occurrences of {old}")
PY
  fi
  chmod 0755 "$out/bin/$version/keel"
  said=$("$out/bin/$version/keel" --version) || die "the binary of $version does not run"
  [ "$said" = "keel $version" ] || die "the binary of $version prints \"$said\""
  [ "$(wc -c <"$out/bin/$version/keel")" -eq "$(wc -c <"$keel")" ] \
    || die "the binary of $version has another length than the one of $built"
done

cat >"$out/bin/$v3/keel" <<END
#!/bin/sh
if [ "\$1" = --version ]; then
  echo "keel $v3"
  exit 0
fi
if [ "\$1" = agent ] && [ "\$2" = check ]; then
  exec /opt/keel/versions/$v2/keel "\$@"
fi
echo "keel $v3 does not start: it is broken on purpose" >&2
exit 1
END
chmod 0755 "$out/bin/$v3/keel"
[ "$("$out/bin/$v3/keel" --version)" = "keel $v3" ] || die "the script of $v3 does not print its version"

"$tool" keygen --out "$out/keys" --comment "node stand" >/dev/null
printf '{ "contract": 1, "min_upgrade_from": "%s" }\n' "$v1" >"$out/channel.json"
printf 'rehearsal release of the node stand\n' >"$out/notes.txt"
for version in "${versions[@]}"; do
  python3 "$root/hack/release.py" \
    --tag "keel-v$version" \
    --binary "$out/bin/$version/keel" \
    --keel-release "$tool" \
    --key "$out/keys/release.key" \
    --verify-key "$out/keys/release.pub" \
    --release-key-file "$out/keys/release.pub" \
    --channel-file "$out/channel.json" \
    --notes-file "$out/notes.txt" \
    --zstd-level 3 \
    --dry-run --out "$out/channel"
  rm -f "$out/bin/$version/keel"
done
printf 'V1=%s\nV2=%s\nV3=%s\nV4=%s\n' "$v1" "$v2" "$v3" "$v4" >"$out/versions.env"
