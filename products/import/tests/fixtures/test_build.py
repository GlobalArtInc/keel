import collections
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
BUILD = os.path.join(HERE, "build.py")
VARIANTS = ("hosting-bind", "hosting-pdns", "dns5", "dns6")
DB = "usr/local/mgr5/etc/settings.db"
HOSTING_SECRETS = {
    "users.passwd", "users.safepasswd", "email.password", "email.depr_password", "db_server.password",
    "slave_ns.username", "slave_ns.password", "core_slaveserver.key",
}
DNS_SECRETS = {"users.passwd", "users.safepasswd"}
SECRET_FILES = {
    "hosting-bind": {DB: HOSTING_SECRETS, DB + "-wal": HOSTING_SECRETS},
    "hosting-pdns": {
        DB: HOSTING_SECRETS,
        DB + "-wal": HOSTING_SECRETS,
        "etc/powerdns/pdns.d/gmysql.conf": None,
        "shim/answers.json": {"cryptokeys.content", "domainmetadata.content"},
    },
    "dns5": {DB: DNS_SECRETS, DB + "-wal": DNS_SECRETS},
    "dns6": {
        "opt/example/dnspanel/etc/dnspanel.conf": None,
        "shim/answers.json": {"cryptokeys.content", "domainmetadata.content"} | DNS_SECRETS,
    },
}


def files_of(root):
    found = {}
    for base, _, names in os.walk(root):
        for name in names:
            path = os.path.join(base, name)
            found[os.path.relpath(path, root)] = path
    return found


def read_bytes(path):
    with open(path, "rb") as handle:
        return handle.read()


def sqlite_copy(source, with_wal):
    scratch = tempfile.mkdtemp()
    shutil.copyfile(source, os.path.join(scratch, "s.db"))
    if with_wal:
        shutil.copyfile(source + "-wal", os.path.join(scratch, "s.db-wal"))
    return scratch, sqlite3.connect(os.path.join(scratch, "s.db"))


def secret_columns_sqlite(path):
    scratch, conn = sqlite_copy(path[: -len("-wal")] if path.endswith("-wal") else path, True)
    found = set()
    for (table,) in conn.execute("SELECT name FROM sqlite_master WHERE type='table'").fetchall():
        cursor = conn.execute("SELECT * FROM %s" % table)
        names = [d[0] for d in cursor.description]
        for row in cursor.fetchall():
            found.update("%s.%s" % (table, n) for n, v in zip(names, row) if isinstance(v, str) and "SECRET-" in v)
    conn.close()
    shutil.rmtree(scratch)
    return found


def shim(root, query, *extra):
    result = subprocess.run(
        [os.path.join(root, "shim", "mysql"), "--batch", *extra, "-e", query],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        universal_newlines=True,
    )
    lines = [line.split("\t") for line in result.stdout.splitlines()]
    return result.returncode, lines[1:], result.stderr


class BuilderTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.mkdtemp()
        for run in ("a", "b"):
            for variant in VARIANTS:
                target = os.path.join(cls.tmp, run, variant)
                subprocess.run([sys.executable, BUILD, target, "--variant", variant], check=True)
        cls.root = {v: os.path.join(cls.tmp, "a", v) for v in VARIANTS}
        with open(os.path.join(cls.root["dns5"], "expected.json")) as handle:
            cls.expected = json.load(handle)

    def fresh(self, variant):
        target = tempfile.mkdtemp(dir=self.tmp)
        shutil.rmtree(target)
        shutil.copytree(self.root[variant], target)
        return target

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp)

    def test_two_runs_are_byte_identical_wal_and_shm_included(self):
        for variant in VARIANTS:
            first, second = files_of(self.root[variant]), files_of(os.path.join(self.tmp, "b", variant))
            self.assertEqual(sorted(first), sorted(second), variant)
            for rel in first:
                self.assertEqual(read_bytes(first[rel]), read_bytes(second[rel]), "%s %s" % (variant, rel))

    def test_secret_values_sit_only_where_expected(self):
        for variant in VARIANTS:
            files = files_of(self.root[variant])
            holders = {rel for rel, path in files.items() if b"SECRET-" in read_bytes(path)}
            self.assertEqual(holders, set(SECRET_FILES[variant]), variant)
            for rel, columns in SECRET_FILES[variant].items():
                if columns is None:
                    continue
                if rel.endswith("answers.json"):
                    tables = json.loads(read_bytes(files[rel]))["tables"]
                    found = {
                        "%s.%s" % (t, c)
                        for t, body in tables.items()
                        for row in body["rows"]
                        for c, v in zip(body["columns"], row)
                        if isinstance(v, str) and "SECRET-" in v
                    }
                else:
                    found = secret_columns_sqlite(files[rel])
                self.assertEqual(found, columns, "%s %s" % (variant, rel))

    def test_the_wal_file_holds_rows_the_database_file_lacks(self):
        for variant in ("hosting-bind", "hosting-pdns", "dns5"):
            path = os.path.join(self.root[variant], DB)
            self.assertGreater(os.path.getsize(path + "-wal"), 32)
            self.assertTrue(os.path.exists(path + "-shm"))
            for with_wal, zones, active in ((False, 5, 1), (True, 6, 0)):
                scratch, conn = sqlite_copy(path, with_wal)
                self.assertEqual(conn.execute("SELECT count(*) FROM domain").fetchone()[0], zones, variant)
                self.assertEqual(conn.execute("SELECT active FROM users WHERE name='bob'").fetchone()[0], active, variant)
                conn.close()
                shutil.rmtree(scratch)

    def test_every_zone_of_expected_json_exists_in_the_source(self):
        for variant in VARIANTS:
            root, expected = self.root[variant], self.expected[variant]
            names = {z["name"] for z in expected["zones"]}
            self.assertEqual(len(names), 6, variant)
            if variant != "dns6":
                scratch, conn = sqlite_copy(os.path.join(root, DB), True)
                owners = dict(conn.execute("SELECT d.name, u.name FROM domain d JOIN users u ON u.id = d.users").fetchall())
                conn.close()
                shutil.rmtree(scratch)
                self.assertEqual(owners, {z["name"]: z["owner"] for z in expected["zones"]}, variant)
            if variant in ("hosting-bind", "dns5"):
                self.check_bind(root, expected)
            else:
                self.check_pdns(self.fresh(variant), variant, expected)
            for zone in expected["ignored"]:
                self.assertNotIn(zone, names)

    def check_bind(self, root, expected):
        zones, pending, directory = {}, ["etc/bind/named.conf"], None
        while pending:
            text = read_bytes(os.path.join(root, pending.pop())).decode()
            text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
            text = re.sub(r"//[^\n]*", "", text)
            directory = directory or re.search(r'directory\s+"([^"]+)"', text)
            pending += [i.lstrip("/") for i in re.findall(r'include\s+"([^"]+)"', text)]
            for chunk in text.split('zone "')[1:]:
                zones[chunk.split('"')[0]] = chunk
        base = directory.group(1).lstrip("/")
        for zone in expected["zones"]:
            chunk = zones[zone["name"]]
            if zone["type"] == "slave":
                self.assertTrue(all(m in chunk for m in zone["masters"]))
            else:
                self.assertTrue(os.path.exists(os.path.join(root, base, re.search(r'file\s+"([^"]+)"', chunk).group(1))))

    def check_pdns(self, root, variant, expected):
        code, rows, _ = shim(root, "SELECT id, name FROM domains")
        self.assertEqual(code, 0)
        ids = {name: int(i) for i, name in rows}
        for zone in expected["zones"]:
            _, records, _ = shim(root, "SELECT type FROM records WHERE domain_id = %d" % ids[zone["name"]])
            self.assertEqual(dict(collections.Counter(r[0] for r in records)), zone["records"], zone["name"])
        if variant == "dns6":
            _, listed, _ = shim(root, "SELECT name FROM domain")
            self.assertEqual({r[0] for r in listed}, {z["name"] for z in expected["zones"]})

    def test_the_shim_logs_arguments_and_never_the_defaults_file(self):
        root = self.fresh("hosting-pdns")
        defaults = os.path.join(self.tmp, "defaults.cnf")
        with open(defaults, "w") as handle:
            handle.write("[client]\npassword=SECRET-in-defaults\n")
        shim(root, "SELECT id FROM domains", "--defaults-extra-file=" + defaults)
        code, _, error = shim(root, "SELECT x FROM nothing")
        self.assertEqual(code, 1)
        self.assertIn("shim cannot answer", error)
        log = read_bytes(os.path.join(root, "shim", "calls.log")).decode()
        self.assertIn("--defaults-extra-file=" + defaults, log)
        self.assertNotIn("SECRET-in-defaults", log)
        self.assertEqual(len(log.splitlines()), 2)


if __name__ == "__main__":
    unittest.main()
