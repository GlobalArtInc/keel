#!/usr/bin/python3 -I
import json
import re
import sys
from pathlib import Path

HERE = Path(sys.argv[0]).resolve().parents[2]
KERNEL = HERE / "kernel.json"
TABLE = "keel_guard_blocks"


def elements(text):
    for key, timeout, comment in re.findall(r'(\S+) timeout (\d+)s comment "([^"]*)"', text):
        yield key, {"val": key, "timeout": int(timeout), "expires": int(timeout), "comment": comment}


def whole(text):
    body = text.split(f"table inet {TABLE} {{", 1)
    if len(body) == 1:
        return None
    rules = body[1].split("chain input {", 1)[1].splitlines()
    sets = re.findall(r"set (\w+) \{(.*?)\n    \}", body[1], re.S)
    return {
        "mark": re.search(r"chain (drawn_\w+) ", body[1]).group(1),
        "rules": sum(line.endswith((" accept", " drop")) for line in rules),
        "sets": {name: dict(elements(about)) for name, about in sets},
    }


def load(text):
    kernel = json.loads(KERNEL.read_text()) if KERNEL.exists() else None
    if f"delete table inet {TABLE}" in text:
        kernel = whole(text)
    elif kernel is None:
        sys.exit("Error: No such file or directory")
    for verb, name, about in re.findall(r"(\w+) (?:element|set) inet \w+ (\w+)(.*)", text):
        place = kernel["sets"][name]
        if verb == "flush":
            place.clear()
        elif verb == "destroy":
            place.pop(about.split()[1], None)
        else:
            place.update(elements(about))
    KERNEL.unlink(missing_ok=True)
    if kernel is not None:
        KERNEL.write_text(json.dumps(kernel))


def listed():
    if not KERNEL.exists():
        sys.exit(f"Error: No such file or directory\nlist table inet {TABLE}")
    kernel = json.loads(KERNEL.read_text())
    of = {"table": TABLE}
    objects = [{"metainfo": {"json_schema_version": 1}}]
    objects += [{"chain": {**of, "name": kernel["mark"]}}]
    objects += [{"chain": {**of, "name": "input", "hook": "input"}}]
    objects += [{"rule": {**of, "chain": "input"}}] * kernel["rules"]
    for name, found in kernel["sets"].items():
        elem = [{"elem": one} for one in found.values()]
        objects.append({"set": {**of, "name": name, "elem": elem}})
    print(json.dumps({"nftables": objects}))


if sys.argv[1:] == ["-f", "-"]:
    load(sys.stdin.read())
elif sys.argv[1:] == ["-j", "list", "table", "inet", TABLE]:
    listed()
else:
    sys.exit(9)
