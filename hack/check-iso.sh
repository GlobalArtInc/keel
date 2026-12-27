#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

for tool in shellcheck python3; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "check-iso.sh: $tool is not installed" >&2
    exit 1
  fi
done

shellcheck -s dash -e SC1090,SC1091,SC2034,SC2154 \
  deploy/iso/udeb/keel-{answers,password,setup,disks}/postinst \
  deploy/iso/udeb/keel-answers/answers.sh \
  deploy/iso/udeb/keel-setup/{questions.sh,boot-disk,finish,prepare-target}
shellcheck -s bash -e SC1090,SC1091,SC2154 \
  deploy/iso/build.sh \
  deploy/iso/target/usr/local/sbin/keel-setup \
  deploy/iso/target/usr/local/lib/keel-setup/{common.sh,fetch.sh,release,console} \
  hack/check-iso.sh hack/iso/inside.sh hack/iso/lvm-disk.sh

find deploy/iso hack/iso -name '*.sh' -print0 | xargs -0 shellcheck -x -s bash -S warning

python3 hack/iso/check-fetch.py

python3 - <<'EOF'
import pathlib
import re
import sys

root = pathlib.Path("deploy/iso")
problems = []

for name in ("keel-answers", "keel-password", "keel-setup", "keel-disks"):
    folder = root / "udeb" / name
    templates = {}
    for block in (folder / "templates").read_text().strip().split("\n\n"):
        fields = dict(re.findall(r"^([A-Z][A-Za-z-]*): *(.*)$", block, re.M))
        templates[fields.get("Template", "")] = fields
        for field in ("Template", "Type", "Description"):
            if not fields.get(field):
                problems.append(f"{name}: a template has no {field}: {block.splitlines()[0]}")
        ids = re.search(r"^PRODUCTS='(.*)'$", (root / "udeb/keel-setup/questions.sh").read_text(), re.M).group(1)
        choices = [len(fields[key].replace("${IDS}", ids).split(",")) for key in ("Choices", "Choices-C") if key in fields]
        if fields.get("Type") in ("select", "multiselect") and (len(choices) != 2 or choices[0] != choices[1]):
            problems.append(f"{name}: {fields.get('Template')} has choices that do not match")
    if f"debian-installer/{name}/title" not in templates:
        problems.append(f"{name}: no menu title")
    used = set()
    for script in folder.iterdir():
        if script.name not in ("control", "templates"):
            used.update(re.findall(rf"\b(?:db_[a-z]+|complain)(?: (?:high|critical))? ({name}/[a-z-]+)", script.read_text()))
    for missing in sorted(used - set(templates)):
        problems.append(f"{name}: {missing} is used and has no template")

installer = pathlib.Path("deploy/install.sh").read_text()
for needed in ("verify_signed() {", "check_head_fresh() {", "json_string() {", "DEFAULT_CHANNEL_URL=https://", "RELEASE_KEY='ed25519 ", "ARCHIVE_TARGET="):
    if f"\n{needed}" not in installer:
        problems.append(f"deploy/install.sh has no {needed}, which the first start of the installed server uses")

FORBIDDEN = ("/confirm", "partman-auto/disk", "partman-auto/method", "passwd/root-password", "partman-lvm/", "partman-md/", "device_remove", "bootdev", "preseed/url", "_command")
UNPACK = "d-i preseed/early_command string cd /keel-iso && udpkg --unpack keel-answers.udeb && udpkg --unpack keel-password.udeb && udpkg --unpack keel-setup.udeb && udpkg --unpack keel-disks.udeb\n"
for path in (root / "preseed.cfg", *(root / "boot").iterdir()):
    text = path.read_text().replace(UNPACK, "", 1)
    for word in FORBIDDEN:
        if word in text:
            problems.append(f"{path}: {word} answers for the person whether a disk is erased or how root signs in, or runs a command")

for script in (root / "udeb").glob("*/*"):
    if re.search(r"\btr\b[^|]*\[:", script.read_text()):
        problems.append(f"{script}: the tr of the installer has no character classes")

for problem in problems:
    print(f"check-iso.sh: {problem}", file=sys.stderr)
sys.exit(1 if problems else 0)
EOF
echo "the installation ISO is checked"
