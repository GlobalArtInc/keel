"""Read the settings, DNS zones and mail password hashes of another panel into one tar archive.

Run it as root on the source; the archive goes to stdout or to --out FILE, messages to stderr:

    ssh root@old 'python3 - --parts dns,mail' < read-mgr5.py > old.tar

It reads the settings (the sqlite database in /usr/local/mgr5/etc, copied with its -wal file twice into a
private 0700 directory under /dev/shm, or $TMPDIR when /dev/shm lacks the room, and opened only there; or
the MySQL database of the panel's db.conf or of the DNS panel 6 configuration under /opt), of them only the
columns of PANEL_TABLES; the zones the settings list, from the PowerDNS database pdns.conf launches (only a
count of cryptokeys and domainmetadata; a bind backend beside it that declares no zone is ignored) or from
named.conf and each zone file as raw bytes; with --parts mail the address and hash of
/etc/dovecot/dovecot.passwd.

It reads no password of the panel, a mailbox or a database, no DNSSEC key, no other column and no sqlite
-shm file. It runs only mysql or mariadb from the PATH of CHILD_ENV, with the credentials in a 0600 option
file and one read-only transaction. It never calls the panel and writes nothing below the panel's directory.
Every file is opened by walking its path from the root by descriptor; a symbolic link is followed only when
root owns it; hard links and special files are skipped. The private directory and a partial --out file are
removed on exit, error and signal; a kill -9 leaves the private directory /dev/shm/keel-import-* or
$TMPDIR/keel-import-* (0700, root) behind: delete it.

Rules of this file: Python 3.6 and the standard library only; no comments, this text explains it; every
refusal names its reason; whatever is left out is listed in the manifest's skipped; stderr shows nothing of
the server's data but counts, ids, zone names and the archive's sha256.

--root DIR reads a mounted copy of the source's /. Exit codes: 0 every requested part is in the archive; 3 a
part failed, it is absent from the archive and from the manifest's parts, and the line before the sha256
says INCOMPLETE; 1 failed, there is no archive; 2 usage or a part not supported yet; 128 + N stopped by
signal N, there is no archive unless the message says it is complete.
"""

import argparse, base64, binascii, collections, contextlib, errno, fnmatch, functools, hashlib, importlib
import io, ipaddress, json, math, os, re, selectors, shutil, signal, stat, subprocess, sys, tarfile
import tempfile, time, traceback

READER, FORMAT, MANIFEST = "1", "keel-import-mgr5", "keel-import/manifest.json"
PANEL_DIR = "/usr/local/mgr5"
PARTS = ("users", "dns", "mail")
LATER = ("web", "db", "ftp", "certs", "cron", "all")
MIB = 1 << 20
ZONE_LIMIT, LINE_LIMIT, FILE_LIMIT, SETTINGS_LIMIT = 16 * MIB, 64 * 1024, 64 * MIB, 512 * MIB
MEMBER_LIMIT, METADATA_LIMIT, MEMBER_COUNT, TEXT_LIMIT, ROW_LIMIT = 64 * MIB, 256 * MIB, 200000, 4096, 500000
BATCH_VALUES, BATCH_BYTES = 1000, 255 * 1024
TRIES, PAUSE, IDLE_TIMEOUT, LINK_LIMIT, INCLUDE_DEPTH = 5, 1.0, 300, 8, 4
ANSWER_LINE_LIMIT = 64 * MIB
NOATIME = getattr(os, "O_NOATIME", 0)
TRUSTED_UIDS = {0, os.geteuid()}
PRIVATE_PREFIX = "keel-import-"
SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
PROGRAMS = ("mysql", "mariadb")
CHILD_ENV = {"PATH": "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C",
             "MYSQL_HISTFILE": "/dev/null"}
MYSQL_ERRORS = {1045: "the server refused the configured user and password",
                1049: "the configured database does not exist",
                2002: "no server answers on the local socket",
                2003: "no server answers on the configured host and port",
                2026: "the TLS connection to the server failed"}
INT_TYPES = ("tinyint", "smallint", "mediumint", "int", "integer", "bigint")
SQLITE_MAGIC = b"SQLite format 3\x00"
DOVECOT = ("/etc/dovecot/dovecot.passwd", "/etc/dovecot/dovecot-passwd")
NAMED = ("/etc/bind/named.conf", "/etc/named.conf")
PDNS_CONF = ("/etc/powerdns/pdns.conf", "/etc/pdns/pdns.conf")
SSH_KEY = "/etc/ssh/ssh_host_ed25519_key.pub"
PUBLIC_VIEWS = ("external", "public")
LOCAL_HOSTS = ("localhost", "127.0.0.1", "::1")
MASTER_LISTS = ("masters", "primaries")
GMYSQL_DEFAULTS = (("host", ""), ("port", "3306"), ("socket", ""), ("user", "powerdns"), ("password", ""),
                   ("dbname", "powerdns"))
PANEL_TABLES = (
    ("users", "users", "id name active? level? home? fullname? uid? gid? shell? parent? owner?"),
    ("users", "userprops", "users name value?"),
    ("dns", "domain", "id name name_idn? users? dtype? comment?"),
    ("dns", "core_dnssec_domain", "name"),
    ("dns", "core_slaveserver", "name"),
    ("mail", "emaildomain", "id name name_idn? defaction? redirval? active? users?"),
    ("mail", "email", "id name domain maxsize? path? active?"),
    ("mail", "email_alias", "name email"),
    ("mail", "email_forward", "name email"),
    ("mail", "email_responder", "email"),
)
PDNS_TABLES = (("domains", "id name type? master?"),
               ("records", "domain_id name type content ttl? prio? disabled?"))
FILTERS = {"userprops": ("name", ["email"], None)}
COUNTED = ("email_responder",)
QUIET_MEMBERS = ("panel/domain.json", "dns/pdns/domains.json", "dns/pdns/records.json")
KEY_VALUE = re.compile(r"^\s*([A-Za-z][\w-]*)(\s*\+=\s*|\s*=\s*|\s+)(.*?)\s*$")
QUERYABLE = re.compile(r"\A[^\\\x00-\x1f\x7f]*\Z")
ESCAPE = re.compile(rb"\\(.)", re.S)
ESCAPES = {b"0": b"\0", b"t": b"\t", b"n": b"\n", b"\\": b"\\"}
MYSQL_ERROR = re.compile(rb"ERROR (\d+) \(([0-9A-Z]{5})\)")
VERSION = re.compile(rb"^(\d+)\.(\d+)")
GMYSQL = re.compile(r"\Agmysql(:[\w-]+)?\Z")
COMMENTS = re.compile(r'"(?:[^"\\]|\\.)*"|/\*.*?\*/|//[^\n]*|#[^\n]*', re.S)
TOKENS = re.compile(r'"(?:[^"\\]|\\.)*"|[{};]|[^\s{};"]+')
READ_ONLY = "SET SESSION TRANSACTION /*!50605 READ ONLY, */ ISOLATION LEVEL REPEATABLE READ"
SIGNED = ("domain_id", "cryptokeys", "domainmetadata")
Query = collections.namedtuple("Query", "table columns where count")

class ReaderError(Exception):
    pass

class Skip(Exception):
    pass

class Missing(Skip):
    pass

class Interrupted(BaseException):
    pass

def say(text):
    print("read-mgr5: " + text, file=sys.stderr, flush=True)

def shown(text):
    visible = []
    for character in str(text):
        if character.isprintable() and character != "\\":
            visible.append(character)
        else:
            visible.append(character.encode("unicode_escape").decode("ascii"))
    return "".join(visible)

def components(path):
    return [part for part in path.split("/") if part not in ("", ".")]

def under(path, prefixes):
    return any(path == prefix or path.startswith(prefix.rstrip("/") + "/") for prefix in prefixes)

def why(error):
    return error.strerror or type(error).__name__

def decoded(raw):
    problems = []
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        text = raw.decode("utf-8", "replace")
        problems.append("bytes that are not UTF-8")
    if "\0" in text:
        text = text.replace("\0", "\ufffd")
        problems.append("U+0000")
    return text, " and ".join(problems) or None

def unquote(word):
    if len(word) >= 2 and word[0] == word[-1] == '"':
        return word[1:-1]
    return word

def json_bytes(value):
    text = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"), allow_nan=False)
    return text.encode("utf-8", "replace")

def write_all(fd, data):
    view = memoryview(data)
    while len(view):
        view = view[os.write(fd, view):]

def open_quiet(name, flags, directory):
    try:
        return os.open(name, flags | NOATIME | os.O_CLOEXEC, dir_fd=directory)
    except OSError as error:
        if NOATIME and error.errno == errno.EPERM:
            return os.open(name, flags | os.O_CLOEXEC, dir_fd=directory)
        raise

def create_private(path):
    return os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)

def write_new(path, data):
    fd = create_private(path)
    try:
        write_all(fd, data)
    finally:
        os.close(fd)

def refuse_kind(info, limit):
    if stat.S_ISLNK(info.st_mode):
        raise Skip("a symbolic link")
    if not stat.S_ISREG(info.st_mode):
        raise Skip("not a regular file")
    if info.st_nlink > 1:
        raise Skip("a hard link")
    if info.st_size > limit:
        raise Skip("larger than %d bytes" % limit)

@contextlib.contextmanager
def source_errors():
    try:
        yield
    except FileNotFoundError:
        raise Missing("missing")
    except OSError as error:
        raise Skip("unreadable: %s" % why(error))

@contextlib.contextmanager
def signals_blocked():
    mask = signal.pthread_sigmask(signal.SIG_BLOCK, SIGNALS)
    try:
        yield
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, mask)

class Session:
    def __init__(self, root):
        self.root, self.root_fd, self.private, self.serial = root, None, None, 0
        self.output, self.archive, self.finished, self.clean = None, None, False, True
        self.skipped, self.connections, self.sqlite = [], [], {}
    def locate(self, path, follow_last):
        directories, names, pending, links = [os.dup(self.root_fd)], [], components(path), 0
        try:
            while pending:
                part = pending.pop(0)
                if part == "..":
                    if len(directories) > 1:
                        os.close(directories.pop())
                        names.pop()
                    continue
                info = os.stat(part, dir_fd=directories[-1], follow_symlinks=False)
                if stat.S_ISLNK(info.st_mode) and (pending or follow_last):
                    links += 1
                    if info.st_uid not in TRUSTED_UIDS:
                        raise Skip("a symbolic link owned by uid %d" % info.st_uid)
                    if links > LINK_LIMIT:
                        raise Skip("more than %d symbolic links" % LINK_LIMIT)
                    target = os.readlink(part, dir_fd=directories[-1])
                    if target.startswith("/"):
                        while len(directories) > 1:
                            os.close(directories.pop())
                        names = []
                    pending = components(target) + pending
                elif not pending:
                    return directories.pop(), part, info, "/" + "/".join(names + [part])
                elif not stat.S_ISDIR(info.st_mode):
                    raise Missing("missing")
                else:
                    directories.append(self.open_directory(directories[-1], part, info))
                    names.append(part)
            parent = directories.pop()
            return parent, ".", os.fstat(parent), "/" + "/".join(names)
        finally:
            for fd in directories:
                os.close(fd)
    def open_directory(self, parent, name, info):
        fd = open_quiet(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, parent)
        seen = os.fstat(fd)
        if (seen.st_dev, seen.st_ino) != (info.st_dev, info.st_ino):
            os.close(fd)
            raise Skip("replaced while it was opened")
        return fd
    def open_file(self, path, limit, allowed=None):
        with source_errors():
            parent, name, info, resolved = self.locate(path, allowed is not None)
            try:
                if allowed is not None and not under(resolved, allowed):
                    raise Skip("outside %s" % " and ".join(allowed))
                refuse_kind(info, limit)
                fd = open_quiet(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, parent)
            finally:
                os.close(parent)
            try:
                seen = os.fstat(fd)
                if (seen.st_dev, seen.st_ino) != (info.st_dev, info.st_ino):
                    raise Skip("replaced while it was opened")
                refuse_kind(seen, limit)
            except BaseException:
                os.close(fd)
                raise
            return fd
    def stream(self, path, limit, write, allowed=None):
        fd, digest, size = self.open_file(path, limit, allowed), hashlib.sha256(), 0
        try:
            with source_errors():
                chunk = os.read(fd, MIB)
                while chunk:
                    size += len(chunk)
                    if size > limit:
                        raise Skip("larger than %d bytes" % limit)
                    digest.update(chunk)
                    write(chunk)
                    chunk = os.read(fd, MIB)
            return digest.hexdigest()
        finally:
            os.close(fd)
    def read_data(self, path, limit, allowed=None):
        chunks = []
        self.stream(path, limit, chunks.append, allowed)
        return b"".join(chunks)
    def read_config(self, path, allowed):
        return self.read_data(path, FILE_LIMIT, allowed).decode("utf-8", "surrogateescape")
    def probe(self, path, limit):
        fd = self.open_file(path, limit)
        try:
            with source_errors():
                return os.pread(fd, len(SQLITE_MAGIC), 0), os.fstat(fd).st_size
        finally:
            os.close(fd)
    def exists(self, path):
        try:
            with source_errors():
                os.close(self.locate(path, False)[0])
        except Missing:
            return False
        return True
    def list_dir(self, path):
        try:
            with source_errors():
                parent, name, info, _ = self.locate(path, True)
        except Missing:
            return []
        with source_errors():
            try:
                if not stat.S_ISDIR(info.st_mode):
                    return []
                fd = self.open_directory(parent, name, info)
            finally:
                os.close(parent)
            try:
                return sorted(os.listdir(fd))
            finally:
                os.close(fd)
    def glob(self, pattern):
        found = ["/"]
        for part in components(pattern):
            expanded = []
            for base in found:
                names = [part]
                if "*" in part:
                    names = [name for name in self.list_dir(base) if fnmatch.fnmatchcase(name, part)]
                expanded.extend(base.rstrip("/") + "/" + name for name in names)
            found = expanded
        return [path for path in found if self.exists(path)]
    def private_name(self, stem, need=0):
        if self.private is None:
            base = None
            if os.path.isdir("/dev/shm") and os.access("/dev/shm", os.W_OK):
                space = os.statvfs("/dev/shm")
                if space.f_bavail * space.f_frsize >= need + MIB:
                    base = "/dev/shm"
            with signals_blocked():
                self.private = tempfile.mkdtemp(prefix=PRIVATE_PREFIX, dir=base)
        self.serial += 1
        return os.path.join(self.private, "%s-%d" % (stem, self.serial))
    def skip(self, path, reason, quiet=None):
        self.skipped.append({"path": path[:1024], "reason": reason[:1024]})
        say("skipped %s: %s" % (shown(quiet or path)[:300], shown(reason)[:300]))
    def close(self):
        with signals_blocked():
            try:
                try:
                    for connection in self.connections:
                        connection.close()
                finally:
                    self.close_output()
            finally:
                self.remove_private()
    def close_output(self):
        if self.archive is not None:
            self.archive.aborted = not self.finished
        if self.output is None:
            return
        try:
            os.close(self.output["fd"])
        except OSError as error:
            say("closing the archive failed: %s" % why(error))
            self.clean, self.finished = False, False
        if self.finished:
            return
        path = self.output["path"]
        try:
            seen = os.lstat(path)
            if (seen.st_dev, seen.st_ino) == (self.output["dev"], self.output["ino"]):
                os.unlink(path)
            else:
                say("%s is no longer the partial archive; it is left alone" % shown(path))
                self.clean = False
        except OSError as error:
            say("removing the partial archive %s failed: %s" % (shown(path), why(error)))
            self.clean = False
    def remove_private(self):
        if self.private is None:
            return
        try:
            shutil.rmtree(self.private)
        except OSError as error:
            say("removing the private directory %s failed: %s" % (self.private, why(error)))
            self.clean = False

def write_private(fd, target, chunk):
    try:
        write_all(fd, chunk)
    except OSError as error:
        if error.errno == errno.ENOSPC:
            raise ReaderError("no space left for the private copy %s" % target)
        raise ReaderError("writing the private copy %s failed: %s" % (target, why(error)))

def read_pair(session, path, copy=None):
    digests = []
    for suffix in ("", "-wal"):
        if suffix and not session.exists(path + suffix):
            digests.append("absent")
        elif copy is None:
            digests.append(session.stream(path + suffix, SETTINGS_LIMIT, len))
        else:
            fd = create_private(copy + suffix)
            try:
                write = functools.partial(write_private, fd, copy + suffix)
                digests.append(session.stream(path + suffix, SETTINGS_LIMIT, write))
            finally:
                os.close(fd)
    return digests

def remove_copy(copy):
    for suffix in ("", "-wal", "-shm", "-journal"):
        if os.path.lexists(copy + suffix):
            os.unlink(copy + suffix)

def snapshot(session, path, size):
    if session.exists(path + "-wal"):
        size += session.probe(path + "-wal", SETTINGS_LIMIT)[1]
    copy = session.private_name("settings", size) + ".db"
    for attempt in range(TRIES):
        remove_copy(copy)
        if read_pair(session, path, copy) == read_pair(session, path):
            return copy
        time.sleep(PAUSE)
    remove_copy(copy)
    raise ReaderError("%s changed during %d reads; run again when the panel is idle" % (shown(path), TRIES))

def ident(name):
    return "`%s`" % name.replace("`", "``")

def table_name(name):
    return ".".join(ident(part) for part in name.split("."))

def literal(value):
    if isinstance(value, int):
        return str(int(value))
    if not QUERYABLE.match(value):
        raise ReaderError("a value with a control character or a backslash cannot be queried")
    return "'%s'" % value.replace("'", "''")

def batches(literals):
    batch, size = [], 0
    for item in literals:
        if batch and (len(batch) == BATCH_VALUES or size + len(item.encode("utf-8")) > BATCH_BYTES):
            yield batch
            batch, size = [], 0
        batch.append(item)
        size += len(item.encode("utf-8")) + 2
    if batch:
        yield batch

def select_statements(query, tag):
    source = table_name(query.table)
    items = [] if tag is None else [str(tag)]
    for column in query.columns:
        reference = "%s.%s" % (source, ident(column))
        items.append(reference)
        if tag is not None:
            items.append("ISNULL(%s)" % reference)
    head = "SELECT %s FROM %s" % (", ".join(items + ["COUNT(*)"] * query.count), source)
    tail = " LIMIT %d" % (ROW_LIMIT + 1)
    if query.count:
        tail = " GROUP BY %s.%s%s" % (source, ident(query.columns[0]), tail)
    if query.where is None:
        return [head + tail]
    column, values, through = query.where
    condition = "%s.%s" % (source, ident(column))
    if through is not None:
        joined = table_name(through[0])
        head += " JOIN %s ON %s.%s = %s" % (joined, joined, ident(through[1]), condition)
        condition = "%s.%s" % (joined, ident(through[2]))
    statements = []
    for batch in batches([literal(value) for value in values]):
        statements.append("%s WHERE %s IN (%s)%s" % (head, condition, ", ".join(batch), tail))
    return statements

def too_many_rows(table):
    return "the table %s holds more than %d rows, the target's limit per table" % (shown(table), ROW_LIMIT)

class Sqlite:
    def __init__(self, session, copy):
        self.module, self.session, self.copy = importlib.import_module("sqlite3"), session, copy
        try:
            self.conn = self.module.connect(copy, isolation_level=None)
        except self.module.Error as error:
            raise Skip("the copy cannot be opened as sqlite: %s" % type(error).__name__)
        session.connections.append(self.conn)
        self.conn.text_factory = bytes
        self.rows("PRAGMA query_only = 1")
    def rows(self, sql):
        try:
            return [list(row) for row in self.conn.execute(sql).fetchall()]
        except self.module.Error as error:
            raise Skip("the sqlite database refused a query: %s" % type(error).__name__)
    def tables(self):
        found = {}
        for row in self.rows("SELECT name FROM sqlite_master WHERE type = 'table'"):
            name = decoded(row[0])[0]
            info = self.rows("PRAGMA table_info(%s)" % ident(name))
            found[name] = [decoded(column[1])[0] for column in info]
        return found
    def fetch(self, queries):
        results = []
        for query in queries:
            rows = []
            for statement in select_statements(query, None):
                rows.extend(self.rows(statement))
                if len(rows) > ROW_LIMIT:
                    raise ReaderError(too_many_rows(query.table))
            results.append(rows)
        return results
    def discard(self):
        self.conn.close()
        self.session.connections.remove(self.conn)
        remove_copy(self.copy)

def open_sqlite(session, path):
    if path not in session.sqlite:
        magic, size = session.probe(path, SETTINGS_LIMIT)
        if magic != SQLITE_MAGIC:
            raise Skip("not a sqlite database")
        session.sqlite[path] = Sqlite(session, snapshot(session, path, size))
    return session.sqlite[path]

def option_value(key, value):
    if "\0" in value:
        raise ReaderError("the configured MySQL %s holds U+0000, which an option file cannot carry" % key)
    escaped = value.replace("\\", "\\\\")
    for character, escape in (('"', '\\"'), ("\n", "\\n"), ("\r", "\\r"), ("\t", "\\t"), ("\b", "\\b")):
        escaped = escaped.replace(character, escape)
    return '"%s"' % escaped

def write_defaults(path, options):
    lines = ["[client]"]
    for key in ("host", "port", "socket", "user", "password"):
        if options.get(key):
            lines.append("%s=%s" % (key, option_value(key, options[key])))
    if options.get("socket") or (options.get("host") or "localhost") in LOCAL_HOSTS:
        lines.append("loose-ssl-verify-server-cert=0")
    write_new(path, ("\n".join(lines) + "\n").encode("utf-8", "surrogateescape"))

def find_client():
    for name in PROGRAMS:
        found = shutil.which(name, path=CHILD_ENV["PATH"])
        if found is not None:
            return found
    raise ReaderError("neither mysql nor mariadb is in %s" % CHILD_ENV["PATH"])

def client_failure(name, code, answer):
    found = MYSQL_ERROR.search(answer)
    if found is None:
        return "%s failed with exit code %d and no error number" % (name, code)
    number = int(found.group(1))
    text = "%s failed with error %d (%s)" % (name, number, found.group(2).decode("ascii"))
    if number in MYSQL_ERRORS:
        text += ": " + MYSQL_ERRORS[number]
    return text

def read_lines(stream, take_line):
    selector, pending = selectors.DefaultSelector(), bytearray()
    selector.register(stream, selectors.EVENT_READ)
    try:
        while True:
            if not selector.select(IDLE_TIMEOUT):
                raise ReaderError("mysql sent nothing for %d seconds" % IDLE_TIMEOUT)
            chunk = os.read(stream.fileno(), 1 << 16)
            if not chunk:
                break
            pending += chunk
            if b"\n" in chunk:
                lines = pending.split(b"\n")
                pending = lines.pop()
                for line in lines:
                    take_line(bytes(line))
            if len(pending) > ANSWER_LINE_LIMIT:
                raise ReaderError("mysql sent a line longer than %d MiB" % (ANSWER_LINE_LIMIT // MIB))
    finally:
        selector.close()
    if pending:
        raise ReaderError("the answer of mysql ended inside a line")

def execute(session, program, arguments, script, take_line):
    name = os.path.basename(program)
    if name not in PROGRAMS:
        raise ReaderError("refusing to run %s" % shown(name))
    script_path, errors_path = session.private_name("script"), session.private_name("errors")
    write_new(script_path, script)
    errors = create_private(errors_path)
    try:
        with open(script_path, "rb") as script_file:
            child = subprocess.Popen([program] + arguments, stdin=script_file, stdout=subprocess.PIPE,
                                     stderr=errors, env=dict(CHILD_ENV), cwd=session.private, close_fds=True)
        try:
            read_lines(child.stdout, take_line)
        finally:
            if child.poll() is None:
                child.kill()
            child.wait()
            child.stdout.close()
        with open(errors_path, "rb") as handle:
            answer = handle.read(65536)
    finally:
        os.close(errors)
        os.unlink(script_path)
        os.unlink(errors_path)
    if child.returncode != 0:
        raise ReaderError(client_failure(name, child.returncode, answer))

def unescape(match):
    return ESCAPES.get(match.group(1), match.group(0))

def integer(raw):
    try:
        return int(raw)
    except ValueError:
        raise ReaderError("mysql answered a number the reader cannot read")

class Mysql:
    def __init__(self, session, options):
        if not options.get("database"):
            raise ReaderError("no MySQL database name is configured")
        self.session, self.options, self.types, self.checked = session, options, {}, False
    def check_version(self):
        lines = []
        self.run(b"SELECT VERSION();\n", lines.append)
        found = VERSION.match(lines[0]) if len(lines) == 1 else None
        if found is None:
            raise ReaderError("the MySQL server did not tell its version")
        version = (int(found.group(1)), int(found.group(2)))
        if version < (5, 5):
            raise ReaderError("the MySQL server is version %d.%d; the reader needs 5.5 or later" % version)
        self.checked = True
    def tables(self):
        if not self.checked:
            self.check_version()
        where = ("TABLE_SCHEMA", [self.options["database"]], None)
        query = Query("information_schema.COLUMNS", ["TABLE_NAME", "COLUMN_NAME", "DATA_TYPE"], where, False)
        found = {}
        for row in self.query([query], False)[0]:
            table, column, kind = [decoded(value)[0] for value in row]
            found.setdefault(table, []).append(column)
            self.types[(table, column)] = kind.lower()
        return found
    def fetch(self, queries):
        return self.query(queries, True)
    def query(self, queries, consistent):
        statements = ["USE %s" % ident(self.options["database"])]
        if consistent:
            statements.append(READ_ONLY)
            statements.append("START TRANSACTION WITH CONSISTENT SNAPSHOT")
        for tag, query in enumerate(queries):
            statements.extend(select_statements(query, tag))
        if consistent:
            statements.append("COMMIT")
        results = [[] for query in queries]
        script = "".join(statement + ";\n" for statement in statements).encode("utf-8", "surrogateescape")
        self.run(script, functools.partial(self.take_line, queries, results))
        return results
    def take_line(self, queries, results, line):
        fields = [ESCAPE.sub(unescape, raw) for raw in line.split(b"\t")]
        tag = int(fields[0]) if fields[0].isdigit() else -1
        width = 1 + 2 * len(queries[tag].columns) + queries[tag].count if 0 <= tag < len(queries) else -1
        if len(fields) != width:
            raise ReaderError("mysql answered a line the reader did not ask for")
        query, row = queries[tag], []
        for index, column in enumerate(query.columns):
            value, null = fields[1 + 2 * index], fields[2 + 2 * index]
            if null == b"1":
                row.append(None)
            elif self.types.get((query.table, column)) in INT_TYPES:
                row.append(integer(value))
            else:
                row.append(value)
        if query.count:
            row.append(integer(fields[-1]))
        results[tag].append(row)
        if len(results[tag]) > ROW_LIMIT:
            raise ReaderError(too_many_rows(query.table))
    def run(self, script, take_line):
        defaults = self.session.private_name("client") + ".cnf"
        write_defaults(defaults, self.options)
        arguments = ["--defaults-extra-file=" + defaults, "--local-infile=0", "--batch",
                     "--skip-column-names", "--default-character-set=binary"]
        try:
            execute(self.session, find_client(), arguments, script, take_line)
        finally:
            os.unlink(defaults)

def parse_keys(text, found=None):
    found = {} if found is None else found
    for line in text.split("\n"):
        match = KEY_VALUE.match(line)
        if match is None or line.lstrip().startswith("#"):
            continue
        key, operator, value = match.groups()
        if "+" in operator and key in found:
            value = found[key] + "," + value
        found[key] = value
    return found

def mysql_options(keys, prefix, database):
    return {"host": keys.get(prefix + "Host"), "user": keys.get(prefix + "User"),
            "password": keys.get(prefix + "Password"), "database": database}

def holds_settings(session, path):
    try:
        if path.endswith(".db"):
            database = open_sqlite(session, path)
            if {"users", "domain"} <= set(database.tables()):
                return True
            database.discard()
            del session.sqlite[path]
            return False
        return re.search(rb"^\s*PdnsDBHost\b", session.read_data(path, FILE_LIMIT), re.M) is not None
    except Skip as reason:
        session.skip(path, str(reason))
        return False

def names_database(session, path):
    try:
        keys = parse_keys(session.read_data(path, FILE_LIMIT).decode("utf-8", "surrogateescape"))
    except Skip as reason:
        raise ReaderError("%s: %s" % (shown(path), reason))
    if keys.get("DBName"):
        return True
    say("%s names no DBName and is passed over" % shown(path))
    return False

def open_settings(session, chosen):
    found = [chosen]
    if not chosen:
        found = [path for path in session.glob(PANEL_DIR + "/etc/*.conf.d/db.conf")
                 if names_database(session, path)]
        if not found:
            found = [path for path in session.glob(PANEL_DIR + "/etc/*.db") if holds_settings(session, path)]
        found += [path for path in session.glob("/opt/*/*/etc/*.conf") if holds_settings(session, path)]
    if len(found) != 1:
        if found:
            listed = ", ".join(map(shown, found))
            raise ReaderError("several settings match; choose one with --settings: " + listed)
        raise ReaderError("no settings of the other panel were found")
    path = found[0]
    settings = {"path": path, "home": PANEL_DIR, "flavour": None, "pdns": None}
    try:
        if path.endswith(".db"):
            return dict(settings, db=open_sqlite(session, path))
        keys = parse_keys(session.read_data(path, FILE_LIMIT).decode("utf-8", "surrogateescape"))
    except Skip as reason:
        raise ReaderError("%s: %s" % (shown(path), reason))
    settings["db"] = Mysql(session, mysql_options(keys, "DB", keys.get("DBName")))
    if "PdnsDBHost" not in keys:
        return settings
    if keys.get("DBType", "").lower() != "mysql":
        raise ReaderError("%s names no DBType mysql, the only kind this reader supports" % shown(path))
    settings.update(flavour="dns", home=os.path.dirname(os.path.dirname(path)),
                    pdns=mysql_options(keys, "PdnsDB", keys.get("DefViewName")))
    return settings

def column_spec(spec):
    names = spec.split()
    return [name.rstrip("?") for name in names], {name[:-1] for name in names if name.endswith("?")}

def clean_row(session, member, columns, optional, row):
    values, notes, dropped = [], [], None
    for column, value in zip(columns, row):
        problem = None
        if isinstance(value, bytes):
            value, problem = decoded(value)
        elif isinstance(value, float) and not math.isfinite(value):
            value = repr(value)
        if problem is not None:
            notes.append("%s held %s, replaced with U+FFFD" % (column, problem))
        if isinstance(value, str) and len(value.encode("utf-8")) > TEXT_LIMIT:
            if column in optional:
                notes.append("%s is longer than %d bytes and left empty" % (column, TEXT_LIMIT))
                value = None
            else:
                dropped = "%s is longer than %d bytes; the row is left out" % (column, TEXT_LIMIT)
        values.append(value)
    if dropped is not None:
        notes.append(dropped)
    label, quiet = member, "%s (a row the manifest names)" % member
    for key in reversed(("id", "name", "domain_id", "users", "email")):
        value = values[columns.index(key)] if key in columns else None
        if value is not None and len(str(value)) < 200:
            label = "%s %s %s" % (member, key, value)
            if key == "id" or member in QUIET_MEMBERS:
                quiet = label
    kind = values[columns.index("type")] if "type" in columns else None
    if isinstance(kind, str) and len(kind) < 200:
        label = "%s type %s" % (label, kind)
    for note in notes:
        session.skip(label, note, quiet)
    return None if dropped is not None else values

def clean_table(session, member, columns, optional, rows):
    if len(rows) > ROW_LIMIT:
        raise ReaderError(too_many_rows(member))
    kept = []
    for row in rows:
        values = clean_row(session, member, columns, optional, row)
        if values is not None:
            kept.append(values)
    return {"columns": columns, "rows": kept}

class Part:
    def __init__(self, name):
        self.name, self.members, self.schema, self.counts, self.zone_files = name, [], {}, {}, 0
    def add_json(self, member, value):
        data = json_bytes(value)
        if len(data) > MEMBER_LIMIT:
            raise ReaderError("%s would exceed the target's %d MiB a member" % (member, MEMBER_LIMIT // MIB))
        self.members.append((member, data))
    def add_table(self, table, member, value):
        self.schema[table], self.counts[table] = value["columns"], len(value["rows"])
        self.add_json(member, value)

def read_panel(session, database, parts):
    tables, queries, owners, panel = database.tables(), [], [], {}
    for part, table, spec in PANEL_TABLES:
        allowed, optional = column_spec(spec)
        columns = [column for column in allowed if column in tables.get(table, ())]
        if part in parts and columns and (table not in FILTERS or FILTERS[table][0] in tables[table]):
            queries.append(Query(table, columns, FILTERS.get(table), table in COUNTED))
            owners.append((part, optional))
    for (part, optional), query, rows in zip(owners, queries, database.fetch(queries)):
        columns, member = query.columns + ["count"] * query.count, "panel/%s.json" % query.table
        panel[query.table] = (part, clean_table(session, member, columns, optional, rows))
    return tables, panel

def panel_part(name, panel):
    part = Part(name)
    for table in sorted(panel):
        if panel[table][0] == name:
            part.add_table(table, "panel/%s.json" % table, panel[table][1])
    return part

def listed_zones(session, panel):
    if "domain" not in panel or "name" not in panel["domain"][1]["columns"]:
        raise ReaderError("the settings hold no table domain with a column name")
    table, zones = panel["domain"][1], []
    for row in table["rows"]:
        name = row[table["columns"].index("name")]
        if not isinstance(name, str) or not QUERYABLE.match(name) or not name.strip("."):
            session.skip("zone %s" % shown(name), "a zone name with a control character or a backslash")
        else:
            zones.append(name.lower().rstrip("."))
    return list(collections.OrderedDict.fromkeys(zones))

def first_existing(session, paths):
    for path in paths:
        if session.exists(path):
            return path
    return None

def pdns_keys(session, conf):
    keys = parse_keys(session.read_config(conf, ("/etc",)))
    include = keys.get("include-dir")
    if include and not session.exists(include):
        session.skip(include, "missing")
    for name in session.list_dir(include) if include else []:
        path = include.rstrip("/") + "/" + name
        if name.endswith(".conf"):
            try:
                parse_keys(session.read_config(path, ("/etc",)), keys)
            except Skip as reason:
                session.skip(path, str(reason))
    return keys

def gmysql_options(keys, backend):
    prefix, values = "gmysql-", {}
    if ":" in backend:
        prefix = "gmysql-%s-" % backend.split(":", 1)[1]
    for key, default in GMYSQL_DEFAULTS:
        values[key] = keys.get(prefix + key, default)
    values["database"] = values.pop("dbname")
    return values

def dns_source(session, settings):
    if settings["pdns"] is not None:
        return "pdns", Mysql(session, settings["pdns"])
    conf = first_existing(session, PDNS_CONF)
    if conf is None:
        named = first_existing(session, NAMED)
        if named is None:
            raise ReaderError("neither pdns.conf nor named.conf was found")
        say("dns: there is no pdns.conf; the zones come from named.conf")
        return "bind", named
    keys = pdns_keys(session, conf)
    backends = [name for name in re.split(r"[\s,]+", keys.get("launch", "")) if name]
    unsupported = [name for name in backends if name != "bind" and not GMYSQL.match(name)]
    if unsupported:
        listed = ", ".join(map(shown, unsupported))
        raise ReaderError("pdns.conf launches %s, which the reader does not read" % listed)
    if "bind" in backends and len(backends) > 1 and not bind_declares_zones(session, keys):
        say("dns: the bind backend of pdns.conf declares no zone and is not read")
        backends = [name for name in backends if name != "bind"]
    if len(backends) != 1:
        raise ReaderError("pdns.conf launches %s; the reader reads exactly one backend"
                          % (", ".join(backends) or "no backend"))
    say("dns: the zones come from the %s backend of pdns.conf" % shown(backends[0]))
    if backends[0] != "bind":
        return "pdns", Mysql(session, gmysql_options(keys, backends[0]))
    named = keys.get("bind-config") or first_existing(session, NAMED)
    if named is None:
        raise ReaderError("the bind backend of pdns.conf names no bind-config and there is no named.conf")
    return "bind", named

def bind_declares_zones(session, keys):
    conf = keys.get("bind-config")
    if not conf:
        return False
    try:
        tree = statements(conf_tokens(session, conf, 0, {conf}))
    except Missing:
        return False
    except Skip as reason:
        raise ReaderError("the bind-config %s of pdns.conf cannot be read: %s" % (shown(conf), reason))
    return bool(named_declarations(tree)[0])

def read_pdns(session, part, database, zones):
    tables, columns, optional = database.tables(), {}, {}
    for table, spec in PDNS_TABLES:
        allowed, optional[table] = column_spec(spec)
        columns[table] = [column for column in allowed if column in tables.get(table, ())]
    if not {"id", "name"} <= set(columns["domains"]) or "domain_id" not in columns["records"]:
        raise ReaderError("the PowerDNS database lacks domains(id, name) or records(domain_id)")
    through = ("domain_id", zones, ("domains", "id", "name"))
    counted = [table for table in SIGNED[1:] if "domain_id" in tables.get(table, ())]
    queries = [Query("domains", columns["domains"], ("name", zones, None), False),
               Query("records", columns["records"], through, False)]
    queries += [Query(table, ["domain_id"], through, True) for table in counted]
    results = database.fetch(queries)
    found = {decoded(row[columns["domains"].index("name")] or b"")[0].lower() for row in results[0]}
    for zone in zones:
        if zone not in found:
            session.skip("zone %s" % shown(zone), "not in the PowerDNS database")
    counts = {table: dict(rows) for table, rows in zip(counted, results[2:])}
    signed = []
    for row in sorted(results[0], key=lambda row: row[columns["domains"].index("id")]):
        number = row[columns["domains"].index("id")]
        signed.append([number] + [counts.get(table, {}).get(number, 0) for table in SIGNED[1:]])
    for table, rows in (("domains", results[0]), ("records", results[1])):
        member = "dns/pdns/%s.json" % table
        part.add_table(table, member, clean_table(session, member, columns[table], optional[table], rows))
    part.add_json("dns/pdns/signed.json", {"columns": list(SIGNED), "rows": signed})
    part.counts["zones found"] = len(results[0])

def comment_space(match):
    return match.group(0) if match.group(0).startswith('"') else " "

def conf_tokens(session, path, depth, seen):
    tokens = TOKENS.findall(COMMENTS.sub(comment_space, session.read_config(path, ("/etc",))))
    result, index = [], 0
    while index < len(tokens):
        starts = index == 0 or tokens[index - 1] in ("{", "}", ";")
        if tokens[index] != "include" or not starts or tokens[index + 2:index + 3] != [";"]:
            result.append(tokens[index])
            index += 1
            continue
        target = unquote(tokens[index + 1])
        if not target.startswith("/"):
            target = os.path.dirname(path) + "/" + target
        index += 3
        if depth >= INCLUDE_DEPTH:
            session.skip(target, "included more than %d deep" % INCLUDE_DEPTH)
        elif target not in seen:
            seen.add(target)
            try:
                result.extend(conf_tokens(session, target, depth + 1, seen))
            except Skip as reason:
                session.skip(target, str(reason))
    return result

def statements(tokens):
    stack, words = [[]], []
    for token in tokens:
        if token == "{":
            stack[-1].append((words, []))
            stack.append(stack[-1][-1][1])
            words = []
        elif token in ("}", ";"):
            if token == ";" and words:
                stack[-1].append((words, None))
            if token == "}" and len(stack) > 1:
                stack.pop()
            words = []
        else:
            words.append(token)
    return stack[0]

def zone_of(words, block, view):
    zone = {"name": unquote(words[1]).lower().rstrip("."), "view": view, "type": None, "file": None,
            "masters": []}
    for inner, inner_block in block:
        keyword = inner[0].lower() if inner else ""
        if keyword == "type" and len(inner) > 1:
            zone["type"] = inner[1].lower()
        elif keyword == "file" and len(inner) > 1:
            zone["file"] = unquote(inner[1])
        elif keyword in MASTER_LISTS and inner_block is not None:
            zone["masters"] = [unquote(entry[0]) for entry, _ in inner_block if entry]
    return zone

def named_declarations(tree):
    zones, lists, directory, views = {}, {}, None, []
    for words, block in tree:
        keyword = words[0].lower() if words and block is not None else ""
        if keyword == "options":
            for inner, _ in block:
                if len(inner) == 2 and inner[0] == "directory":
                    directory = unquote(inner[1])
        elif keyword in MASTER_LISTS and len(words) >= 2:
            lists[unquote(words[1])] = [unquote(entry[0]) for entry, _ in block if entry]
        elif keyword in ("zone", "view") and len(words) >= 2:
            inside = [(words, block, None)]
            if keyword == "view":
                views.append(unquote(words[1]))
                inside = [(inner, inner_block, unquote(words[1])) for inner, inner_block in block
                          if len(inner) >= 2 and inner[0].lower() == "zone" and inner_block is not None]
            for zone_words, zone_block, view in inside:
                zone = zone_of(zone_words, zone_block, view)
                zones.setdefault(zone["name"], []).append(zone)
    return zones, lists, directory, views

def resolve_masters(entries, lists):
    resolved, pending, seen = [], list(entries), set()
    while pending:
        entry = pending.pop(0)
        try:
            resolved.append(str(ipaddress.ip_address(entry)))
        except ValueError:
            if entry not in lists:
                return None, entry
            if entry not in seen:
                seen.add(entry)
                pending = lists[entry] + pending
    return resolved, None

def choose_declaration(session, name, found, views):
    public = [zone for zone in found if zone["view"] is None or zone["view"].lower() in PUBLIC_VIEWS]
    taken = public if len(views) > 1 else found
    if len(taken) == 1:
        return taken[0]
    places = sorted(shown(zone["view"] or "no view") for zone in found)
    if not found:
        reason = "named.conf does not declare it"
    elif len(set(places)) == 1 and len(places) > 1:
        reason = "declared %d times in %s; none is taken" % (len(places), places[0])
    else:
        reason = ("declared in %s; with several views only one declaration in no view, external or public "
                  "is taken" % ", ".join(places))
    session.skip("zone %s" % shown(name), reason)
    return None

def copy_zone_file(session, part, zone, path):
    try:
        data = session.read_data(path, ZONE_LIMIT)
    except Skip as reason:
        session.skip(path, "zone %s: %s" % (shown(zone), reason))
        return None
    if any(len(line) > LINE_LIMIT for line in data.split(b"\n")):
        session.skip(path, "zone %s: a line longer than %d bytes" % (shown(zone), LINE_LIMIT))
        return None
    part.zone_files += 1
    member = "dns/bind/%d.zone" % part.zone_files
    part.members.append((member, data))
    return member

def read_bind(session, part, conf, zones):
    tree = statements(conf_tokens(session, conf, 0, {conf}))
    declarations, lists, directory, views = named_declarations(tree)
    index = []
    for name in zones:
        zone = choose_declaration(session, name, declarations.get(name, []), views)
        if zone is None:
            continue
        masters, missing = resolve_masters(zone["masters"], lists)
        if missing is not None:
            session.skip("zone %s" % shown(name), "its masters name %s, neither an address nor a list of "
                         "named.conf" % shown(missing))
            continue
        entry = {"zone": name, "type": zone["type"], "masters": masters, "file": None}
        if zone["file"] and zone["type"] in ("master", "primary"):
            path = os.path.join(directory or os.path.dirname(conf), zone["file"])
            entry["file"] = copy_zone_file(session, part, name, path)
        index.append(entry)
    part.add_json("dns/bind/index.json", index)
    part.counts.update({"zones found": len(index), "zone files": part.zone_files})

def read_dns(session, part, settings, panel):
    zones = listed_zones(session, panel)
    part.counts["zones listed"] = len(zones)
    kind, source = dns_source(session, settings)
    if kind == "pdns":
        read_pdns(session, part, source, zones)
    else:
        read_bind(session, part, source, zones)

def read_mail(session, part, settings, panel):
    mailboxes = len(panel["email"][1]["rows"]) if "email" in panel else 0
    path = first_existing(session, DOVECOT) or DOVECOT[0]
    try:
        lines = session.read_data(path, FILE_LIMIT).split(b"\n")
    except Skip as reason:
        if mailboxes:
            raise ReaderError("the settings hold %d mailboxes and %s is %s" % (mailboxes, path, reason))
        if not isinstance(reason, Missing):
            session.skip(path, str(reason))
        return
    entries = []
    for number, line in enumerate(lines, 1):
        fields, label = line.rstrip(b"\r").split(b":"), "%s line %d" % (path, number)
        if not line.strip() or line.lstrip().startswith(b"#"):
            continue
        if len(fields) < 2:
            session.skip(label, "no address and hash")
            continue
        (address, address_problem), (hashed, hash_problem) = decoded(fields[0]), decoded(fields[1])
        if max(len(address.encode("utf-8")), len(hashed.encode("utf-8"))) > TEXT_LIMIT:
            session.skip(label, "the address or the hash is longer than %d bytes; left out" % TEXT_LIMIT)
            continue
        for field, problem in (("the address", address_problem), ("the hash", hash_problem)):
            if problem is not None:
                session.skip(label, "%s held %s, replaced with U+FFFD" % (field, problem))
        entries.append({"address": address, "hash": hashed})
    part.add_json("mail/passwd.json", entries)
    part.counts["mail hashes"] = len(entries)

class Archive:
    def __init__(self, fd, created):
        self.fd, self.created, self.digest, self.members, self.metadata = fd, created, hashlib.sha256(), [], 0
        self.aborted = False
        self.tar = tarfile.open(fileobj=self, mode="w|", format=tarfile.PAX_FORMAT)
    def write(self, data):
        if not self.aborted:
            self.digest.update(data)
            write_all(self.fd, data)
        return len(data)
    def take(self, part):
        metadata = sum(len(data) for member, data in part.members if not member.startswith("dns/bind/"))
        metadata += sum(len(data) for member, data in part.members if member == "dns/bind/index.json")
        if len(self.members) + len(part.members) + 1 > MEMBER_COUNT:
            raise ReaderError("the archive would exceed the target's %d members" % MEMBER_COUNT)
        if self.metadata + metadata > METADATA_LIMIT:
            raise ReaderError("the metadata would exceed the target's %d MiB" % (METADATA_LIMIT // MIB))
        self.metadata += metadata
        for member, data in part.members:
            self.add(member, data)
            digest = hashlib.sha256(data).hexdigest()
            self.members.append({"name": member, "size": len(data), "sha256": digest})
    def add(self, member, data):
        info = tarfile.TarInfo(member)
        info.size, info.mtime, info.mode = len(data), self.created, 0o644
        self.tar.addfile(info, io.BytesIO(data))
    def finish(self, manifest):
        data = json_bytes(dict(manifest, members=self.members))
        if len(data) > MEMBER_LIMIT or self.metadata + len(data) > METADATA_LIMIT:
            raise ReaderError("the manifest would exceed the target's limits of %d MiB per member and %d "
                              "MiB in sum" % (MEMBER_LIMIT // MIB, METADATA_LIMIT // MIB))
        self.add(MANIFEST, data)
        self.tar.close()
        return self.digest.hexdigest()

def open_output(session, out, home):
    if out == "-":
        return sys.stdout.fileno()
    target = os.path.abspath(out)
    for tree in (home, os.path.join(session.root, home.lstrip("/"))):
        if under(os.path.realpath(os.path.dirname(target)), (os.path.realpath(tree),)):
            raise ReaderError("refusing to write the archive below the panel's directory")
    with signals_blocked():
        try:
            fd = create_private(target)
        except OSError as error:
            raise ReaderError("cannot create %s: %s" % (shown(out), why(error)))
        info = os.fstat(fd)
        session.output = {"path": target, "fd": fd, "dev": info.st_dev, "ino": info.st_ino}
    return fd

def source_id(session, settings):
    for path, limit in (("/etc/machine-id", 4096), (SSH_KEY, 65536)):
        try:
            seed = session.read_data(path, limit).strip()
        except Missing:
            continue
        except Skip as reason:
            raise ReaderError("%s: %s" % (path, reason))
        if path == SSH_KEY:
            try:
                key = base64.b64decode(seed.split()[1], validate=True)
                seed = b"ssh-ed25519 " + hashlib.sha256(key).digest()
            except (IndexError, binascii.Error, ValueError):
                seed = b""
        if seed:
            seed += b"\n" + settings["path"].encode("utf-8", "surrogateescape")
            return hashlib.sha256(seed).hexdigest()[:16]
    raise ReaderError("neither /etc/machine-id nor %s identifies this server, and two servers must never "
                      "share a source id" % SSH_KEY)

def read_part(session, name, reader, settings, panel):
    part = panel_part(name, panel)
    try:
        reader(session, part, settings, panel)
        session.archive.take(part)
    except (Skip, ReaderError) as error:
        session.skip("part " + name, str(error))
        return None
    return part

def read_all(session, args, parts):
    settings = open_settings(session, args.settings)
    tables, panel = read_panel(session, settings["db"], parts)
    users = panel_part("users", panel)
    if not {"id", "name"} <= set(users.schema.get("users", ())):
        raise ReaderError("the settings hold no table users with the columns id and name")
    flavour = settings["flavour"] or ("hosting" if "webdomain" in tables else "dns")
    source = {"id": source_id(session, settings), "flavour": flavour, "tables": sorted(tables)}
    created = int(time.time())
    session.archive = Archive(open_output(session, args.out, settings["home"]), created)
    session.archive.take(users)
    completed, failed = [users], []
    for name, reader in (("dns", read_dns), ("mail", read_mail)):
        if name in parts:
            part = read_part(session, name, reader, settings, panel)
            if part is None:
                failed.append(name)
            else:
                completed.append(part)
    schema = {}
    for part in completed:
        schema.update(part.schema)
    digest = session.archive.finish({
        "format": FORMAT, "version": 1, "reader": READER, "parts": [part.name for part in completed],
        "createdAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(created)), "schema": schema,
        "source": source, "skipped": session.skipped})
    session.finished = True
    for part in completed:
        found = ", ".join("%d %s" % (n, what) for what, n in sorted(part.counts.items()))
        say("%s: %s" % (part.name, found or "nothing found"))
    say("%d skipped" % len(session.skipped))
    if failed:
        say("INCOMPLETE: the part %s failed and is not in the archive" % ", ".join(failed))
    return digest, failed

def chosen_parts(argv):
    parser = argparse.ArgumentParser(prog="read-mgr5.py", description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--parts", default="dns", help="dns, users, mail (dns and mail include users)")
    parser.add_argument("--content", action="store_true", help="document roots, maildirs, dumps (not yet)")
    parser.add_argument("--out", default="-", help="the archive file to create with mode 0600, or -")
    parser.add_argument("--root", default="/", help="read a mounted copy of the source's /")
    parser.add_argument("--settings", help="the settings database or configuration file below --root")
    args = parser.parse_args(argv)
    parts = {part.strip() for part in args.parts.split(",") if part.strip()}
    later = sorted(parts & set(LATER)) + ["--content"] * args.content
    if not parts or parts - set(PARTS + LATER):
        choices = ", ".join(PARTS + LATER)
        return args, None, "unknown part in %s; choose from %s" % (shown(args.parts), choices)
    if later:
        return args, None, "%s: not supported yet" % ", ".join(later)
    if args.out == "-" and os.isatty(sys.stdout.fileno()):
        return args, None, "refusing to write the archive to a terminal; redirect stdout or give --out FILE"
    return args, parts | {"users"}, None

def main(argv):
    args, parts, problem = chosen_parts(argv)
    if problem is not None:
        say(problem)
        return 2
    session, code = Session(os.path.abspath(args.root)), 1
    lost = "nothing was kept"
    if args.out == "-":
        lost = "the archive on stdout is incomplete; delete the file it went to"
    try:
        session.root_fd = os.open(session.root, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
        digest, failed = read_all(session, args, parts)
        say("archive sha256 %s" % digest)
        code = 3 if failed else 0
    except (ReaderError, Skip) as error:
        say("error: %s; %s" % (error, lost))
    except BrokenPipeError:
        say("error: the reader of the archive went away; %s" % lost)
    except Interrupted as interrupt:
        if session.finished:
            lost = "the archive is complete, only the report after it was interrupted"
        say("interrupted by signal %d; %s" % (interrupt.args[0], lost))
        code = 128 + interrupt.args[0]
    except (OSError, ValueError) as error:
        line = traceback.extract_tb(error.__traceback__)[-1][1]
        reason = why(error) if isinstance(error, OSError) else type(error).__name__
        say("error: %s at line %d; %s" % (reason, line, lost))
    finally:
        try:
            session.close()
        except Interrupted as interrupt:
            say("signal %d arrived while cleaning up; the cleanup is complete" % interrupt.args[0])
    if not session.clean and code in (0, 3):
        return 1
    return code

def interrupt(signum, frame):
    for number in SIGNALS:
        signal.signal(number, signal.SIG_IGN)
    raise Interrupted(signum)

if __name__ == "__main__":
    for number in SIGNALS:
        signal.signal(number, interrupt)
    sys.exit(main(sys.argv[1:]))
