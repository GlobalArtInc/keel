#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

keel=${1:-}
problems=0
workflow=.github/workflows/release.yml
ci_workflow=.github/workflows/ci.yml
channel_file=crates/release/channel.json
units=(keel.service keel-privileged.service keel-update.path keel-update.service)

usage() {
  echo "usage: hack/check-release.sh [path/to/keel]" >&2
  echo "  without a path the binary is built with cargo build -p keel-bin" >&2
  echo "  with KEEL_RELEASE_KEY in the environment the manifests are signed with it and verified" >&2
  echo "  with the compiled release keys; otherwise a rehearsal pair is generated, and only then, on" >&2
  echo "  Linux on x86_64, is the packaged restic run: it could read the key of the releases" >&2
  echo "  the files of hack/tools.json are downloaded; with KEEL_RELEASE_TOOLS_DIR naming a directory" >&2
  echo "  that holds them under their published names nothing is" >&2
}

problem() {
  echo "problem: $1" >&2
  problems=$((problems + 1))
}

check() {
  local name=$1
  shift
  if "$@"; then
    echo "ok: $name"
  else
    problem "$name"
  fi
}

fails_with() {
  local pattern=$1 output
  shift
  if output=$("$@" 2>&1); then
    echo "  succeeded instead of failing" >&2
    return 1
  fi
  if ! grep -qF -- "$pattern" <<<"$output"; then
    echo "  failed for another reason: $output" >&2
    return 1
  fi
}

case "${keel:-}" in
  -h|--help) usage; exit 0 ;;
esac

if [ -z "$keel" ]; then
  cargo build -p keel-bin
  keel="${CARGO_TARGET_DIR:-target}/debug/keel"
fi
if [ ! -x "$keel" ]; then
  echo "$keel is not an executable binary" >&2
  exit 2
fi
for tool in python3 zstd tar; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "$tool is not installed" >&2
    exit 2
  fi
done
keel=$(cd "$(dirname "$keel")" && pwd)/$(basename "$keel")

check "bash -n hack/check-release.sh" bash -n hack/check-release.sh
check "hack/release.py is executable" test -x hack/release.py
check "hack/release.py parses" python3 -c 'import ast, sys; ast.parse(open(sys.argv[1]).read(), sys.argv[1])' hack/release.py
check "hack/release.py --help prints the usage" bash -c 'python3 hack/release.py --help | grep -q "^usage: hack/release.py"'
check "hack/notices.py is executable" test -x hack/notices.py
check "hack/notices.py --help prints the usage" bash -c 'python3 -B hack/notices.py --help | grep -q "^usage: hack/notices.py"'
if command -v shellcheck >/dev/null 2>&1; then
  check "shellcheck" shellcheck -s bash -S warning hack/check-release.sh
else
  echo "shellcheck is not installed; skipped"
fi
if command -v actionlint >/dev/null 2>&1; then
  check "actionlint $workflow" actionlint "$workflow"
else
  echo "actionlint is not installed; the trigger of $workflow is checked by the tests of keel-release"
fi
check "$workflow runs hack/release.py with the tag, the musl binary and the keel-release it built" grep -qF 'python3 hack/release.py --tag "$GITHUB_REF_NAME" --binary target/x86_64-unknown-linux-musl/release/keel --keel-release target/debug/keel-release' "$workflow"
check "$workflow builds keel-release in a step that holds neither of the two secrets, before the step that does" test "$(sed -n '/- name: Build keel-release/,/- name: Sign, upload and read back the release/p' "$workflow" | grep -c 'secrets\.KEEL_RELEASE\|env:')" = "0"
check "$workflow hands each of the two secrets to one step" test "$(grep -c 'secrets.KEEL_RELEASE_KEY\|secrets.KEEL_RELEASE_ASTRUM_PASSWORD' "$workflow")" = "2"
refresh_workflow=.github/workflows/refresh-channel.yml
check "$refresh_workflow runs hack/release.py --refresh for both channels with the keel-release it built" test "$(grep -cE 'run: python3 hack/release.py --refresh (stable|beta) --keel-release target/debug/keel-release$' "$refresh_workflow")" = "2"
check "$refresh_workflow builds keel-release in a step that holds no secret" test "$(sed -n '/- name: Build keel-release/,/- name: Refresh the stable head/p' "$refresh_workflow" | grep -c 'secrets\.\|env:')" = "0"
check "$refresh_workflow and $workflow share one concurrency group" test "$(grep -h -A1 '^concurrency:' "$refresh_workflow" "$workflow" | grep -c 'group: release-channel$')" = "2"
check "$refresh_workflow hands each of the two secrets to both steps" test "$(grep -c 'secrets.KEEL_RELEASE_KEY\|secrets.KEEL_RELEASE_ASTRUM_PASSWORD' "$refresh_workflow")" = "4"
check "$refresh_workflow runs on a schedule and by hand" grep -qE '^  workflow_dispatch:$' "$refresh_workflow"
if command -v actionlint >/dev/null 2>&1; then
  check "actionlint $refresh_workflow" actionlint "$refresh_workflow"
fi
restic_job=$(sed -n '/^  restic:$/,/^  [a-z-]*:$/p' "$ci_workflow")
check "$ci_workflow runs the restic of hack/release.py" grep -qF 'env -i "$RUNNER_TEMP/restic" version' <<<"$restic_job"
check "$ci_workflow runs it in a job that names no secret, keeps no token and builds nothing" test "$(grep -cE 'secrets|github\.token|cargo' <<<"$restic_job") $(grep -cE '^          persist-credentials: false$' <<<"$restic_job")" = "0 1"
check "$workflow refuses a tag without an annotation" grep -qF 'git cat-file -t "$GITHUB_REF_NAME"' "$workflow"
check "$workflow checks the binary against the tag" grep -qF 'expected="keel ${GITHUB_REF_NAME#keel-v}"' "$workflow"

version=$(sed -nE 's/^version = "(.*)"$/\1/p' Cargo.toml | head -n 1)
check "Cargo.toml names the workspace version" test -n "$version"
core=${version%%-*}
patch=${core##*.}
if [ "$version" = "$core" ]; then
  version_channel=stable
  other_channel=beta
  other_version="${core%.*}.$((patch + 1))-beta.1"
  stable_version=$version
  beta_version=$other_version
else
  version_channel=beta
  other_channel=stable
  other_version=$core
  stable_version=$other_version
  beta_version=$version
fi
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=$tmp/channel
mkdir -p "$out"
printf 'Release %s of the rehearsal.\n\nWith a second paragraph.\n' "$version" > "$tmp/notes.txt"

rehearsal_pub=""
if [ -n "${KEEL_RELEASE_KEY:-}" ]; then
  echo "KEEL_RELEASE_KEY is set; the manifests are verified with the compiled release keys"
else
  cargo run -q -p keel-release -- keygen --out "$tmp/keys" --comment "release rehearsal" >/dev/null
  rehearsal_pub=$tmp/keys/release.pub
  KEEL_RELEASE_KEY=$(cat "$tmp/keys/release.key")
  export KEEL_RELEASE_KEY
  echo "KEEL_RELEASE_KEY is not set; a rehearsal pair verifies the manifests"
fi

read -r tool_version tool_url < <(python3 -c 'import json; tool = json.load(open("hack/tools.json"))["restic"]; print(tool["version"], tool["linux_amd64"]["url"])')
tool_archive=${tool_url##*/}
tools_dir=${KEEL_RELEASE_TOOLS_DIR:-}
if [ -z "$tools_dir" ]; then
  tools_dir=$tmp/tools
  mkdir -p "$tools_dir"
  python3 -B -c 'import pathlib, sys; sys.path.insert(0, "hack"); import release; pathlib.Path(sys.argv[2]).write_bytes(release.download("restic", sys.argv[1]))' "$tool_url" "$tools_dir/$tool_archive"
fi

dry_run() {
  bare_dry_run --tools-dir "$tools_dir" "$@"
}

bare_dry_run() {
  if [ -n "$rehearsal_pub" ]; then
    python3 hack/release.py --binary "$keel" --notes-file "$tmp/notes.txt" --zstd-level 3 --dry-run --out "$out" --verify-key "$rehearsal_pub" "$@"
  else
    python3 hack/release.py --binary "$keel" --notes-file "$tmp/notes.txt" --zstd-level 3 --dry-run --out "$out" "$@"
  fi
}

verify() {
  if [ -n "$rehearsal_pub" ]; then
    cargo run -q -p keel-release -- verify "$1" --key "$rehearsal_pub"
  else
    cargo run -q -p keel-release -- verify "$1"
  fi
}

verify_quietly() {
  verify "$1" >/dev/null
}

verify_head() {
  if [ -n "$rehearsal_pub" ]; then
    cargo run -q -p keel-release -- verify "$1" --head --key "$rehearsal_pub"
  else
    cargo run -q -p keel-release -- verify "$1" --head
  fi
}

verify_head_quietly() {
  verify_head "$1" >/dev/null
}

refresh_dry_run() {
  local channel=$1 dir=$2
  shift 2
  if [ -n "$rehearsal_pub" ]; then
    python3 hack/release.py --refresh "$channel" --dry-run --out "$dir" --verify-key "$rehearsal_pub" "$@"
  else
    python3 hack/release.py --refresh "$channel" --dry-run --out "$dir" "$@"
  fi
}

payload_text() {
  python3 -c 'import base64, json, sys; sys.stdout.write(base64.b64decode(json.load(open(sys.argv[1]))["payload"]).decode())' "$1"
}

expiry_of() {
  payload_text "$1" | python3 -c 'import json, sys; print(json.load(sys.stdin).get("expires_at", ""))'
}

without_expiry() {
  payload_text "$1" | sed -E 's/"expires_at": [0-9]+/"expires_at": N/'
}

same_but_expiry() {
  python3 -c '
import base64, json, sys
def load(path):
    document = json.loads(base64.b64decode(json.load(open(path))["payload"]))
    document.pop("expires_at", None)
    return document
sys.exit(0 if load(sys.argv[1]) == load(sys.argv[2]) else 1)
' "$1" "$2"
}

tampered_copy() {
  python3 -c '
import base64, json, sys
envelope = json.load(open(sys.argv[1]))
payload = bytearray(base64.b64decode(envelope["payload"]))
position = payload.index(b"1")
payload[position] = ord("2")
envelope["payload"] = base64.b64encode(bytes(payload)).decode()
json.dump(envelope, open(sys.argv[2], "w"))
' "$1" "$2"
}

within() {
  local value=$1 low=$2 high=$3
  [ "$value" -ge "$low" ] && [ "$value" -le "$high" ]
}

field() {
  python3 -c 'import json, sys; value = json.load(open(sys.argv[1]))[sys.argv[2]]; print(value if isinstance(value, str) else json.dumps(value))' "$tmp/payload.json" "$1"
}

channel_value() {
  python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$channel_file" "$1"
}

sha256_hex() {
  python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$1"
}

dry_run_version() {
  bare_dry_run --tag "keel-v$version" > "$tmp/version.log"
}

without_network() {
  https_proxy=http://127.0.0.1:9 no_proxy='' "$@"
}

dry_run_from_environment() {
  KEEL_RELEASE_TOOLS_DIR=$tools_dir without_network bare_dry_run "$@"
}

version_of_tool() {
  if [ -z "$rehearsal_pub" ]; then
    echo "the key of the releases is in the environment; $1 is not run" >&2
    return 1
  fi
  env -i "$1" version
}

with_the_key_of_the_releases() {
  local rehearsal_pub=""
  "$@"
}

download_cases() {
  python3 -B - <<'PYTHON'
import bz2, hashlib, http.client, io, sys, urllib.request
sys.path.insert(0, "hack")
import release

elf = bytearray(64)
elf[:6] = b"\x7fELF\x02\x01"
elf[18:20] = (62).to_bytes(2, "little")
packed = bz2.compress(bytes(elf))
url = "https://restic.invalid/restic.bz2"
tool = release.Shipped("restic", "0.20.0", url, hashlib.sha256(packed).hexdigest(), b"")
whole, cut, other = (200, packed), (200, packed[:-4]), (200, bytes(len(packed)))
busy, limited, absent = (503, b""), (429, b""), (404, b"")
answers, pauses = [], []

class Wire(io.BytesIO):
    def makefile(self, mode):
        return self

class Canned(urllib.request.HTTPSHandler):
    def https_open(self, request):
        status, body = answers.pop(0)
        length = len(packed) if status == 200 else 0
        head = f"HTTP/1.1 {status} Canned\r\nContent-Length: {length}\r\n\r\n"
        response = http.client.HTTPResponse(Wire(head.encode() + body))
        response.begin()
        response.msg = response.reason
        return response

urllib.request.install_opener(urllib.request.build_opener(Canned))
release.time.sleep = pauses.append
failed = False
for name, served, outcome, tries in [
    ("two passing errors", [busy, limited, whole], None, 3),
    ("a cut answer", [cut, whole], None, 2),
    ("an error that stays", [busy, busy, busy, whole], "could not read https://restic.invalid", 3),
    ("an answer that stays cut", [cut, cut, cut, whole], "4 more expected", 3),
    ("a file that is not there", [absent, whole], "HTTP Error 404", 1),
    ("other bytes", [other, whole], "has sha256", 1),
]:
    answers[:], pauses[:] = served, []
    try:
        said = None if release.tool_binary(tool, "linux_amd64", None) == elf else "other bytes"
    except release.Failure as failure:
        said = str(failure)
    right = said is None if outcome is None else said is not None and outcome in said
    if not right or len(served) - len(answers) != tries or len(pauses) != tries - 1:
        print(f"  {name}: {said}, {len(served) - len(answers)} tries, pauses {pauses}", file=sys.stderr)
        failed = True
sys.exit(failed)
PYTHON
}

tool_cases() {
  python3 - "$tools_dir/$tool_archive" "$tmp/cases" <<'PYTHON'
import bz2, copy, hashlib, json, sys
from pathlib import Path

real, cases = Path(sys.argv[1]), Path(sys.argv[2])
tools = json.load(open("hack/tools.json"))

def case(name, packed=None, document=tools, pinned=False):
    directory = cases / name
    directory.mkdir(parents=True)
    document = copy.deepcopy(document)
    if packed is not None:
        (directory / real.name).write_bytes(packed)
        if pinned:
            document["restic"]["linux_amd64"]["sha256"] = hashlib.sha256(packed).hexdigest()
    (directory / "tools.json").write_text(json.dumps(document))

changed = bytearray(real.read_bytes())
changed[-1] ^= 1
elf = bytearray(64)
elf[:6] = b"\x7fELF\x02\x01"
elf[18:20] = (183).to_bytes(2, "little")
case("absent")
case("changed", bytes(changed))
case("machine", bz2.compress(bytes(elf)), pinned=True)
case("script", bz2.compress(b"#!/bin/sh\n"), pinned=True)
case("large", bz2.compress(bytes(64_000_001)), pinned=True)
case("cut", bz2.compress(bytes(elf))[:-4], pinned=True)
case("another-tool", real.read_bytes(), {**tools, "other": tools["restic"]})
case("another-field", real.read_bytes(), {"restic": {**tools["restic"], "path": "keel"}})
PYTHON
}

release_with_notices() {
  local notices=$1
  shift
  python3 -B -c '
import pathlib, sys
sys.path.insert(0, "hack")
import release
release.TOOL_NOTICES["restic"] = pathlib.Path(sys.argv[1])
try:
    release.main(sys.argv[2:])
except release.Failure as failure:
    sys.exit(str(failure))
' "$notices" --tag "keel-v$version" --binary "$keel" --notes-file "$tmp/notes.txt" --dry-run --out "$tmp/refused" --tools-dir "$tools_dir" "$@"
}

refuses_notices() {
  fails_with "$2" release_with_notices "$tmp/$1.NOTICES"
}

notices_cover() {
  python3 - "$1" "$2" <<'PYTHON'
import re, sys

binary, notices = open(sys.argv[1], "rb").read(), open(sys.argv[2], "rb").read()
modules = set(re.findall(rb"\ndep\t([^\t\n]+)\t([^\t\n]+)\th1:", binary))
go = re.search(rb"\xff Go buildinf:.{18}.(go[0-9.]+)", binary, re.DOTALL)
names = [b"%s@%s/" % module for module in modules] + ([go[1] + b"/"] if go else [])
absent = [name.decode() for name in names if b"\n" + name not in notices]
if not modules or not go or absent:
    print(f"  {len(modules)} modules, Go {go and go[1]}, absent: {absent}", file=sys.stderr)
    sys.exit(1)
PYTHON
}

notices_cases() {
  python3 -B - <<'PYTHON'
import base64, hashlib, io, sys, zipfile
sys.path.insert(0, "hack")
import notices, release

def served(files, method=zipfile.ZIP_DEFLATED):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", method) as archive:
        for name, text in files.items():
            archive.writestr(f"example.org/Mod@v1.0.0/{name}", text)
    lines = "".join(
        f"{hashlib.sha256(text.encode()).hexdigest()}  example.org/Mod@v1.0.0/{name}\n"
        for name, text in sorted(files.items())
    )
    return buffer.getvalue(), base64.b64encode(hashlib.sha256(lines.encode()).digest()).decode()

def collected(files, sum=None, method=zipfile.ZIP_DEFLATED):
    content, right = served(files, method)
    asked = []
    release.download = lambda name, url, limit: asked.append(url) or content
    line = f"\tdep\texample.org/Mod\tv1.0.0\th1:{sum or right}\n"
    _, [module] = notices.build_of(f"restic: go1.27.4\n{line}")
    texts = notices.texts_of_module(module)
    assert asked == ["https://proxy.golang.org/example.org/!mod/@v/v1.0.0.zip"], asked
    return [(text.origin.split("/", 2)[2], text.content, bool(text.source)) for text in texts]

source = "package mod"
mozilla = "Mozilla Public\r\nLicense, version 2.0\r\n"
replaced = "restic: go1.27.4\n\tdep\ta\tv1\n\t=>\tb\tv1\th1:x\n"
whole = {"LICENSE": "a", "NOTICE.txt": "b", "README.md": "c"}
joined = f"NOTICE.txt\n{hashlib.sha256(b'c').hexdigest()}  example.org/Mod@v1.0.0/README.md"
notices.SOURCE_LIMIT = 3_000_000
failed = False
for name, attempt, outcome in [
    ("nested terms and a notice", lambda: collected({"LICENSE": "a", "in/NOTICE.txt": "b", "license.go": source}), [("LICENSE", "a", False), ("in/NOTICE.txt", "b", False)]),
    ("terms that ask for the source", lambda: collected({"COPYING": mozilla}), [("COPYING", "Mozilla Public\nLicense, version 2.0", True)]),
    ("another sum", lambda: collected({"LICENSE": "a"}, "AAAA"), "the binary names h1:AAAA"),
    ("two files joined in one name under the right sum", lambda: collected({"LICENSE": "a", joined: "b"}, served(whole)[1]), "holds a control character in the name"),
    ("a compression without a limit", lambda: collected({"LICENSE": "a"}, method=zipfile.ZIP_BZIP2), "in a compression Go does not read"),
    ("files above the limit together", lambda: collected({"LICENSE": "a", "a.go": "0" * 2_000_000, "b.go": "0" * 2_000_000}), "unpacks to more than 3000000 bytes"),
    ("no license", lambda: collected({"NOTICE": "a", "mod.go": source}), "carries no text of a license"),
    ("a license of a part alone", lambda: collected({"in/LICENSE": "a"}), "carries no text of a license"),
    ("an empty license", lambda: collected({"LICENSE": "\n"}), "is empty"),
    ("a replaced module", lambda: notices.build_of(replaced), "a module without a sum"),
    ("no module", lambda: notices.build_of("restic: go1.27.4\n"), "names no module"),
]:
    try:
        said = attempt()
    except release.Failure as failure:
        said = str(failure)
    if said != outcome and not (isinstance(said, str) and isinstance(outcome, str) and outcome in said):
        print(f"  {name}: {said}", file=sys.stderr)
        failed = True
sys.exit(failed)
PYTHON
}

refuses_tool() {
  fails_with "$2" bare_dry_run --tag "keel-v$version" --out "$tmp/refused" --tools-file "$tmp/cases/$1/tools.json" --tools-dir "$tmp/cases/$1"
}

check "the dry run of keel-v$version writes the $version_channel channel" dry_run_version
check "the dry run of keel-v$other_version writes the $other_channel channel, with restic from KEEL_RELEASE_TOOLS_DIR and without a network" dry_run_from_environment --tag "keel-v$other_version"
archive="keel-$version-x86_64-linux-musl.tar.zst"
other_archive="keel-$other_version-x86_64-linux-musl.tar.zst"
expected=$(printf '%s\n' \
  "beta/manifest.json" \
  "install.sh" \
  "stable/manifest.json" \
  "versions/$other_version/$other_archive" \
  "versions/$other_version/$other_archive.sha256" \
  "versions/$other_version/manifest.json" \
  "versions/$version/$archive" \
  "versions/$version/$archive.sha256" \
  "versions/$version/manifest.json" | sort)
check "the two dry runs leave the layout of the design plus install.sh at the root and nothing else" test "$(cd "$out" && find . -type f | sed 's|^\./||' | sort)" = "$expected"
check "stable/manifest.json carries the manifest of $stable_version and an expires_at" same_but_expiry "$out/stable/manifest.json" "$out/versions/$stable_version/manifest.json"
check "beta/manifest.json carries the manifest of $beta_version and an expires_at" same_but_expiry "$out/beta/manifest.json" "$out/versions/$beta_version/manifest.json"
check "versions/$stable_version/manifest.json carries no expires_at" test -z "$(expiry_of "$out/versions/$stable_version/manifest.json")"
check "versions/$beta_version/manifest.json carries no expires_at" test -z "$(expiry_of "$out/versions/$beta_version/manifest.json")"
published=$(date +%s)
for head in stable beta; do
  check "$head/manifest.json expires thirty days after it was published" within "$(expiry_of "$out/$head/manifest.json")" "$((published + 29 * 86400))" "$((published + 31 * 86400))"
done
for object in "versions/$version/$archive" "versions/$version/$archive.sha256" "versions/$version/manifest.json" "$version_channel/manifest.json" "install.sh"; do
  check "the dry run names the PUT of $object" grep -qF "a publish would PUT https://astrum.globalart.hu/repository/keel-releases/keel/$object" "$tmp/version.log"
done
published_key=$(sed -nE "s/^RELEASE_KEY='(.*)'$/\1/p" "$out/install.sh")
check "the published install.sh carries the committed release key" test "$published_key" = "$(head -n 1 crates/release/keys/release.pub)"
check "the published install.sh differs from deploy/install.sh in the key line alone" cmp -s <(grep -v '^RELEASE_KEY=' deploy/install.sh) <(grep -v '^RELEASE_KEY=' "$out/install.sh")
check "the published install.sh parses" bash -n "$out/install.sh"

if payload=$(verify "$out/versions/$version/manifest.json"); then
  echo "ok: keel-release verify accepts versions/$version/manifest.json"
  sed '$d' <<<"$payload" > "$tmp/payload.json"
  check "the verified manifest names $version" test "$(field version)" = "$version"
  check "the verified manifest carries the sha256 of the archive" test "$(field sha256)" = "$(sha256_hex "$out/versions/$version/$archive")"
  check "the verified manifest carries the contract of $channel_file" test "$(field contract)" = "$(channel_value contract)"
  check "the verified manifest carries min_upgrade_from of $channel_file" test "$(field min_upgrade_from)" = "$(channel_value min_upgrade_from)"
  check "the verified manifest carries the notes" test "$(field notes)" = "$(cat "$tmp/notes.txt")"
else
  problem "keel-release verify accepts versions/$version/manifest.json"
fi
check "keel-release verify accepts beta/manifest.json" verify_quietly "$out/beta/manifest.json"
check "keel-release verify --head accepts stable/manifest.json" verify_head_quietly "$out/stable/manifest.json"
check "keel-release verify --head accepts beta/manifest.json" verify_head_quietly "$out/beta/manifest.json"
check "keel-release verify --head refuses the manifest of a version, which carries no expires_at" fails_with "carries no expires_at" verify_head "$out/versions/$version/manifest.json"

refresh_dir=$tmp/refresh
mkdir -p "$refresh_dir/stable"
cp "$out/stable/manifest.json" "$refresh_dir/stable/manifest.json"
cp "$out/stable/manifest.json" "$tmp/head-before.json"
refreshed_stable() {
  refresh_dry_run stable "$refresh_dir" --expires-days 90 > "$tmp/refresh.log"
}
check "the dry run of --refresh stable signs the head again" refreshed_stable
refreshed=$refresh_dir/stable/manifest.json
check "the refreshed head verifies as a head" verify_head_quietly "$refreshed"
check "the refreshed head differs from the head it came from" bash -c '! cmp -s "$1" "$2"' bash "$refreshed" "$tmp/head-before.json"
check "the refreshed head expires later than the head it came from" test "$(expiry_of "$refreshed")" -gt "$(expiry_of "$tmp/head-before.json")"
check "the refreshed head expires ninety days after the refresh" within "$(expiry_of "$refreshed")" "$(($(date +%s) + 89 * 86400))" "$(($(date +%s) + 91 * 86400))"
check "the refreshed head differs from its source in the expires_at number alone, byte for byte" cmp -s <(without_expiry "$refreshed") <(without_expiry "$tmp/head-before.json")
check "the refreshed head still carries the manifest of $stable_version" same_but_expiry "$refreshed" "$out/versions/$stable_version/manifest.json"
check "the refresh writes the head and nothing else" test "$(cd "$refresh_dir" && find . -type f | sed 's|^\./||' | sort)" = "stable/manifest.json"
check "the dry run names the PUT of the refreshed head" grep -qF "a publish would PUT https://astrum.globalart.hu/repository/keel-releases/keel/stable/manifest.json" "$tmp/refresh.log"
mkdir -p "$tmp/tampered/stable"
tampered_copy "$out/stable/manifest.json" "$tmp/tampered/stable/manifest.json"
cp "$tmp/tampered/stable/manifest.json" "$tmp/tampered-before.json"
check "a refresh of a head whose payload was changed is rejected" fails_with "the signature matches none of the trusted keys" refresh_dry_run stable "$tmp/tampered"
check "a rejected refresh writes nothing" test "$(cd "$tmp/tampered" && find . -type f | sed 's|^\./||' | sort)" = "stable/manifest.json"
check "a rejected refresh leaves the head as it was" cmp -s "$tmp/tampered-before.json" "$tmp/tampered/stable/manifest.json"
mkdir -p "$tmp/headless"
refresh_without_head() {
  refresh_dry_run beta "$tmp/headless" > "$tmp/headless.log"
}
check "a refresh of a beta channel without a head reports it and succeeds" refresh_without_head
check "the report names the missing head" grep -qF "the beta channel has no head to refresh" "$tmp/headless.log"
check "a refresh of a stable channel without a head fails" fails_with "the stable channel has no head to refresh" refresh_dry_run stable "$tmp/headless"
check "a refresh of a channel without a head writes nothing" test -z "$(find "$tmp/headless" -type f)"
check "--refresh refuses a tag" fails_with "does not belong to --refresh" refresh_dry_run stable "$refresh_dir" --tag "keel-v$version"
check "--expires-days of zero is refused" fails_with "--expires-days is between 1 and 365" refresh_dry_run stable "$refresh_dir" --expires-days 0
check "--expires-days above a year is refused" fails_with "--expires-days is between 1 and 365" refresh_dry_run stable "$refresh_dir" --expires-days 366
check "a refresh without the password is refused before the channel is read" fails_with "KEEL_RELEASE_ASTRUM_PASSWORD is not set" env -u KEEL_RELEASE_ASTRUM_PASSWORD python3 hack/release.py --refresh stable

if command -v sha256sum >/dev/null 2>&1; then
  check "the .sha256 file checks with sha256sum" bash -c "cd '$out/versions/$version' && sha256sum -c --strict --quiet '$archive.sha256'"
else
  check "the .sha256 file checks with shasum" bash -c "cd '$out/versions/$version' && shasum -a 256 -c --strict --quiet '$archive.sha256'"
fi

listing=$(zstd -d -c "$out/versions/$version/$archive" | tar -tvf -)
check "the archive carries keel at its root as an executable" grep -qE '^-rwxr-xr-x .* keel$' <<<"$listing"
check "the archive carries config-sample.yaml" grep -qE ' config-sample.yaml$' <<<"$listing"
check "the archive carries deploy/install.sh as an executable" grep -qE '^-rwxr-xr-x .* deploy/install.sh$' <<<"$listing"
check "the archive carries deploy/uninstall.sh as an executable" grep -qE '^-rwxr-xr-x .* deploy/uninstall.sh$' <<<"$listing"
check "the archive carries the policy template deploy/agent.yaml" grep -qE '^-rw-r--r-- .* deploy/agent.yaml$' <<<"$listing"
for unit in "${units[@]}"; do
  check "the archive carries deploy/systemd/$unit" grep -qE " deploy/systemd/$unit\$" <<<"$listing"
done
check "the archive carries the import reader share/import/read-mgr5.py as a plain file" grep -qE '^-rw-r--r-- .* share/import/read-mgr5.py$' <<<"$listing"
check "the archive carries tools/restic as an executable" grep -qE '^-rwxr-xr-x .* tools/restic$' <<<"$listing"
check "the archive carries the terms of restic as a plain file" grep -qE '^-rw-r--r-- .* tools/restic.LICENSE$' <<<"$listing"
check "the archive carries the notices of restic as a plain file" grep -qE '^-rw-r--r-- .* tools/restic.NOTICES$' <<<"$listing"
check "the archive carries nothing else under tools" test "$(grep -c ' tools/.' <<<"$listing")" = "3"
check "the archive carries regular files and directories alone" test -z "$(grep -vE '^[-d]' <<<"$listing")"
check "the archive carries no setuid, setgid or sticky bit" test -z "$(grep -E '^.{1,9}[sStT]' <<<"$listing")"
mkdir -p "$tmp/unpacked"
zstd -d -c "$out/versions/$version/$archive" | tar -x -C "$tmp/unpacked"
check "the unpacked keel prints the version of the tag" test "$("$tmp/unpacked/keel" --version)" = "keel $version"
check "the unpacked install.sh is the published one" cmp -s "$tmp/unpacked/deploy/install.sh" "$out/install.sh"
check "the unpacked agent.yaml is the repository's template" cmp -s "$tmp/unpacked/deploy/agent.yaml" deploy/agent.yaml
check "the unpacked import reader is the file of the tree" cmp -s "$tmp/unpacked/share/import/read-mgr5.py" products/import/reader/read-mgr5.py
check "the unpacked terms of restic are the file of the tree" cmp -s "$tmp/unpacked/tools/restic.LICENSE" hack/restic.LICENSE
check "the unpacked notices of restic are the file of the tree" cmp -s "$tmp/unpacked/tools/restic.NOTICES" hack/restic.NOTICES
check "the notices name every module inside the unpacked restic and its Go" notices_cover "$tmp/unpacked/tools/restic" "$tmp/unpacked/tools/restic.NOTICES"
printf '#!/bin/sh\necho "the tool ran with $1"\n' > "$tmp/stand-in"
chmod +x "$tmp/stand-in"
check "a packaged tool is not run while the key of the releases is in the environment" fails_with "is not run" with_the_key_of_the_releases version_of_tool "$tmp/stand-in"
if [ "$(uname -sm)" != "Linux x86_64" ]; then
  echo "this is not Linux on x86_64; the unpacked restic is not run"
elif [ -z "$rehearsal_pub" ]; then
  echo "the key of the releases is in the environment; the unpacked restic is not run"
else
  check "the unpacked restic prints the version of hack/tools.json" grep -qF "restic $tool_version " <<<"$(version_of_tool "$tmp/unpacked/tools/restic")"
fi

tree=$tmp/tree
mkdir -p "$tree/opt/versions/$version" "$tree/opt/bin" "$tree/units" "$tree/stub"
cp "$keel" "$tree/opt/versions/$version/keel"
ln -s "$tree/opt/versions/$version/keel" "$tree/opt/bin/current"
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >> "%s/stub/calls"\n' "$tree" > "$tree/stub/systemctl"
chmod +x "$tree/stub/systemctl"
printf '{"version":"%s","channel":"%s","requested_by":"check-release"}\n' "$other_version" "$other_channel" > "$tree/update.request"
install_from_request() {
  if [ -n "$rehearsal_pub" ]; then
    "$keel" privileged update --from-request --request "$tree/update.request" --channel-url "$out" \
      --opt "$tree/opt" --unit-dir "$tree/units" --systemctl "$tree/stub/systemctl" --release-key "$rehearsal_pub"
  else
    "$keel" privileged update --from-request --request "$tree/update.request" --channel-url "$out" \
      --opt "$tree/opt" --unit-dir "$tree/units" --systemctl "$tree/stub/systemctl"
  fi
}
check "the root runner installs the dry run's $other_channel release $other_version over $version" install_from_request
check "bin/current points at the installed $other_channel release" test "$(readlink "$tree/opt/bin/current")" = "$tree/opt/versions/$other_version/keel"
check "the installed version carries its signed manifest" cmp -s "$tree/opt/versions/$other_version/manifest.json" "$out/versions/$other_version/manifest.json"
check "the installed version carries the restic of its archive as an executable" bash -c 'test -x "$1" && cmp -s "$1" "$2"' bash "$tree/opt/versions/$other_version/tools/restic" "$tmp/unpacked/tools/restic"
check "the unit files were refreshed from the release" test "$(ls "$tree/units" | sort | tr '\n' ' ')" = "keel-privileged.service keel-update.path keel-update.service keel.service "
check "systemctl was told to reload and restart the two units" test "$(cat "$tree/stub/calls")" = "$(printf 'daemon-reload\nrestart keel-privileged.service\nrestart keel.service')"

check "a second dry run of $version refuses to publish over it" fails_with "is published, --replace publishes over it" dry_run --tag "keel-v$version"
cp "$out/versions/$version/$archive" "$tmp/first.tar.zst"
check "a second dry run of $version with --replace publishes over it, with restic from --tools-dir and without a network" without_network dry_run --tag "keel-v$version" --replace
check "the archive packaged twice is the same byte for byte" cmp -s "$tmp/first.tar.zst" "$out/versions/$version/$archive"
check "a download is tried again after a passing error or a cut answer, three times at most, and never after other bytes" download_cases
check "the cases of a restic that does not belong are written" tool_cases
check "a --tools-dir without restic is refused without a download" refuses_tool absent "/$tool_archive: [Errno 2]"
check "a restic with other bytes is refused by its sha256" refuses_tool changed "/$tool_archive has sha256"
check "a restic for another machine is refused" refuses_tool machine "is built for the ELF machine 183, linux_amd64 is 62"
check "a restic that is no ELF binary is refused" refuses_tool script "does not hold a 64-bit little-endian ELF binary"
check "a restic above 64 MB is refused" refuses_tool large "unpacks to more than 64000000 bytes"
check "a restic whose bz2 stream is cut is refused" refuses_tool cut "is not one whole bz2 stream"
check "a tool the release does not ship is refused in the tools file" refuses_tool another-tool "must name exactly the tools a release ships: restic"
check "an unknown field is refused in the tools file" refuses_tool another-field "must carry exactly version, license, linux_amd64, linux_arm64"
check "a restic without notices is refused" refuses_notices absent "could not read the notices of restic"
printf 'Notices for the third-party code in restic 0.0.1\n' > "$tmp/older.NOTICES"
check "a restic with the notices of another version is refused" refuses_notices older "not with 'Notices for the third-party code in restic $tool_version'"
check "notices are not collected from a source with another sum, a forged name or no license, nor for a replaced module" notices_cases
check "a refused tool leaves nothing in the channel" test ! -e "$tmp/refused"
printf '{"contract": 1, "min_upgrade_from": "0.0.1"}\n' > "$tmp/low-floor.json"
check "a dry run below the stable head refuses to move it backwards" fails_with "would move it backwards" dry_run --tag keel-v0.0.1 --channel-file "$tmp/low-floor.json"
check "a dry run whose floor is above its version is refused" fails_with "would admit nothing" dry_run --tag keel-v0.0.1
check "a tag without the prefix is refused" fails_with "does not start with keel-v" dry_run --tag v0.1.0
check "a tag that is not a semantic version is refused" fails_with "does not name a semantic version" dry_run --tag keel-v1.0
check "a publish without the password is refused before anything is packaged" fails_with "KEEL_RELEASE_ASTRUM_PASSWORD is not set" env -u KEEL_RELEASE_ASTRUM_PASSWORD python3 hack/release.py --tag "keel-v$version" --binary "$keel" --notes-file "$tmp/notes.txt"

if [ "$problems" -gt 0 ]; then
  echo "$problems problem(s)" >&2
  exit 1
fi
echo "the release workflow is checked"
