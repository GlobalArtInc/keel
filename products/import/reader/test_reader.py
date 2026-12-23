import ast
import collections
import contextlib
import errno
import hashlib
import importlib.util
import io
import json
import os
import pty
import shutil
import signal
import sqlite3
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
READER = os.path.join(HERE, "read-mgr5.py")
BUILD = os.path.join(HERE, "..", "tests", "fixtures", "build.py")
VARIANTS = ("hosting-bind", "hosting-pdns", "dns5", "dns6")
MANIFEST = "keel-import/manifest.json"
DB = "usr/local/mgr5/etc/settings.db"
BIND = "var/cache/bind"
NOATIME = getattr(os, "O_NOATIME", 0)
CHILD_PATH = '"PATH": "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"'
WRAPPER = """#!%(python)s
import json, os, stat, sys
argv = sys.argv[1:]
info = {"name": os.path.basename(sys.argv[0]), "argv": argv, "env": dict(os.environ)}
if argv and argv[0].startswith("--defaults-extra-file="):
    path = argv[0].split("=", 1)[1]
    info["mode"] = stat.S_IMODE(os.stat(path).st_mode)
    with open(path) as handle:
        info["defaults"] = handle.read()
with open(%(log)r, "a") as handle:
    handle.write(json.dumps(info) + "\\n")
os.execv(%(python)r, [%(python)r, %(shim)r] + argv)
"""
DECOYS = ("mysql", "mariadb", "mysqldump", "sqlite3", "sh", "bash", "python3", "mgrctl", "pdnsutil", "rndc",
          "doveadm")


def read_quiet(path):
    fd = os.open(path, os.O_RDONLY | NOATIME)
    with os.fdopen(fd, "rb") as handle:
        return handle.read()


def reader_source(child_path):
    source = read_quiet(READER).decode("utf-8")
    assert source.count(CHILD_PATH) == 1
    return source.replace(CHILD_PATH, '"PATH": %s' % json.dumps(child_path)).encode("utf-8")


def load_reader(child_path="/nonexistent"):
    spec = importlib.util.spec_from_file_location("read_mgr5", READER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    module.PAUSE = 0
    module.CHILD_ENV = dict(module.CHILD_ENV, PATH=child_path)
    return module


def private_dirs(*extra):
    bases = [d for d in ("/dev/shm", tempfile.gettempdir()) + extra if os.path.isdir(d)]
    return {os.path.join(b, n) for b in bases for n in os.listdir(b) if n.startswith("keel-import-")}


def tree_state(root):
    state = {}
    for base, dirs, names in os.walk(root):
        dirs[:] = [d for d in dirs if not (base == root and d == "shim")]
        for name in dirs + names:
            path = os.path.join(base, name)
            info = os.lstat(path)
            regular = stat.S_ISREG(info.st_mode)
            state[os.path.relpath(path, root)] = (
                info.st_mtime_ns, info.st_atime_ns if regular and NOATIME else None,
                hashlib.sha256(read_quiet(path)).hexdigest() if regular else None)
    return state


def unpack(data):
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        members = tar.getmembers()
        files = {m.name: tar.extractfile(m).read() for m in members}
    return [m.name for m in members], files, json.loads(files[MANIFEST])


def table(files, member):
    body = json.loads(files[member])
    return [dict(zip(body["columns"], row)) for row in body["rows"]]


def append(path, text):
    with open(path, "a") as handle:
        handle.write(text)


class ReaderTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.mkdtemp()
        cls.built = {}
        for variant in VARIANTS:
            cls.built[variant] = os.path.join(cls.tmp, "built", variant)
            subprocess.run([sys.executable, BUILD, cls.built[variant], "--variant", variant], check=True)
        with open(os.path.join(cls.built["dns5"], "expected.json")) as handle:
            cls.expected = json.load(handle)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp)

    def setUp(self):
        self.work = tempfile.mkdtemp(dir=self.tmp)
        self.before = self.private_dirs()
        self.decoys = tempfile.mkdtemp(dir=self.work)
        for name in DECOYS:
            self.script(self.decoys, name, "#!/bin/sh\necho \"$0\" >> %s/decoys.log\nexit 1\n" % self.work)

    def tearDown(self):
        self.assertEqual(self.private_dirs(), self.before, "a private directory stays")

    def private_dirs(self):
        return private_dirs(self.work)

    def script(self, directory, name, text):
        path = os.path.join(directory, name)
        with open(path, "w") as handle:
            handle.write(text)
        os.chmod(path, 0o755)

    def fresh(self, variant):
        root = os.path.join(tempfile.mkdtemp(dir=self.work), variant)
        shutil.copytree(self.built[variant], root, symlinks=True)
        return root

    def bin(self, root, names=("mysql",)):
        path = tempfile.mkdtemp(dir=self.work)
        for name in names:
            self.script(path, name, WRAPPER % {"log": os.path.join(self.work, "calls.log"), "python": sys.executable,
                                               "shim": os.path.join(root, "shim", "mysql")})
        return path

    def calls(self):
        path = os.path.join(self.work, "calls.log")
        if not os.path.exists(path):
            return []
        with open(path) as handle:
            return [json.loads(line) for line in handle]

    def run_reader(self, root, *arguments, path=None, **options):
        env = {"PATH": self.decoys, "TMPDIR": self.work, "CANARY_VARIABLE": "present"}
        settings = dict({"cwd": self.work, "stdout": subprocess.PIPE, "stderr": subprocess.PIPE}, **options)
        return subprocess.run([sys.executable, "-", "--root", root] + list(arguments), env=env, timeout=120,
                              input=reader_source(path or self.bin(root)), **settings)

    def in_process(self, reader, *arguments):
        error = io.StringIO()
        with contextlib.redirect_stderr(error):
            code = reader.main(list(arguments))
        return code, error.getvalue()

    def archive(self, root, *arguments, code=0, **options):
        result = self.run_reader(root, "--parts", "dns,mail", *arguments, **options)
        self.assertEqual(result.returncode, code, result.stderr.decode())
        names, files, manifest = unpack(result.stdout)
        self.assertEqual(names[-1], MANIFEST)
        self.assertEqual([m["name"] for m in manifest["members"]], names[:-1])
        for member in manifest["members"]:
            self.assertEqual(hashlib.sha256(files[member["name"]]).hexdigest(), member["sha256"])
        return files, manifest, result

    def skipped(self, manifest):
        return {s["path"]: s["reason"] for s in manifest["skipped"]}

    def test_the_archive_of_each_flavour_lists_every_zone_and_owner(self):
        for variant in VARIANTS:
            root, expected = self.fresh(variant), self.expected[variant]
            files, manifest, _ = self.archive(root)
            self.assertEqual((manifest["format"], manifest["version"]), ("keel-import-mgr5", 1))
            self.assertEqual(manifest["parts"], ["users", "dns", "mail"])
            self.assertEqual(manifest["source"]["flavour"], "hosting" if variant.startswith("hosting") else "dns")
            users = table(files, "panel/users.json")
            props = table(files, "panel/userprops.json") if "panel/userprops.json" in files else []
            emails = {p["users"]: p["value"] for p in props if p["name"] == "email"}
            self.assertEqual(len(emails), len(props), variant)
            found = [{"name": u["name"], "level": u["level"], "active": bool(u["active"]), "email": emails.get(u["id"])}
                     for u in users]
            self.assertEqual(sorted(found, key=lambda u: u["name"]), expected["users"], variant)
            names = {u["id"]: u["name"] for u in users}
            owners = {d["name"]: (names[d["users"]], d["dtype"]) for d in table(files, "panel/domain.json")}
            self.assertEqual(owners, {z["name"]: (z["owner"], z["type"]) for z in expected["zones"]}, variant)
            if "dns/bind/index.json" in files:
                signed = self.check_bind(root, files, expected)
            else:
                signed = self.check_pdns(files, expected)
            self.assertEqual(signed, {z["name"] for z in expected["zones"] if z["signed"]}, variant)
            if variant.startswith("hosting"):
                hashes = json.loads(files["mail/passwd.json"])
                self.assertEqual([h["address"] for h in hashes], ["info@example.org", "sales@example.com"])

    def check_bind(self, root, files, expected):
        index = {entry["zone"]: entry for entry in json.loads(files["dns/bind/index.json"])}
        self.assertEqual(set(index), {z["name"] for z in expected["zones"]})
        for zone in expected["zones"]:
            entry = index[zone["name"]]
            if zone["type"] == "slave":
                self.assertEqual((entry["masters"], entry["file"]), (zone["masters"], None))
            else:
                self.assertEqual(files[entry["file"]], read_quiet(os.path.join(root, BIND, zone["name"] + ".zone")))
        dnssec = files.get("panel/core_dnssec_domain.json")
        return {row["name"] for row in table(files, "panel/core_dnssec_domain.json")} if dnssec else set()

    def check_pdns(self, files, expected):
        ids = {d["name"]: d["id"] for d in table(files, "dns/pdns/domains.json")}
        self.assertEqual(set(ids), {z["name"] for z in expected["zones"]})
        types = collections.defaultdict(collections.Counter)
        for record in table(files, "dns/pdns/records.json"):
            types[record["domain_id"]][record["type"]] += 1
        for zone in expected["zones"]:
            self.assertEqual(dict(types[ids[zone["name"]]]), zone["records"], zone["name"])
        keys = {row["domain_id"]: row["cryptokeys"] for row in table(files, "dns/pdns/signed.json")}
        return {name for name, i in ids.items() if keys[i]}

    def test_no_secret_column_reaches_the_archive(self):
        for variant in VARIANTS:
            root = self.fresh(variant)
            files, _, result = self.archive(root)
            self.assertNotIn(b"SECRET-", result.stdout, variant)
            self.assertNotIn(b"SECRET-", result.stderr, variant)
            if variant in ("hosting-pdns", "dns6"):
                with open(os.path.join(root, "shim", "calls.log")) as handle:
                    queries = [json.loads(line)["query"] for line in handle]
                for statement in ";".join(queries).split(";"):
                    self.assertNotRegex(statement, r"passwd|password|SELECT\s+\*")
                    if "FROM `cryptokeys`" in statement or "FROM `domainmetadata`" in statement:
                        self.assertNotIn("content", statement)
        statements, connect = [], sqlite3.connect

        def traced(*arguments, **options):
            connection = connect(*arguments, **options)
            connection.set_trace_callback(lambda statement: statements.append(statement))
            return connection
        with mock.patch("sqlite3.connect", traced):
            code, _ = self.in_process(load_reader(), "--root", self.fresh("hosting-bind"), "--parts", "dns,mail",
                                      "--out", os.path.join(self.work, "traced.tar"))
        self.assertEqual(code, 0)
        self.assertTrue(any("FROM `users`" in s for s in statements))
        for statement in statements:
            self.assertNotRegex(statement, r"passwd|password|SELECT\s+\*")

    def test_the_sqlite_copy_is_opened_query_only(self):
        reader, test = load_reader(), self
        original = reader.Sqlite.tables

        def probing(database):
            with test.assertRaises(sqlite3.OperationalError):
                database.conn.execute("CREATE TABLE probe (x)")
            return original(database)
        with mock.patch.object(reader.Sqlite, "tables", probing):
            code, error = self.in_process(reader, "--root", self.fresh("hosting-bind"), "--out",
                                          os.path.join(self.work, "out.tar"))
        self.assertEqual(code, 0, error)

    def test_the_private_directory_is_0700_and_gone_afterwards(self):
        reader, modes = load_reader(), []
        original = reader.Sqlite.__init__

        def recording(database, session, copy):
            modes.append((stat.S_IMODE(os.stat(session.private).st_mode), os.path.dirname(session.private)))
            original(database, session, copy)
        with mock.patch.object(reader.Sqlite, "__init__", recording):
            code, error = self.in_process(reader, "--root", self.fresh("hosting-bind"), "--out",
                                          os.path.join(self.work, "out.tar"))
        self.assertEqual(code, 0, error)
        shm = os.path.isdir("/dev/shm") and os.access("/dev/shm", os.W_OK)
        self.assertEqual(set(modes), {(0o700, "/dev/shm" if shm else tempfile.gettempdir())})

    def test_other_files_beside_the_settings_are_skipped_and_their_copies_removed(self):
        reader, root, copies = load_reader(), self.fresh("hosting-bind"), []
        other = sqlite3.connect(os.path.join(root, "usr/local/mgr5/etc/other.db"))
        other.execute("CREATE TABLE notes (x)")
        other.close()
        append(os.path.join(root, "usr/local/mgr5/etc/junk.db"), "not a database\n")
        original = reader.Sqlite.discard

        def discarding(database):
            original(database)
            copies.append(os.path.exists(database.copy))
        out = os.path.join(self.work, "out.tar")
        with mock.patch.object(reader.Sqlite, "discard", discarding):
            code, error = self.in_process(reader, "--root", root, "--out", out)
        self.assertEqual((code, copies), (0, [False, False]), error)
        reasons = self.skipped(unpack(read_quiet(out))[2])
        self.assertEqual(reasons["/usr/local/mgr5/etc/junk.db"], "not a sqlite database")

    def test_the_source_tree_is_unchanged(self):
        for variant in VARIANTS:
            root = self.fresh(variant)
            before = tree_state(root)
            self.assertIn(DB + "-shm" if variant != "dns6" else "etc/machine-id", before)
            self.archive(root)
            self.assertEqual(tree_state(root), before, variant)

    def test_only_mysql_and_mysqldump_are_executed(self):
        tree = ast.parse(read_quiet(READER))
        calls = [node for node in ast.walk(tree) if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
                 and isinstance(node.func.value, ast.Name) and node.func.value.id in ("subprocess", "os", "pty")]
        spawned = [c.func.value.id + "." + c.func.attr for c in calls
                   if c.func.value.id != "os" or c.func.attr.startswith(("system", "popen", "exec", "spawn", "posix"))]
        self.assertEqual(spawned, ["subprocess.Popen"])
        for variant in VARIANTS:
            self.archive(self.fresh(variant))
        self.assertEqual({c["name"] for c in self.calls()}, {"mysql"})
        os.remove(os.path.join(self.work, "calls.log"))
        root = self.fresh("dns6")
        self.archive(root, path=self.bin(root, ("mariadb",)))
        self.assertEqual({c["name"] for c in self.calls()}, {"mariadb"})
        self.assertFalse(os.path.exists(os.path.join(self.work, "decoys.log")))

    def test_credentials_never_reach_argv(self):
        secrets = {"hosting-pdns": ["SECRET-gmysql-password"],
                   "dns6": ["SECRET-panel6-db-password", "SECRET-panel6-pdns-password"]}
        for variant, expected in secrets.items():
            self.archive(self.fresh(variant))
        calls = self.calls()
        found = {s for c in calls for s in sum(secrets.values(), []) if 'password="%s"' % s in c["defaults"]}
        self.assertEqual(found, set(sum(secrets.values(), [])))
        for call in calls:
            self.assertTrue(call["argv"][0].startswith("--defaults-extra-file="))
            self.assertEqual(call["argv"][1], "--local-infile=0")
            self.assertIn("--default-character-set=binary", call["argv"])
            self.assertEqual(call["mode"], 0o600)
            self.assertNotIn("SECRET-", json.dumps([call["argv"], call["env"]]))
            self.assertNotIn("CANARY_VARIABLE", call["env"])
            self.assertEqual(call["env"]["MYSQL_HISTFILE"], "/dev/null")
            self.assertFalse(os.path.exists(call["argv"][0].split("=", 1)[1]))

    def test_read_only_and_a_consistent_snapshot_are_sent(self):
        root = self.fresh("dns6")
        self.archive(root)
        with open(os.path.join(root, "shim", "calls.log")) as handle:
            queries = [json.loads(line)["query"] for line in handle]
        reads = [q.split(";\n")[:-1] for q in queries if "CONSISTENT SNAPSHOT" in q]
        self.assertEqual(len(reads), 2)
        for statements in reads:
            self.assertEqual(statements[1:3], ["SET SESSION TRANSACTION /*!50605 READ ONLY, */ ISOLATION LEVEL "
                                               "REPEATABLE READ", "START TRANSACTION WITH CONSISTENT SNAPSHOT"])
            self.assertEqual(statements[-1], "COMMIT")
        answers = os.path.join(root, "shim", "answers.json")
        with open(answers) as handle:
            data = dict(json.load(handle), version="5.1.73-log")
        with open(answers, "w") as handle:
            json.dump(data, handle)
        old = self.run_reader(root)
        self.assertEqual((old.returncode, old.stdout), (1, b""))
        self.assertIn(b"version 5.1; the reader needs 5.5", old.stderr)

    def test_a_wal_copy_changing_between_reads_is_retried(self):
        reader, root = load_reader(), self.fresh("hosting-bind")
        original, changes = reader.read_pair, []

        def changing(session, path, copy=None):
            if copy is None and path.endswith(DB) and len(changes) < limit:
                changes.append(path)
                with open(os.path.join(root, DB + "-wal"), "ab") as handle:
                    handle.write(b"\0" * 7)
            return original(session, path, copy)
        for limit, code in ((1, 0), (reader.TRIES, 1)):
            out = os.path.join(self.work, "retry-%d.tar" % limit)
            with mock.patch.object(reader, "read_pair", changing):
                found, error = self.in_process(reader, "--root", root, "--out", out)
            self.assertEqual(found, code, error)
            del changes[:]
            if code == 0:
                _, files, _ = unpack(read_quiet(out))
                self.assertEqual(len(json.loads(files["dns/bind/index.json"])), 6)
            else:
                self.assertIn("changed during %d reads" % reader.TRIES, error)
                self.assertFalse(os.path.exists(out))

    def test_stdout_mode_writes_no_file(self):
        root, cwd = self.fresh("hosting-bind"), tempfile.mkdtemp(dir=self.work)
        files, _, _ = self.archive(root, cwd=cwd)
        self.assertIn("dns/bind/index.json", files)
        self.assertEqual(os.listdir(cwd), [])
        master, slave = pty.openpty()
        try:
            refused = self.run_reader(root, stdout=slave)
        finally:
            os.close(master)
            os.close(slave)
        self.assertEqual(refused.returncode, 2)
        self.assertIn(b"terminal", refused.stderr)

    def test_signals_and_errors_leave_nothing_behind(self):
        root, marker = self.fresh("hosting-pdns"), os.path.join(self.work, "started")
        slow = tempfile.mkdtemp(dir=self.work)
        self.script(slow, "mysql", "#!/bin/sh\n: > %s\nexec /bin/sleep 60\n" % marker)
        out = os.path.join(self.work, "out.tar")
        for number, arguments in ((signal.SIGINT, []), (signal.SIGTERM, ["--out", out]), (signal.SIGHUP, [])):
            child = self.start(root, slow, lambda: os.path.exists(marker), arguments)
            child.send_signal(number)
            error = child.communicate(timeout=30)[1]
            self.assertEqual(child.returncode, 128 + number, error.decode())
            self.assertEqual(self.private_dirs(), self.before)
            self.assertNotIn(b"Traceback", error)
            self.assertIn(b"nothing was kept" if arguments else b"stdout is incomplete", error)
            self.assertFalse(os.path.exists(out))
            os.remove(marker)
        reader = load_reader()
        with mock.patch.object(reader.Archive, "finish", mock.Mock(side_effect=reader.ReaderError("refused"))):
            code, error = self.in_process(reader, "--root", self.fresh("hosting-bind"), "--out", out)
        self.assertEqual(code, 1, error)
        self.assertFalse(os.path.exists(out))
        bind = self.fresh("hosting-bind")
        append(os.path.join(bind, BIND, "example.org.zone"), "; padding\n" * 400000)
        blocked = self.start(bind, slow, lambda: self.private_dirs() - self.before, [])
        time.sleep(1)
        blocked.send_signal(signal.SIGTERM)
        self.assertEqual(blocked.wait(timeout=20), 128 + signal.SIGTERM)
        blocked.stdout.close()
        self.assertNotIn(b"Traceback", blocked.stderr.read())
        blocked.stderr.close()
        child = self.start(bind, slow, lambda: self.private_dirs() - self.before, [])
        child.stdout.close()
        error = child.stderr.read()
        child.stderr.close()
        self.assertEqual(child.wait(timeout=30), 1, error.decode())
        self.assertIn(b"went away", error)
        self.assertNotIn(b"Traceback", error)

    def start(self, root, path, ready, arguments):
        env = {"PATH": self.decoys, "TMPDIR": self.work}
        child = subprocess.Popen([sys.executable, "-", "--root", root, "--parts", "dns"] + arguments,
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env,
                                 cwd=self.work)
        child.stdin.write(reader_source(path))
        child.stdin.close()
        child.stdin = None
        deadline = time.time() + 20
        while not ready() and time.time() < deadline:
            time.sleep(0.02)
        self.assertTrue(ready() and self.private_dirs() - self.before, "the reader never got going")
        return child

    def test_links_hard_links_and_special_files_are_skipped_and_listed(self):
        root = self.fresh("hosting-bind")
        zones, etc = os.path.join(root, BIND), os.path.join(root, "etc", "bind")
        os.remove(os.path.join(zones, "example.com.zone"))
        os.symlink("example.org.zone", os.path.join(zones, "example.com.zone"))
        os.link(os.path.join(zones, "example.net.zone"), os.path.join(root, "twin"))
        os.remove(os.path.join(zones, "zone.example.zone"))
        os.mkfifo(os.path.join(zones, "zone.example.zone"))
        os.rename(os.path.join(etc, "zones.d", "extra.conf"), os.path.join(etc, "extra-real.conf"))
        os.symlink("../extra-real.conf", os.path.join(etc, "zones.d", "extra.conf"))
        os.makedirs(os.path.join(root, "srv"))
        append(os.path.join(root, "srv", "outside.conf"), 'zone "outside.example" { type master; file "o.zone"; };\n')
        os.symlink("/srv/outside.conf", os.path.join(etc, "outside.conf"))
        append(os.path.join(etc, "named.conf.local"), 'include "/etc/bind/outside.conf";\n')
        files, manifest, _ = self.archive(root)
        index = {entry["zone"]: entry for entry in json.loads(files["dns/bind/index.json"])}
        self.assertEqual(len(index), 6)
        self.assertEqual({z for z, e in index.items() if e["file"] is None},
                         {"example.com", "example.net", "zone.example", "replica.example"})
        reasons = self.skipped(manifest)
        self.assertIn("symbolic link", reasons["/var/cache/bind/example.com.zone"])
        self.assertIn("hard link", reasons["/var/cache/bind/example.net.zone"])
        self.assertIn("not a regular file", reasons["/var/cache/bind/zone.example.zone"])
        self.assertIn("outside /etc", reasons["/etc/bind/outside.conf"])

    def test_a_link_somebody_else_owns_is_not_followed(self):
        reader, root = load_reader(), self.fresh("hosting-bind")
        etc = os.path.join(root, "etc", "bind")
        os.rename(os.path.join(etc, "zones.d", "extra.conf"), os.path.join(etc, "extra-real.conf"))
        link = os.path.join(etc, "zones.d", "extra.conf")
        os.symlink("../extra-real.conf", link)
        if os.geteuid() == 0:
            os.lchown(link, 4242, 4242)
        else:
            reader.TRUSTED_UIDS = {0}
        out = os.path.join(self.work, "out.tar")
        code, error = self.in_process(reader, "--root", root, "--out", out)
        self.assertEqual(code, 0, error)
        _, files, manifest = unpack(read_quiet(out))
        reasons = self.skipped(manifest)
        self.assertIn("a symbolic link owned by uid %d" % os.lstat(link).st_uid, reasons["/etc/bind/zones.d/extra.conf"])
        self.assertEqual(reasons["zone zone.example"], "named.conf does not declare it")
        self.assertEqual(len(json.loads(files["dns/bind/index.json"])), 3)

    def test_one_unreadable_zone_does_not_lose_the_rest(self):
        root = self.fresh("hosting-bind")
        with open(os.path.join(root, BIND, "example.org.zone"), "r+b") as handle:
            handle.truncate(16 * 1024 * 1024 + 1)
        append(os.path.join(root, BIND, "example.net.zone"), "; " + "x" * 65536 + "\n")
        os.remove(os.path.join(root, BIND, "example.com.zone"))
        files, manifest, _ = self.archive(root)
        index = {entry["zone"]: entry["file"] for entry in json.loads(files["dns/bind/index.json"])}
        self.assertEqual({z for z, f in index.items() if f}, {"zone.example", "xn--e1afmkfd.example"})
        reasons = self.skipped(manifest)
        self.assertIn("larger than", reasons["/var/cache/bind/example.org.zone"])
        self.assertIn("a line longer than", reasons["/var/cache/bind/example.net.zone"])
        self.assertIn("missing", reasons["/var/cache/bind/example.com.zone"])
        failed = self.run_reader(tempfile.mkdtemp(dir=self.work))
        self.assertEqual((failed.returncode, failed.stdout), (1, b""))
        self.assertIn(b"no settings", failed.stderr)

    def test_a_failed_part_is_absent_and_exits_with_3(self):
        root = self.fresh("hosting-pdns")
        files, manifest, result = self.archive(root, path=tempfile.mkdtemp(dir=self.work), code=3)
        self.assertEqual(manifest["parts"], ["users", "mail"])
        self.assertFalse([name for name in files if name.startswith("dns/") or name == "panel/domain.json"])
        self.assertNotIn("domain", manifest["schema"])
        self.assertIn("neither mysql nor mariadb", self.skipped(manifest)["part dns"])
        lines = result.stderr.decode().splitlines()
        self.assertTrue(lines[-2].startswith("read-mgr5: INCOMPLETE: the part dns"), lines)
        self.assertTrue(lines[-1].startswith("read-mgr5: archive sha256 "), lines)

    def test_too_long_and_damaged_texts_are_emptied_or_left_out_and_listed(self):
        root = self.fresh("hosting-bind")
        connection = sqlite3.connect(os.path.join(root, DB))
        connection.execute("UPDATE users SET fullname = ? WHERE name = 'admin'", ("x" * 5000,))
        connection.execute("UPDATE domain SET comment = CAST(X'41FF0042' AS TEXT) WHERE name = 'example.org'")
        connection.execute("INSERT INTO domain (id, name, users, dtype) VALUES (99, ?, 2, 'master')",
                           ("a" * 5000 + ".example",))
        connection.commit()
        connection.close()
        files, manifest, result = self.archive(root)
        users = {u["name"]: u for u in table(files, "panel/users.json")}
        domains = {d["id"]: d for d in table(files, "panel/domain.json")}
        self.assertIsNone(users["admin"]["fullname"])
        self.assertEqual(domains[1]["comment"], "A\ufffd\ufffdB")
        self.assertNotIn(99, domains)
        reasons = self.skipped(manifest)
        self.assertEqual(reasons["panel/users.json id %d" % users["admin"]["id"]],
                         "fullname is longer than 4096 bytes and left empty")
        self.assertEqual(reasons["panel/domain.json id 1"],
                         "comment held bytes that are not UTF-8 and U+0000, replaced with U+FFFD")
        self.assertEqual(reasons["panel/domain.json id 99"], "name is longer than 4096 bytes; the row is left out")
        self.assertNotIn(b"xxxxx", result.stderr)

    def test_zones_not_found_or_declared_twice_are_listed(self):
        root = self.fresh("hosting-bind")
        connection = sqlite3.connect(os.path.join(root, DB))
        connection.execute("INSERT INTO domain (id, name, users, dtype) VALUES (98, 'missing.example', 2, 'master')")
        connection.commit()
        connection.close()
        append(os.path.join(root, "etc", "bind", "named.conf.local"),
               'view "internal" { zone "example.net" { type master; file "internal.zone"; }; };\n'
               'view "external" { zone "zone.example" { type master; file "zone.example.zone"; }; };\n')
        files, manifest, _ = self.archive(root)
        index = {entry["zone"]: entry for entry in json.loads(files["dns/bind/index.json"])}
        self.assertEqual(files[index["example.net"]["file"]], read_quiet(os.path.join(root, BIND, "example.net.zone")))
        self.assertNotIn("zone.example", index)
        reasons = self.skipped(manifest)
        self.assertEqual(reasons["zone missing.example"], "named.conf does not declare it")
        self.assertIn("declared in external, no view", reasons["zone zone.example"])
        pdns = self.fresh("hosting-pdns")
        connection = sqlite3.connect(os.path.join(pdns, DB))
        connection.execute("INSERT INTO domain (id, name, users, dtype) VALUES (98, 'missing.example', 2, 'master')")
        connection.commit()
        connection.close()
        files, manifest, _ = self.archive(pdns)
        self.assertEqual(self.skipped(manifest)["zone missing.example"], "not in the PowerDNS database")

    def test_one_view_is_taken_whatever_its_name_and_of_several_only_a_public_one(self):
        reader = load_reader()
        session = reader.Session("/")
        internal = {"view": "internal", "name": "a.example"}
        external = {"view": "external", "name": "a.example"}
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertIs(reader.choose_declaration(session, "a.example", [internal], ["internal"]), internal)
            self.assertIsNone(reader.choose_declaration(session, "a.example", [internal], ["internal", "lan"]))
            self.assertIs(reader.choose_declaration(session, "a.example", [internal, external], ["internal", "external"]),
                          external)
            self.assertIsNone(reader.choose_declaration(session, "b.example", [{"view": None}] * 2, []))
        self.assertEqual(session.skipped, [{"path": "zone a.example", "reason": "declared in internal; with several "
                                            "views only one declaration in no view, external or public is taken"},
                                           {"path": "zone b.example", "reason": "declared 2 times in no view; none is "
                                            "taken"}])

    def test_a_local_connection_loosens_the_certificate_check_and_a_remote_one_does_not(self):
        reader = load_reader()
        cases = (({"socket": "/run/mysqld/mysqld.sock"}, True), ({"host": None}, True), ({"host": "localhost"}, True),
                 ({"host": "127.0.0.1"}, True), ({"host": "::1"}, True), ({"host": "192.0.2.30"}, False),
                 ({"host": "db.example"}, False))
        for number, (options, loose) in enumerate(cases):
            path = os.path.join(self.work, "client-%d.cnf" % number)
            reader.write_defaults(path, dict(options, user="u", password="p"))
            with open(path) as handle:
                lines = handle.read().splitlines()
            self.assertEqual("loose-ssl-verify-server-cert=0" in lines, loose, options)

    def test_mail_fails_only_when_mailboxes_have_no_dovecot_file(self):
        root = self.fresh("hosting-bind")
        os.remove(os.path.join(root, "etc", "dovecot", "dovecot.passwd"))
        files, manifest, result = self.archive(root, code=3)
        self.assertEqual(manifest["parts"], ["users", "dns"])
        self.assertFalse([name for name in files if name.startswith("mail/") or name == "panel/email.json"])
        self.assertIn("2 mailboxes and /etc/dovecot/dovecot.passwd is missing", self.skipped(manifest)["part mail"])
        self.assertIn(b"INCOMPLETE: the part mail", result.stderr)
        files, manifest, _ = self.archive(self.fresh("dns5"))
        self.assertEqual(manifest["parts"], ["users", "dns", "mail"])
        self.assertFalse([entry for entry in manifest["skipped"] if "dovecot" in entry["path"]])

    def test_a_bind_backend_of_the_packages_without_zones_is_ignored_beside_gmysql(self):
        root = self.fresh("hosting-pdns")
        append(os.path.join(root, "etc", "powerdns", "pdns.d", "bind.conf"),
               "# See https://doc.powerdns.com/authoritative/backends/bind.html\nlaunch+=bind\n\n"
               "# bind-config=\nbind-config=/etc/powerdns/named.conf\n"
               "bind-supermaster-config=/var/lib/powerdns/supermaster.conf\n"
               "bind-supermaster-destdir=/var/lib/powerdns/zones.slave.d\n")
        named = os.path.join(root, "etc", "powerdns", "named.conf")
        append(named, '# Debian default: supermaster created zones are written here:\n'
                      'include "/var/lib/powerdns/supermaster.conf";\n\n'
                      '# zone "example.net" {\n#   type slave;\n#   masters { 192.0.2.53; };\n# };\n')
        os.makedirs(os.path.join(root, "var", "lib", "powerdns"))
        append(os.path.join(root, "var", "lib", "powerdns", "supermaster.conf"), "")
        files, manifest, result = self.archive(root)
        self.assertIn(b"the bind backend of pdns.conf declares no zone and is not read", result.stderr)
        self.assertIn("dns/pdns/records.json", files)
        append(named, 'zone "example.com" { type master; file "/etc/powerdns/example.com.zone"; };\n')
        files, manifest, _ = self.archive(root, code=3)
        self.assertNotIn("dns", manifest["parts"])
        self.assertIn("launches gmysql, bind; the reader reads exactly one backend", self.skipped(manifest)["part dns"])

    def test_a_signal_after_the_archive_is_whole_keeps_it_and_says_so(self):
        reader, out, fired = load_reader(), os.path.join(self.work, "whole.tar"), []
        original = reader.say
        def say(text):
            if text.startswith("users:") and not fired:
                fired.append(text)
                raise reader.Interrupted(signal.SIGTERM)
            original(text)
        reader.say = say
        code, error = self.in_process(reader, "--root", self.fresh("hosting-bind"), "--out", out)
        self.assertEqual((code, len(fired)), (128 + signal.SIGTERM, 1), error)
        self.assertIn("the archive is complete, only the report after it was interrupted", error)
        names, _, manifest = unpack(read_quiet(out))
        self.assertEqual((names[-1], manifest["parts"]), (MANIFEST, ["users", "dns"]))
        self.assertEqual(self.private_dirs(), self.before)

    def test_a_partial_out_file_somebody_replaced_is_left_alone(self):
        root, marker = self.fresh("hosting-pdns"), os.path.join(self.work, "started")
        slow = tempfile.mkdtemp(dir=self.work)
        self.script(slow, "mysql", "#!/bin/sh\n: > %s\nexec /bin/sleep 60\n" % marker)
        out = os.path.join(self.work, "swapped.tar")
        child = self.start(root, slow, lambda: os.path.exists(marker), ["--out", out])
        os.rename(out, out + ".partial")
        append(out, "foreign")
        child.send_signal(signal.SIGTERM)
        error = child.communicate(timeout=30)[1]
        self.assertEqual(child.returncode, 128 + signal.SIGTERM, error.decode())
        self.assertIn(b"is no longer the partial archive; it is left alone", error)
        self.assertEqual(read_quiet(out), b"foreign")
        self.assertEqual(self.private_dirs(), self.before)

    def test_a_db_conf_without_dbname_is_passed_over_unless_it_is_chosen(self):
        root, conf = self.fresh("hosting-bind"), "/usr/local/mgr5/etc/panel.conf.d/db.conf"
        with open(os.path.join(root, conf.lstrip("/")), "w") as handle:
            handle.write("DBHost localhost\nDBUser panel\nDBPassword SECRET-unused\n")
        files, manifest, result = self.archive(root)
        self.assertIn(("%s names no DBName and is passed over" % conf).encode(), result.stderr)
        self.assertEqual(manifest["parts"], ["users", "dns", "mail"])
        result = self.run_reader(root, "--settings", conf)
        self.assertEqual(result.returncode, 1, result.stderr.decode())
        self.assertIn(b"no MySQL database name is configured", result.stderr)

    def test_a_failed_cleanup_turns_success_into_1(self):
        reader = load_reader()
        refused = OSError(errno.EBUSY, "Device or resource busy")
        with mock.patch.object(reader.shutil, "rmtree", mock.Mock(side_effect=refused)):
            code, error = self.in_process(reader, "--root", self.fresh("hosting-bind"), "--out",
                                          os.path.join(self.work, "kept.tar"))
        for left in self.private_dirs() - self.before:
            shutil.rmtree(left)
        self.assertEqual(code, 1, error)
        self.assertIn("removing the private directory", error)
        self.assertIn("Device or resource busy", error)

    def test_a_silent_mysql_is_given_up_after_the_idle_timeout(self):
        reader = load_reader()
        reader.IDLE_TIMEOUT = 1
        read, write = os.pipe()
        with open(read, "rb", buffering=0) as stream:
            started = time.time()
            with self.assertRaisesRegex(reader.ReaderError, "mysql sent nothing for 1 seconds"):
                reader.read_lines(stream, lambda line: None)
            self.assertLess(time.time() - started, 5)
        os.close(write)

    def test_an_answer_line_over_the_limit_is_refused(self):
        reader, taken = load_reader(), []
        reader.ANSWER_LINE_LIMIT = 1000
        for data, failure in ((b"a\n" + b"x" * 1000 + b"\n", None), (b"a\n" + b"x" * 1001, "a line longer than")):
            read, write = os.pipe()
            os.write(write, data)
            os.close(write)
            with open(read, "rb", buffering=0) as stream:
                if failure is None:
                    reader.read_lines(stream, taken.append)
                else:
                    with self.assertRaisesRegex(reader.ReaderError, failure):
                        reader.read_lines(stream, taken.append)
        self.assertEqual(taken, [b"a", b"x" * 1000, b"a"])

    def test_a_chain_of_links_longer_than_the_limit_is_refused(self):
        reader = load_reader()
        for count, failure in ((reader.LINK_LIMIT, None), (reader.LINK_LIMIT + 1, "more than 8 symbolic links")):
            root = tempfile.mkdtemp(dir=self.work)
            os.makedirs(os.path.join(root, "etc"))
            append(os.path.join(root, "etc", "target"), "found")
            for number in range(count):
                following = "link-%d" % (number + 1) if number + 1 < count else "target"
                os.symlink(following, os.path.join(root, "etc", "link-%d" % number))
            session = reader.Session(root)
            session.root_fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
            try:
                if failure is None:
                    self.assertEqual(session.read_config("/etc/link-0", ("/etc",)), "found")
                else:
                    with self.assertRaisesRegex(reader.Skip, failure):
                        session.read_config("/etc/link-0", ("/etc",))
            finally:
                os.close(session.root_fd)

    def test_the_backends_of_pdns_conf(self):
        reader = load_reader()
        cases = (
            ("launch=gmysql:second\ngmysql-second-dbname=zones\ngmysql-second-user=u\n",
             {"host": "", "port": "3306", "socket": "", "user": "u", "password": "", "database": "zones"}),
            ("launch=\ninclude-dir=/etc/powerdns/pdns.d\n", {"user": "powerdns", "database": "powerdns"}),
            ("launch=bind\nbind-config=/etc/powerdns/named.conf\n", "/etc/powerdns/named.conf"),
            ("launch=gsqlite3\ngsqlite3-database=/var/lib/pdns.db\n", "launches gsqlite3, which the reader"),
        )
        for text, expected in cases:
            root = tempfile.mkdtemp(dir=self.work)
            os.makedirs(os.path.join(root, "etc", "powerdns", "pdns.d"))
            append(os.path.join(root, "etc", "powerdns", "pdns.conf"), text)
            append(os.path.join(root, "etc", "powerdns", "pdns.d", "a.conf"), "launch+=gmysql\n")
            session = reader.Session(root)
            session.root_fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
            try:
                with contextlib.redirect_stderr(io.StringIO()):
                    kind, source = reader.dns_source(session, {"pdns": None})
            except reader.ReaderError as error:
                kind, source = "error", str(error)
            finally:
                os.close(session.root_fd)
            if kind == "pdns":
                self.assertEqual({key: source.options[key] for key in expected}, expected, text)
            else:
                self.assertIn(expected, source, text)

    def test_option_file_values_are_quoted(self):
        reader = load_reader()
        self.assertEqual(reader.option_value("password", ' a"b\'c\\d#e\n '), '" a\\"b\'c\\\\d#e\\n "')
        with self.assertRaises(reader.ReaderError):
            reader.option_value("password", "a\0b")

    def test_literal_quotes_and_refuses(self):
        reader = load_reader()
        self.assertEqual((reader.literal(42), reader.literal("o'neil.example")), ("42", "'o''neil.example'"))
        for value in ("a\\b", "a\nb", "a\0b"):
            with self.assertRaises(reader.ReaderError):
                reader.literal(value)

    def test_in_lists_are_batched(self):
        reader = load_reader()
        short = ["z%d.example" % i for i in range(2500)]
        long = ["%s%d.example" % ("a" * 200, i) for i in range(3000)]
        for values, batches in ((short, 3), (long, 3)):
            query = reader.Query("records", ["name"], ("domain_id", values, ("domains", "id", "name")), False)
            statements = reader.select_statements(query, 0)
            self.assertEqual(len(statements), batches)
            self.assertTrue(all(len(s.encode()) <= 256 * 1024 and s.count("'") <= 2000 for s in statements))
            self.assertIn("FROM `records` JOIN `domains` ON `domains`.`id` = `records`.`domain_id` WHERE "
                          "`domains`.`name` IN ('", statements[0])

    def test_named_conf_options_types_and_master_lists(self):
        reader = load_reader()
        text = ('options { managed-keys-directory "/var/lib/keys"; directory "/var/named"; };\n'
                'masters upstream port 5300 { 192.0.2.1; 192.0.2.2 key "k"; };\n'
                'zone "a.example" { type MASTER; file "a.zone"; };\n'
                'zone "b.example" { type slave; masters { upstream; 198.51.100.1; }; };\n'
                'zone "c.example" { type slave; primaries { nowhere; }; };\n')
        zones, lists, directory, views = reader.named_declarations(reader.statements(reader.TOKENS.findall(text)))
        self.assertEqual(views, [])
        self.assertEqual(directory, "/var/named")
        self.assertEqual(zones["a.example"][0]["type"], "master")
        self.assertEqual(reader.resolve_masters(zones["b.example"][0]["masters"], lists),
                         (["192.0.2.1", "192.0.2.2", "198.51.100.1"], None))
        self.assertEqual(reader.resolve_masters(zones["c.example"][0]["masters"], lists), (None, "nowhere"))

    def test_the_script_uses_nothing_newer_than_python_3_6(self):
        source = read_quiet(READER).decode("utf-8")
        newer = {"dataclasses", "contextvars", "graphlib", "zoneinfo", "tomllib", "importlib.resources",
                 "importlib.metadata"}
        for node in ast.walk(ast.parse(source)):
            self.assertNotEqual(type(node).__name__, "NamedExpr")
            if isinstance(node, ast.arguments):
                self.assertEqual(getattr(node, "posonlyargs", []), [])
            if isinstance(node, ast.Import):
                self.assertFalse({alias.name for alias in node.names} & newer)
                self.assertNotIn("sqlite3", {alias.name for alias in node.names})
            if isinstance(node, ast.ImportFrom):
                self.assertNotIn(node.module, newer)
                self.assertFalse(node.module == "__future__" and "annotations" in [a.name for a in node.names])
            if isinstance(node, ast.Call):
                self.assertFalse({k.arg for k in node.keywords} & {"capture_output", "text"})
        self.assertNotIn("__file__", source)


if __name__ == "__main__":
    unittest.main()
