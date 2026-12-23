import argparse
import collections
import json
import os
import shutil
import sqlite3
import struct
import sys
import tempfile

sys.dont_write_bytecode = True
from zone_data import BIND, BIND_EXTRA, HEX, IDN, IDN_UNICODE, MASTERS, NAMED, PDNS, UNLISTED

EPOCH = 1704067200
VARIANTS = ("hosting-bind", "hosting-pdns", "dns5", "dns6")
HASH6 = "$6$fixsalt1$JXdZuEBQWB5BUucZpnwOa1rRU3HNw1xV97ZIpMYkPAi35h8/OqFCZZd4Ve1af5/EMF4E3.j3TAXguQD777qPf0"
HASH6_FTP = "$6$fixsalt2$NhyZygveRsgf4a9H7mc2gcVR5iTkcuiNytVhe7SpL44xIcj7LfmzaH1eUyFKFvfWYES.0IrposW46NBzY6rp/1"
HASH1 = "$1$fixsalt3$y09kQYP0CuBwqLbuiCbaB/"
SIGNED = ("example.com",)
SETTINGS = "usr/local/mgr5/etc/settings.db"
SHIM_SOURCE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "mysql_shim.py")

USERS = (
    (1, "admin", 30, "/root", "Administrator Example", 0, 0, "/bin/bash", "admin@example.com"),
    (2, "alice", 16, "/home/alice", "Alice Example", 1001, 1001, "/bin/bash", "alice@example.org"),
    (3, "bob", 16, "/home/bob", "Bob Example", 1002, 1002, "/usr/sbin/nologin", "bob@example.net"),
)
SUSPENDED = "bob"
ZONES = (
    (1, "example.org", "master", 2),
    (2, "example.com", "master", 2),
    (3, "example.net", "master", 3),
    (4, "zone.example", "master", 1),
    (5, IDN, "master", 2),
    (6, "replica.example", "slave", 2),
)
LATE_ZONE = 5

CRYPTOKEYS = ((1, 2, 257, 1, 1, "SECRET-cryptokeys.content-1"), (2, 2, 256, 1, 1, "SECRET-cryptokeys.content-2"))
METADATA = (
    (1, 2, "SOA-EDIT-API", "DEFAULT"),
    (2, 2, "TSIG-ALLOW-AXFR", "SECRET-domainmetadata.content-2"),
    (3, 1, "API-RECTIFY", "1"),
)

PDNS_CONF = "launch=gmysql\ninclude-dir=/etc/powerdns/pdns.d\ngmysql-host=192.0.2.20\ngmysql-port=3306\ngmysql-dbname=pdns\nlocal-address=192.0.2.1\n"
PDNS_D = "gmysql-user=pdns\ngmysql-password=SECRET-gmysql-password\n"
PANEL6_CONF = (
    "DBType mysql\nDBHost 192.0.2.30\nDBUser dnspanel\nDBPassword=SECRET-panel6-db-password\nDBName=dnspanel\n"
    "PdnsDBHost 192.0.2.31\nPdnsDBUser pdns\nPdnsDBPassword SECRET-panel6-pdns-password\nDefViewName example_view\n"
)
DOVECOT = (
    "info@example.org:%s:1001:1001::/var/mail/vhosts/example.org/info\n"
    "sales@example.com:%s:1001:1001::/var/mail/vhosts/example.com/sales\n" % (HASH6, HASH1)
)


def secret(table, column, key):
    return "SECRET-%s.%s-%s" % (table, column, key)


def zone_rows(name):
    rows = []
    for line in PDNS[name].strip().split("\n"):
        line = line.replace("@HEX@", HEX).replace("@IDN@", IDN).replace("@E9@", "\u00e9")
        parts = line.split("|") + [""] * 6
        rows.append((parts[0], parts[1], parts[2], int(parts[3] or 3600), int(parts[4]) if parts[4] else None, int(parts[5] or 0)))
    return rows


def bind_entries(name):
    entries = []
    for line in BIND[name].strip("\n").replace("@HEX@", HEX).replace("@IDN@", IDN).split("\n"):
        if "|" in line:
            entries.append(list(line.split("|", 1)))
        else:
            entries[-1][1] += "\n" + line
    return entries


def pdns_tables():
    domains, records, ids = [], [], {name: zid for zid, name, _, _ in ZONES}
    ids[UNLISTED] = 7
    for name, zid in sorted(ids.items(), key=lambda p: p[1]):
        slave = name == "replica.example"
        domains.append((zid, name, ",".join(MASTERS) if slave else None, 1735689600 if slave else None,
                        "SLAVE" if slave else ("NATIVE" if zid % 2 == 0 else "MASTER"), None if slave else 2024010100, None))
        for row in zone_rows(name):
            records.append((len(records) + 1, zid) + row[:5] + (row[5], None, 1))
    return {
        "domains": (("id", "name", "master", "last_check", "type", "notified_serial", "account"), domains),
        "records": (("id", "domain_id", "name", "type", "content", "ttl", "prio", "disabled", "ordername", "auth"), records),
        "cryptokeys": (("id", "domain_id", "flags", "active", "published", "content"), CRYPTOKEYS),
        "domainmetadata": (("id", "domain_id", "kind", "content"), METADATA),
    }


def settings_tables(flavour):
    users = [
        (u[0], u[1], 1, u[2], u[3], u[4], u[5], u[6], u[7], secret("users", "passwd", u[1]), secret("users", "safepasswd", u[1]))
        for u in USERS
    ]
    domains = [(z[0], z[1], IDN_UNICODE if z[1] == IDN else z[1], z[3], z[2], "fixture zone") for z in ZONES]
    tables = {
        "users": ("id name active level home fullname uid gid shell passwd safepasswd", users),
        "domain": ("id name name_idn users dtype comment", domains),
    }
    if flavour == "dns":
        tables["users"] = project(tables["users"], "id name active level fullname passwd safepasswd")
        return tables
    e = "example.org"
    tables.update({
        "userprops": ("users name value", [(u[0], "email", u[8]) for u in USERS] + [(2, "lang", "en")]),
        "core_dnssec_domain": ("id name algorithm", [(1, "example.com", 13)]),
        "webdomain": (
            "id name name_idn docroot active users php php_mode php_cgi_version secure ssl_cert ssl_cert_id redirect_http "
            "redirect_www hsts nodejs python nginx_proxy autosubdomain cgi",
            [(1, e, e, "/home/alice/www/" + e, 1, 2, "on", "fpm", "8.2", "on", e, 1, "off", "off", "off", "off", "off", "off", "off", "off")],
        ),
        "webdomain_alias": ("name name_idn webdomain", [("www." + e, "www." + e, 1), (IDN, IDN_UNICODE, 1)]),
        "webdomain_ipaddr": ("value webdomain", [("192.0.2.10", 1)]),
        "ipaddr": ("name", [("192.0.2.10",), ("2001:db8::10",)]),
        "emaildomain": (
            "id name name_idn defaction redirval active users",
            [(1, e, e, "reject", None, 1, 2), (2, "example.com", "example.com", "redirect", "catchall@example.com", 1, 2)],
        ),
        "email": (
            "id name domain maxsize path active password depr_password",
            [(i, n, i, 1024, "/var/mail/vhosts/%s/%s" % (d, n), 1, secret("email", "password", i).ljust(344, "A"),
              secret("email", "depr_password", i)) for i, n, d in ((1, "info", e), (2, "sales", "example.com"))],
        ),
        "email_alias": ("name email", [("postmaster", 1)]),
        "email_forward": ("name email", [("forward@example.net", 2)]),
        "email_responder": ("email message", [(2, "fixture responder text")]),
        "db_server": (
            "id name type host password",
            [(1, "local-mysql", "mysql", "localhost", secret("db_server", "password", 1)),
             (2, "local-pg", "postgresql", "localhost", secret("db_server", "password", 2))],
        ),
        "db_assign": ("id name users db_server", [(1, "alice_blog", 2, 1), (2, "alice_app", 2, 2)]),
        "db_cache": ("db_assign size", [(1, 1048576), (2, 5242880)]),
        "sslcert": ("id name users valid_after type letsencrypt", [(1, e, 2, "2027-03-01 00:00:00", "letsencrypt", 1)]),
        "ftp_users": (
            "id name home passwd hash active enabled users",
            [(1, "alice_ftp", "/home/alice/www/" + e, "", HASH6_FTP, "on", "on", 2)],
        ),
        "core_slaveserver": ("id name addr key", [(1, "ns-secondary.example.net", "198.51.100.8", secret("core_slaveserver", "key", 1))]),
        "slave_ns": (
            "id name username password",
            [(1, "ns-secondary.example.net", secret("slave_ns", "username", 1), secret("slave_ns", "password", 1))],
        ),
    })
    return tables


def project(table, columns):
    full, rows = table
    index = [full.split().index(c) for c in columns.split()]
    return columns, [tuple(r[i] for i in index) for r in rows]


def wal_sum(data, s0, s1, order):
    words = struct.unpack(order + "%dI" % (len(data) // 4), bytes(data))
    for i in range(0, len(words), 2):
        s0 = (s0 + words[i] + s1) & 0xFFFFFFFF
        s1 = (s1 + words[i + 1] + s0) & 0xFFFFFFFF
    return s0, s1


def normalise_wal(path):
    with open(path, "rb") as handle:
        data = bytearray(handle.read())
    order = ">" if struct.unpack(">I", data[:4])[0] & 1 else "<"
    page = struct.unpack(">I", data[8:12])[0]
    data[16:24] = struct.pack(">II", 0x0A0B0C0D, 0x01020304)
    sums = wal_sum(data[:24], 0, 0, order)
    data[24:32] = struct.pack(">II", *sums)
    pos = 32
    while pos + 24 + page <= len(data):
        data[pos + 8 : pos + 16] = data[16:24]
        sums = wal_sum(data[pos : pos + 8] + data[pos + 24 : pos + 24 + page], sums[0], sums[1], order)
        data[pos + 16 : pos + 24] = struct.pack(">II", *sums)
        pos += 24 + page
    with open(path, "wb") as handle:
        handle.write(data)


def write_sqlite(dest, tables):
    scratch = tempfile.mkdtemp()
    try:
        path = os.path.join(scratch, "settings.db")
        conn = sqlite3.connect(path, isolation_level=None)
        conn.execute("PRAGMA page_size=4096")
        conn.execute("PRAGMA journal_mode=WAL")
        conn.execute("PRAGMA wal_autocheckpoint=0")
        conn.execute("BEGIN")
        for name, (columns, rows) in tables.items():
            names = columns.split()
            ddl = ", ".join(c + (" INTEGER PRIMARY KEY" if c == "id" else "") for c in names)
            conn.execute("CREATE TABLE %s (%s)" % (name, ddl))
            late = [r for r in rows if name == "domain" and r[0] == LATE_ZONE]
            conn.executemany("INSERT INTO %s VALUES (%s)" % (name, ",".join("?" * len(names))), [r for r in rows if r not in late])
        conn.execute("COMMIT")
        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        conn.execute("BEGIN")
        conn.execute("UPDATE users SET active=0 WHERE name=?", (SUSPENDED,))
        conn.execute("INSERT INTO domain VALUES (?,?,?,?,?,?)", [r for r in tables["domain"][1] if r[0] == LATE_ZONE][0])
        conn.execute("COMMIT")
        for suffix in ("", "-wal"):
            shutil.copyfile(path + suffix, dest + suffix)
        conn.close()
    finally:
        shutil.rmtree(scratch)
    normalise_wal(dest + "-wal")
    keep = tempfile.mkdtemp()
    try:
        for suffix in ("", "-wal"):
            shutil.copyfile(dest + suffix, os.path.join(keep, "f" + suffix))
        probe = sqlite3.connect(dest)
        probe.execute("SELECT count(*) FROM sqlite_master").fetchone()
        shutil.copyfile(dest + "-shm", os.path.join(keep, "f-shm"))
        probe.close()
        for suffix in ("", "-wal", "-shm"):
            shutil.copyfile(os.path.join(keep, "f" + suffix), dest + suffix)
    finally:
        shutil.rmtree(keep)


def write_foreign_sqlite(dest):
    if os.path.exists(dest):
        os.remove(dest)
    conn = sqlite3.connect(dest, isolation_level=None)
    conn.execute("CREATE TABLE notice (id INTEGER PRIMARY KEY, text)")
    conn.execute("INSERT INTO notice VALUES (1, 'disk almost full')")
    conn.close()


def put(root, rel, data, mode=0o644):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as handle:
        handle.write(data if isinstance(data, bytes) else data.encode("utf-8"))
    os.chmod(path, mode)


def write_bind(root):
    for rel, text in NAMED.items():
        put(root, rel, text)
    for name in BIND:
        text = "\n".join(entry[1] for entry in bind_entries(name)) + "\n"
        put(root, "var/cache/bind/%s.zone" % name, text)
    for rel, text in BIND_EXTRA.items():
        put(root, "var/cache/bind/" + rel, text)


def write_shim(root, tables):
    answers = {name: {"columns": list(cols), "rows": [list(r) for r in rows]} for name, (cols, rows) in tables.items()}
    put(root, "shim/answers.json", json.dumps({"tables": answers}, indent=1, sort_keys=True) + "\n")
    with open(SHIM_SOURCE, "rb") as handle:
        put(root, "shim/mysql", handle.read(), 0o755)


def build(root, variant):
    put(root, "etc/machine-id", "0123456789abcdef0123456789abcdef\n")
    put(root, "etc/os-release", 'ID=debian\nVERSION_ID="12"\nPRETTY_NAME="Debian GNU/Linux 12 (bookworm)"\n')
    flavour = "dns" if variant in ("dns5", "dns6") else "hosting"
    if variant != "dns6":
        dest = os.path.join(root, SETTINGS)
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        for suffix in ("", "-wal", "-shm"):
            if os.path.exists(dest + suffix):
                os.remove(dest + suffix)
        write_sqlite(dest, settings_tables(flavour))
    if flavour == "hosting":
        put(root, "etc/dovecot/dovecot.passwd", DOVECOT)
        put(root, "usr/local/mgr5/etc/panel.conf.d/db.conf", b"")
        write_foreign_sqlite(os.path.join(root, "usr/local/mgr5/etc/notify.db"))
    if variant in ("hosting-bind", "dns5"):
        write_bind(root)
    if variant == "hosting-pdns":
        put(root, "etc/powerdns/pdns.conf", PDNS_CONF)
        put(root, "etc/powerdns/pdns.d/gmysql.conf", PDNS_D)
        write_shim(root, pdns_tables())
    if variant == "dns6":
        put(root, "opt/example/dnspanel/etc/dnspanel.conf", PANEL6_CONF)
        tables = pdns_tables()
        tables.update({k: (v[0].split(), v[1]) for k, v in settings_tables("dns").items()})
        write_shim(root, final_state(tables))


def final_state(tables):
    tables["users"] = (tables["users"][0], [r[:2] + (0 if r[1] == SUSPENDED else r[2],) + r[3:] for r in tables["users"][1]])
    return tables


def counts_of(variant, name):
    if name == "replica.example" and variant in ("hosting-bind", "dns5"):
        return {}
    if variant in ("hosting-bind", "dns5"):
        return dict(sorted(collections.Counter(t for t, _ in bind_entries(name) if t).items()))
    return dict(sorted(collections.Counter(r[1] for r in zone_rows(name)).items()))


def expected_for(variant):
    owners = {u[0]: u[1] for u in USERS}
    with_mail = variant.startswith("hosting")
    zones = []
    for zid, name, dtype, owner in ZONES:
        zone = {"name": name, "unicode": IDN_UNICODE if name == IDN else name, "owner": owners[owner], "type": dtype,
                "records": counts_of(variant, name), "signed": name in SIGNED and variant != "dns5"}
        if dtype == "slave":
            zone["masters"] = list(MASTERS)
        zones.append(zone)
    users = [{"name": u[1], "level": u[2], "active": u[1] != SUSPENDED, "email": u[8] if with_mail else None} for u in USERS]
    return {"users": users, "zones": zones, "ignored": [UNLISTED]}


def main(argv):
    parser = argparse.ArgumentParser()
    parser.add_argument("dir")
    parser.add_argument("--variant", default="hosting-bind", choices=VARIANTS)
    args = parser.parse_args(argv)
    root = os.path.abspath(args.dir)
    os.makedirs(root, exist_ok=True)
    build(root, args.variant)
    put(root, "expected.json", json.dumps({v: expected_for(v) for v in VARIANTS}, indent=1, sort_keys=True) + "\n")
    for base, dirs, files in os.walk(root):
        for name in dirs + files:
            os.utime(os.path.join(base, name), (EPOCH, EPOCH))
    os.utime(root, (EPOCH, EPOCH))


if __name__ == "__main__":
    main(sys.argv[1:])
