import re
import subprocess
import sys
from pathlib import Path

import yaml

ADVICE = Path("/root/stand/out/advice.txt")
NETPLAN = Path("/etc/netplan")
INTERFACES = Path("/etc/network/interfaces")
PARTS = Path("/etc/network/interfaces.d")
MOVED = ("addresses", "routes", "gateway4", "gateway6", "nameservers")


def shell(command):
    print(f"+ {command}", flush=True)
    subprocess.run(["bash", "-c", command], check=True)


def printed_after(text, first):
    lines = text.split("\n")
    start = next(number for number, line in enumerate(lines) if line.startswith(first))
    block = []
    for line in lines[start:]:
        if not line.startswith("  "):
            break
        block.append(line)
    return block


def commands(text):
    for line in text.split("\n"):
        if re.match(r"  (echo|printf) .*/etc/cloud/", line):
            shell(line.strip())


def netplan(text, port):
    target = Path(re.search(r"write (/etc/netplan/[^ ,]+)", text)[1])
    servers = None
    for file in sorted(NETPLAN.glob("*.yaml")):
        found = yaml.safe_load(file.read_text())
        entry = found.get("network", {}).get("ethernets", {}).get(port)
        moved = [name for name in MOVED if entry and name in entry]
        if not moved:
            continue
        servers = entry.get("nameservers", servers)
        for name in moved:
            del entry[name]
        file.write_text(yaml.safe_dump(found))
        print(f"took {', '.join(moved)} of {port} out of {file}")
    block = printed_after(text, "  network:")
    if servers:
        named = f"        nameservers: {{ addresses: {servers['addresses']} }}"
        bridge = next(number for number, line in enumerate(block) if re.fullmatch(r" +br\d+:", line))
        block.insert(bridge + 1, named)
    target.write_text("\n".join(block) + "\n")
    target.chmod(0o600)


def ifupdown(text, port):
    shell("apt-get install -y -q bridge-utils")
    servers = None
    for file in [INTERFACES, *sorted(PARTS.glob("*"))]:
        kept, inside = [], False
        for line in file.read_text().split("\n"):
            words = line.split()
            if words and words[0] in ("auto", "allow-hotplug", "iface", "mapping", "source", "source-directory"):
                inside = words[0] in ("auto", "allow-hotplug", "iface") and words[1] == port
            if inside and words and words[0] == "dns-nameservers":
                servers = line.strip()
            if not inside:
                kept.append(line)
        file.write_text("\n".join(kept))
    block = printed_after(text, f"  iface {port} inet manual")
    if servers:
        block.append(f"    {servers}")
    with INTERFACES.open("a") as file:
        file.write("\n" + "\n".join(block) + "\n")


def main():
    system, port = sys.argv[1:]
    text = ADVICE.read_text()
    commands(text)
    {"netplan": netplan, "ifupdown": ifupdown}[system](text, port)


main()
