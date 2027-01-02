#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

TEMPLATES=products/dns/crates/dns-zones/templates/bind
PYTHON=${KEEL_CHECK_BIND_PYTHON:-python3}

if [ $# -ne 0 ]; then
  echo "usage: hack/check-bind.sh" >&2
  echo "  renders the five bind templates of dns-zones for 0, 1 and 2 secondary servers and 0, 1 and 2" >&2
  echo "  primary servers, and once more with the name servers, the SOA name and an escaped RNAME of the" >&2
  echo "  DNS settings, and runs named-checkconf -z over every case" >&2
  exit 2
fi

unavailable() {
  if [ "${CI:-}" = true ]; then
    echo "check-bind.sh: $1, and CI=true does not allow skipping" >&2
    exit 1
  fi
  echo "check-bind.sh: skipped: $1"
  exit 0
}

command -v named-checkconf >/dev/null 2>&1 || unavailable "named-checkconf is not installed"
"$PYTHON" -c 'import jinja2' >/dev/null 2>&1 || unavailable "$PYTHON has no jinja2"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

echo "named-checkconf $(named-checkconf -v)"

"$PYTHON" -I - "$TEMPLATES" "$work" <<'PY'
import os
import sys
from base64 import b64encode

import jinja2

templates, work = sys.argv[1:3]
env = jinja2.Environment(undefined=jinja2.StrictUndefined, keep_trailing_newline=True)


def load(name):
    with open(os.path.join(templates, name)) as handle:
        return env.from_string(handle.read())


zone_template = load("zone.j2")
include_template = load("zone.conf.j2")
index_template = load("zones.conf.j2")
key_template = load("key.conf.j2")
primary_template = load("replicas.conf.j2")

SECRET = b64encode(bytes(range(32))).decode()
LIST = "keel-secondaries"
NAMESERVER = "ns1.example.org"
HOSTMASTER = "hostmaster.example.org"
DKIM = "v=DKIM1; k=rsa; p=" + "MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQC" * 10

SERVERS = [
    {"id": "01jx00000000000000000000s1", "nameserver": "ns2.example.net", "addresses": ["192.0.2.7"]},
    {"id": "01jx00000000000000000000s2", "nameserver": "ns3.example.net", "addresses": ["198.51.100.9", "2001:db8::9"]},
]

PRIMARIES = [
    {
        "id": "01jy00000000000000000000p1",
        "key": {"name": "keel-01jx00000000000000000000k1", "algorithm": "hmac-sha256", "secret": SECRET},
        "addresses": ["203.0.113.5", "2001:db8::5"],
        "zones": [("remote-a.org", "01jz00000000000000000000r1"), ("remote-b.org", "01jz00000000000000000000r2")],
    },
    {
        "id": "01jy00000000000000000000p2",
        "key": None,
        "addresses": ["203.0.113.6"],
        "zones": [("remote-c.org", "01jz00000000000000000000r3")],
    },
]

ZONES = [
    (
        "a.org",
        [
            {"name": "@", "ttl": 3600, "type": "A", "data": "192.0.2.10"},
            {"name": "@", "ttl": 600, "type": "AAAA", "data": "2001:db8::10"},
            {"name": "www", "ttl": 3600, "type": "CNAME", "data": "a.org."},
            {"name": "@", "ttl": 3600, "type": "MX", "data": "10 mail.a.org."},
            {"name": "@", "ttl": 3600, "type": "TXT", "data": '"v=spf1 mx -all"'},
            {
                "name": "dkim._domainkey",
                "ttl": 3600,
                "type": "TXT",
                "data": " ".join('"%s"' % DKIM[at : at + 255] for at in range(0, len(DKIM), 255)),
            },
        ],
    ),
    (
        "b.org",
        [
            {"name": "@", "ttl": 3600, "type": "A", "data": "192.0.2.20"},
            {"name": "my_host", "ttl": 3600, "type": "A", "data": "192.0.2.21"},
            {"name": "my_host", "ttl": 3600, "type": "AAAA", "data": "2001:db8::21"},
            {"name": "my_host", "ttl": 3600, "type": "MX", "data": "10 mail.a.org."},
        ],
    ),
]


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as handle:
        handle.write(text)


SETTINGS = {
    "nameservers": ["ns1.globalart.dev", "ns2.globalart.dev"],
    "nameserver": "hidden.example.org",
    "hostmaster": r"first\.last.globalart.dev",
}


def render_case(servers, primaries, settings=None):
    root = os.path.join(work, "s%dp%d%s" % (len(servers), len(primaries), "n" if settings else ""))
    zones_dir = os.path.join(root, "zones")
    include_dir = os.path.join(root, "keel")
    cache_dir = os.path.join(root, "cache")
    os.makedirs(cache_dir, exist_ok=True)
    nameservers = [NAMESERVER] + [server["nameserver"] for server in servers]
    nameserver = NAMESERVER
    hostmaster = HOSTMASTER
    if settings:
        nameservers = settings["nameservers"]
        nameserver = settings["nameserver"]
        hostmaster = settings["hostmaster"]
    keys = []
    for server in servers:
        name = "keel-" + server["id"]
        file = "keel-dns-key-%s.conf" % server["id"]
        write(
            os.path.join(include_dir, file),
            key_template.render(name=name, algorithm="hmac-sha256", secret=SECRET),
        )
        keys.append({"file": os.path.join(include_dir, file), "name": name})
    notify = [
        {"address": address, "key": "keel-" + server["id"]}
        for server in servers
        for address in server["addresses"]
    ]
    primary_files = []
    for primary in primaries:
        file = "keel-dns-primary-%s.conf" % primary["id"]
        write(
            os.path.join(include_dir, file),
            primary_template.render(
                key=primary["key"],
                addresses=primary["addresses"],
                zones=[
                    {"name": name, "file": os.path.join(cache_dir, "keel-dns-%s.db" % id)}
                    for name, id in primary["zones"]
                ],
            ),
        )
        primary_files.append(os.path.join(include_dir, file))
    includes = []
    for name, records in ZONES:
        zone_file = "keel-dns-%s.zone" % name
        write(
            os.path.join(zones_dir, zone_file),
            zone_template.render(
                name=name,
                serial=2026122301,
                refresh=10800,
                retry=3600,
                expire=604800,
                minimum=3600,
                nameserver=nameserver,
                nameservers=nameservers,
                hostmaster=hostmaster,
                records=records,
            ),
        )
        include_file = "keel-dns-%s.conf" % name
        write(
            os.path.join(include_dir, include_file),
            include_template.render(
                name=name,
                file=os.path.join(zones_dir, zone_file),
                list=LIST if servers else None,
            ),
        )
        includes.append(os.path.join(include_dir, include_file))
    write(
        os.path.join(include_dir, "keel-dns-zones.conf"),
        index_template.render(
            list=LIST,
            keys=keys,
            notify=notify,
            primaries=primary_files,
            includes=includes,
        ),
    )
    write(
        os.path.join(root, "named.conf"),
        'options {\n    directory "%s";\n};\ninclude "%s";\n'
        % (cache_dir, os.path.join(include_dir, "keel-dns-zones.conf")),
    )


for servers in range(3):
    for primaries in range(3):
        render_case(SERVERS[:servers], PRIMARIES[:primaries])
render_case(SERVERS[:1], PRIMARIES[:0], SETTINGS)
PY

cases=("$work"/s*p*)
[ "${#cases[@]}" -eq 10 ] || { echo "check-bind.sh: rendered ${#cases[@]} cases, expected 10" >&2; exit 1; }
failures=0
for dir in "${cases[@]}"; do
  name=$(basename "$dir" | sed -E 's/^s([0-9])p([0-9])$/\1 secondary and \2 primary servers/; s/^s([0-9])p([0-9])n$/\1 secondary and \2 primary servers under the DNS settings/')
  if out=$(named-checkconf -z "$dir/named.conf" 2>&1); then
    echo "ok: named-checkconf -z accepts $name"
  else
    echo "FAILED: named-checkconf -z refuses $name"
    printf '%s\n' "$out" | sed 's/^/  /'
    failures=$((failures + 1))
  fi
done

[ "$failures" -eq 0 ] || { echo "check-bind.sh: $failures case(s) failed" >&2; exit 1; }
echo "bind accepts the rendered files of every combination"
