import base64
import http.client
import json
import os
import pwd
import re
import secrets
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from datetime import datetime
from pathlib import Path
from urllib.parse import urlencode, urlsplit

import yaml

ROOT = Path(__file__).resolve().parent
OUT = ROOT / "out"
LOGS = OUT / "logs"
PRIVATE = Path("/root/stand-private")
STATE = PRIVATE / "state.json"
ROOTS = PRIVATE / "roots.pem"
DOMAIN = "app.example.com"
LOGIN = "keeper"
EMAIL = "keeper@example.com"
TITLE = "Keel stand"
FIELDS = {"adminLogin": LOGIN, "adminEmail": EMAIL, "title": TITLE}
WRONG = "wrong-password-of-the-stand"
INTRUDER = "Intruder-password-of-the-stand-1"
PAYLOAD = ("keel stand payload\n" * 170000).encode()
NGINX = Path("/etc/nginx")
CERTIFICATES = Path("/etc/ssl/keel")
HOSTS = Path("/etc/hosts")
NOWHERE = "192.0.2.1"
MIRROR = "mirror.gcr.io"
RUSSIAN = "standru"
CRON_WAIT = 1200
BY_HAND = 2222
OWN_PORT = '"127.0.0.1:${PORT}:3000"'
UNITS = ("keel-containers.service", "keel-privileged.service", "keel-podman.service",
         "docker.service", "keel.service")
ASK = """
import socket, sys
link = socket.socket(socket.AF_UNIX)
link.settimeout(300)
link.connect("/run/keel/core.sock")
link.sendall(sys.stdin.buffer.read())
line = b""
while not line.endswith(b"\\n"):
    piece = link.recv(65536)
    if not piece:
        sys.exit("the panel closed the connection without an answer")
    line += piece
sys.stdout.buffer.write(line)
"""

PHASE, APP, ENGINE = sys.argv[1:4]
HIDDEN = {}


class Stop(Exception):
    pass


class Refused(Exception):
    def __init__(self, func, error):
        super().__init__(f"{func}: {error.get('key')} {json.dumps(error.get('params', {}))}")
        self.keys = {error.get("key")} | {one.get("key") for one in error.get("fields") or []}


def redact(text):
    for name, value in list(HIDDEN.items()):
        text = text.replace(value, f"<{name}>")
    return text


def log(text):
    with open(LOGS / f"app-{PHASE}.log", "a", encoding="utf-8") as handle:
        handle.write(f"{datetime.now():%H:%M:%S} {redact(text)}\n")


def say(text):
    log(text)
    print(f"... {redact(text)}", flush=True)


def emit(status, number, what, fact):
    fact = " ".join(redact(str(fact)).split()).replace("|", "/").replace(" — ", ", ")
    line = f"{status} {number} {what} — {fact}"
    with open(OUT / "results.txt", "a", encoding="utf-8") as handle:
        handle.write(line + "\n")
    log(line)
    print(line, flush=True)


def check(number, what, held, fact_held, fact_broke):
    emit("ok" if held else "FAIL", number, what, fact_held if held else fact_broke)
    return bool(held)


def must(number, what, held, fact_held, fact_broke):
    if not check(number, what, held, fact_held, fact_broke):
        raise Stop(what)


def run(*argv, input_text=None, timeout=600, checked=True, **options):
    found = subprocess.run(
        argv, input=input_text, capture_output=True, text=True, timeout=timeout,
        errors="replace", check=False, **options,
    )
    if checked and found.returncode != 0:
        log(f"{' '.join(argv)}: exit {found.returncode}\n{found.stdout}{found.stderr}")
        raise Stop(f"{' '.join(argv[:3])} exited {found.returncode}")
    return found


def engine(*argv, checked=True, timeout=600):
    return run(ENGINE, *argv, checked=checked, timeout=timeout)


def eventually(seconds, probe, pause=2):
    deadline = time.monotonic() + seconds
    while True:
        try:
            found = probe()
        except (OSError, http.client.HTTPException, subprocess.SubprocessError, Refused, Stop,
                ValueError, KeyError, TypeError) as error:
            log(f"not yet: {error!r}")
            found = None
        if found:
            return found
        if time.monotonic() > deadline:
            return None
        time.sleep(pause)


def ask(func, params=None, login=None):
    keel = pwd.getpwnam("keel")
    acting = {"as": login} if login else {}
    request = json.dumps({"func": func, "params": params or {}, **acting}) + "\n"
    found = run(
        sys.executable, "-I", "-c", ASK, input_text=request, timeout=330,
        user=keel.pw_uid, group=keel.pw_gid, extra_groups=[], cwd="/",
    )
    envelope = json.loads(found.stdout)
    if not envelope["ok"]:
        raise Refused(func, envelope["error"])
    return envelope["data"]


def rows(func):
    return ask(func)["data"]


def sql(query):
    found = run(
        "runuser", "-u", "postgres", "--", "psql", "-d", "keel", "-AtX", "-v", "ON_ERROR_STOP=1",
        "-c", query, cwd="/", env={**os.environ, "PGOPTIONS": "-c search_path=keel,public"},
    )
    return found.stdout.splitlines()


def refused(number, what, key, func, params):
    try:
        ask(func, params)
    except Refused as error:
        return check(number, what, key in error.keys, f"refused with {key}",
                     f"refused with {sorted(str(one) for one in error.keys)}")
    return check(number, what, False, "", "it was accepted")


def task_ends(task, seconds):
    def over():
        found = ask("task.get", {"id": task})
        return found if found["state"] in ("done", "failed", "cancelled") else None

    found = eventually(seconds, over, pause=3)
    if found is None:
        raise Stop(f"the task {task} did not end within {seconds}s")
    if found["state"] != "done":
        log(f"task.get: {json.dumps(found)}")
    return found


def text_of(name):
    return (ROOT / "catalog" / APP / name).read_text(encoding="utf-8")


def manifest():
    return yaml.safe_load(text_of("app.yaml"))


def compose(name="compose.yaml"):
    return yaml.safe_load(text_of(name))


def secret_keys():
    variables = manifest()["variables"]
    wanted = {name for name, variable in variables.items() if variable["from"] == "generated"}
    keys = {}
    for file in ("setup.yaml", "compose.yaml"):
        for service in compose(file)["services"].values():
            for key, value in (service.get("environment") or {}).items():
                found = re.fullmatch(r"\$\{(\w+)\}", str(value))
                if found and found[1] in wanted:
                    keys[key] = found[1]
    return wanted, keys


WANTED_SECRETS, SECRET_KEYS = secret_keys()


def image_refs():
    refs = set()
    for file in ("setup.yaml", "compose.yaml"):
        for service in compose(file)["services"].values():
            name, _, digest = service["image"].partition("@")
            head, _, tail = name.rpartition("/")
            refs.add(f"{head}/{tail.partition(':')[0]}@{digest}")
    return sorted(refs)


def lines(*argv):
    return sorted(engine(*argv).stdout.split())


def inspect(name):
    found = engine("inspect", "--type", "container", name, checked=False)
    return json.loads(found.stdout)[0] if found.returncode == 0 else None


def container_names():
    return lines("ps", "--all", "--format", "{{.Names}}")


def volume_names():
    return lines("volume", "ls", "--quiet")


def service_of(name):
    found = re.fullmatch(f"{APP}-(.+)-[0-9a-z]{{26}}", name)
    return found[1] if found else name


def container_of(service):
    found = [name for name in container_names() if service_of(name) == service]
    return found[0] if len(found) == 1 else f"{APP}-{service}"


def inspect_service(service):
    return inspect(container_of(service))


def exec_in(service, *argv, user=None, timeout=300, checked=True):
    who = ["--user", user] if user else []
    return engine("exec", *who, container_of(service), *argv, timeout=timeout, checked=checked)


def moment(text):
    return datetime.fromisoformat(text).timestamp()


def logs_of(name):
    taken = engine("logs", name, checked=False)
    return taken.stdout + taken.stderr


def logs_of_containers(label):
    found = {}
    for name in container_names():
        found[name] = logs_of(name)
        path = LOGS / f"container-{label}-{name}.log"
        path.write_text(redact(found[name])[-200000:], encoding="utf-8")
    return found


def leaked(texts):
    return sorted(
        f"{name} in {where}"
        for where, text in texts.items()
        for name, value in HIDDEN.items()
        if value in text
    )


class Watcher:
    def __init__(self, label):
        self.report = PRIVATE / f"cmdline-{label.replace(' ', '-')}.json"
        self.canary = f"keel-canary-{secrets.token_hex(8)}"
        self.label = label
        self.process = subprocess.Popen(
            [sys.executable, "-I", str(ROOT / "watch.py"), str(self.report)],
            stdout=subprocess.PIPE, text=True,
        )
        if self.process.stdout.readline().strip() != "watching":
            raise Stop("the watcher of command lines did not start")
        run(sys.executable, "-I", "-c", "import time; time.sleep(2)", self.canary)

    def judge(self):
        self.process.terminate()
        self.process.wait(timeout=60)
        found = json.loads(self.report.read_text(encoding="utf-8"))
        check("X0", f"the watcher of command lines, {self.label}",
              any(self.canary in line for line in found["lines"]),
              f"it saw the canary, {found['scans']} passes as nobody, {len(found['lines'])} lines",
              "it did not see the canary")
        leaks = leaked({f"{number} {line[:120]}": line
                        for number, line in enumerate(found["lines"])})
        check("X1", f"passwords in /proc/*/cmdline, {self.label}", HIDDEN and not leaks,
              f"none of {len(HIDDEN)}", f"seen: {leaks}, of {len(HIDDEN)} known passwords")


class Observer(threading.Thread):
    def __init__(self):
        super().__init__(daemon=True)
        self.over = threading.Event()
        self.services = {}
        self.ids = {}
        self.setup = None
        self.setup_log = ""
        self.done_started = None
        self.web_created = None
        self.published = None
        self.peaks = {}
        self.failures = 0

    def run(self):
        while not self.over.is_set():
            try:
                self.look()
            except (OSError, subprocess.SubprocessError, Stop, ValueError, KeyError) as error:
                self.failures += 1
                log(f"the observer: {error!r}")
            self.over.wait(0.3)

    def look(self):
        names = container_names()
        found = engine("inspect", "--type", "container", *names).stdout if names else "[]"
        for seen in json.loads(found):
            name = seen["Name"].lstrip("/")
            service = service_of(name)
            self.services.setdefault(service, time.time())
            self.ids.setdefault(service, set()).add(seen["Id"])
            for entry in seen["Config"].get("Env") or []:
                key, _, value = entry.partition("=")
                if key in SECRET_KEYS and value:
                    HIDDEN[SECRET_KEYS[key]] = value
            state = seen["State"]
            if service == "web" and self.web_created is None:
                self.web_created = moment(seen["Created"])
            if service == "done" and state["Status"] in ("running", "exited"):
                self.done_started = moment(state["StartedAt"])
            if service == "setup" and state["Status"] == "exited" and state["ExitCode"] == 0:
                if self.setup is None:
                    self.setup = moment(state["FinishedAt"])
                    self.setup_log = logs_of(name)
                    (LOGS / f"container-setup-{name}.log").write_text(
                        redact(self.setup_log)[-200000:], encoding="utf-8")
            self.measure(service, state.get("Pid"))
        ports = engine("ps", "--all", "--format", "{{.Ports}}").stdout
        if self.published is None and "->" in ports:
            self.published = time.time()

    def measure(self, service, pid):
        if not pid:
            return
        try:
            group = Path(f"/proc/{pid}/cgroup").read_text().strip().split("::", 1)[1]
            peak = int((Path("/sys/fs/cgroup") / group.lstrip("/") / "memory.peak").read_text())
        except (OSError, ValueError, IndexError):
            return
        self.peaks[service] = max(peak, self.peaks.get(service, 0))

    def stop(self):
        self.over.set()
        self.join(timeout=120)

    def tell_peaks(self):
        for service, peak in sorted(self.peaks.items()):
            emit("note", "M", f"the memory peak of {service}", f"{peak // (1 << 20)} MiB")


MARKERS = {
    "wordpress": ("/wp-login.php", "wp-submit"),
    "nextcloud": ("/status.php", '"productname":"Nextcloud"'),
    "gitea": ("/api/healthz", "Gitea"),
}


def port_open(port):
    with socket.socket() as link:
        link.settimeout(2)
        return link.connect_ex(("127.0.0.1", port)) == 0


def domain_answers():
    path, marker = MARKERS[APP]
    unverified = ssl._create_unverified_context()
    links = (
        http.client.HTTPConnection(DOMAIN, 80, timeout=5),
        http.client.HTTPSConnection(DOMAIN, 443, timeout=5, context=unverified),
    )
    found = []
    for link in links:
        try:
            link.request("GET", path)
            answer = link.getresponse()
            if marker in answer.read().decode(errors="replace"):
                found.append(f"{type(link).__name__} {answer.status}")
        except (OSError, http.client.HTTPException):
            pass
        finally:
            link.close()
    return found


class Probe(threading.Thread):
    def __init__(self):
        super().__init__(daemon=True)
        self.over = threading.Event()
        self.port = None
        self.tried = []
        self.port_answered = None
        self.domain_answered = None

    def run(self):
        turn = 0
        while not self.over.is_set():
            started = time.time()
            if self.port is not None:
                if port_open(self.port) and self.port_answered is None:
                    self.port_answered = time.time()
                self.tried.append(started)
            if turn % 5 == 0 and self.domain_answered is None and domain_answers():
                self.domain_answered = time.time()
            turn += 1
            self.over.wait(0.2)

    def stop(self):
        self.over.set()
        self.join(timeout=60)


class Answer:
    def __init__(self, status, headers, body):
        self.status = status
        self.headers = headers
        self.body = body

    def text(self):
        return self.body.decode(errors="replace")

    def json(self):
        return json.loads(self.body)


class Web:
    def __init__(self):
        self.cookies = {}

    def request(self, method, path, body=None, headers=None, password=None, login=LOGIN):
        sent = {}
        if self.cookies:
            sent["Cookie"] = "; ".join(f"{name}={value}" for name, value in self.cookies.items())
        if password is not None:
            pair = base64.b64encode(f"{login}:{password}".encode()).decode()
            sent["Authorization"] = f"Basic {pair}"
        sent.update(headers or {})
        trusted = ssl.create_default_context(cafile=str(ROOTS))
        link = http.client.HTTPSConnection(DOMAIN, 443, timeout=120, context=trusted)
        try:
            link.request(method, path, body=body, headers=sent)
            found = link.getresponse()
            data = found.read()
            for name, value in found.getheaders():
                if name.lower() == "set-cookie":
                    cookie, _, rest = value.partition("=")
                    self.cookies[cookie] = rest.split(";")[0]
            seen = {name.lower(): value for name, value in found.getheaders()}
            log(f"{method} {path} -> {found.status}")
            return Answer(found.status, seen, data)
        finally:
            link.close()

    def get(self, path, **options):
        return self.request("GET", path, **options)

    def form(self, path, fields, **options):
        headers = {"Content-Type": "application/x-www-form-urlencoded"}
        return self.request("POST", path, body=urlencode(fields), headers=headers, **options)

    def post_json(self, path, data, headers=None, **options):
        headers = {"Content-Type": "application/json", **(headers or {})}
        return self.request("POST", path, body=json.dumps(data), headers=headers, **options)


def on_the_port(port, path, host):
    link = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    try:
        link.request("GET", path, headers={"Host": host, "X-Forwarded-Proto": "https"})
        found = link.getresponse()
        found.read()
        return found.status
    finally:
        link.close()


def owned_by(service, path, wanted):
    found = exec_in(service, "stat", "-c", "%u:%g", path).stdout.strip()
    check("P3", f"the owner of {path} inside {service}", found == wanted, found,
          f"{found}, not {wanted}")


def owner_on_server(volume):
    point = engine("volume", "inspect", "--format", "{{.Mountpoint}}", volume).stdout.strip()
    names = sorted(os.listdir(point))[:1]
    status = os.stat(os.path.join(point, names[0]) if names else point)
    emit("note", "P3", f"the owner of the files of {volume} as the server counts",
         f"{status.st_uid}:{status.st_gid}")


class Wordpress:
    services = ("db", "web")
    number = "P1"
    setup_log = "successfully copied"
    has_port_by_hand = False
    request = "/wp-login.php"

    def login(self, password, login=LOGIN):
        web = Web()
        web.cookies["wordpress_test_cookie"] = "WP%20Cookie%20check"
        found = web.form("/wp-login.php", {
            "log": login, "pwd": password, "wp-submit": "Log In",
            "redirect_to": f"https://{DOMAIN}/wp-admin/", "testcookie": "1",
        })
        entered = found.status == 302 and "/wp-admin/" in found.headers.get("location", "")
        return web, entered

    def signed_in(self):
        web, entered = self.login(HIDDEN["ADMIN_PASSWORD"])
        dashboard = web.get("/wp-admin/")
        must("W2", "the administrator signs in over HTTPS with the generated password",
             entered and dashboard.status == 200 and "Dashboard" in dashboard.text(),
             "the dashboard answers", f"sign-in {entered}, the dashboard {dashboard.status}")
        nonce = web.get("/wp-admin/admin-ajax.php?action=rest-nonce").text().strip()
        return web, {"X-WP-Nonce": nonce}

    def closed(self, port):
        _, entered = self.login(WRONG)
        check("W2", "a wrong password", not entered, "refused", "it signs in")
        installer = Web().get("/wp-admin/install.php")
        check("W3", "the web installer", "lready Installed" in installer.text()
              or "lready installed" in installer.text(),
              "says WordPress is already installed", f"answers {installer.status} with something else")
        Web().form("/wp-admin/install.php?step=2", {
            "weblog_title": "taken", "user_name": "intruder", "admin_password": INTRUDER,
            "admin_password2": INTRUDER, "admin_email": "intruder@example.org",
        })
        _, entered = self.login(INTRUDER, login="intruder")
        web, headers = self.signed_in()
        users = web.get("/?rest_route=/wp/v2/users&context=edit", headers=headers).json()
        check("W3", "a second installation through the web installer",
              not entered and len(users) == 1,
              "makes no account", f"sign-in {entered}, {len(users)} accounts")
        register = Web().get("/wp-login.php?action=register")
        where = register.headers.get("location", "")
        check("W3", "the registration",
              register.status == 302 and "registration=disabled" in where,
              "disabled", f"answers {register.status} {where}")

    def write(self, state):
        web, headers = self.signed_in()
        post = web.post_json("/?rest_route=/wp/v2/posts",
                             {"title": "keel-stand-post", "status": "publish"}, headers=headers)
        boundary = "keel-stand-boundary"
        body = (
            f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"keel.txt\"\r\n"
            "Content-Type: text/plain\r\n\r\n"
        ).encode() + PAYLOAD + f"\r\n--{boundary}--\r\n".encode()
        media = web.request("POST", "/?rest_route=/wp/v2/media", body=body, headers={
            **headers, "Content-Type": f"multipart/form-data; boundary={boundary}",
        })
        must("W4", "an article and a file of 3 MiB are written",
             post.status == 201 and media.status == 201,
             "both made over REST",
             f"the article {post.status}, the file {media.status} {media.text()[:200]}")
        state["post"] = post.json()["id"]
        state["media"] = urlsplit(media.json()["source_url"]).path

    def read(self, state, when):
        post = Web().get(f"/?rest_route=/wp/v2/posts/{state['post']}")
        media = Web().get(state["media"])
        check("R2", f"the article and the file {when}",
              post.status == 200 and "keel-stand-post" in post.text() and media.body == PAYLOAD,
              "both there, the file byte for byte",
              f"the article {post.status}, the file {media.status} of {len(media.body)} bytes")

    def files(self):
        owned_by("web", "/var/www/html/wp-config.php", "33:33")
        owned_by("db", "/var/lib/mysql/ibdata1", "999:999")
        owner_on_server(f"{APP}_site")
        limit = exec_in("web", "php", "-r", "echo ini_get('upload_max_filesize');").stdout.strip()
        check("W5", "limits.ini", limit == "100M", "PHP takes uploads of 100M", f"the limit is {limit}")
        answered = exec_in(
            "web", "sh", "-c",
            "curl -sS -o /dev/null -w '%{http_code}' -H \"Host: $KEEL_DOMAIN\" "
            "-H 'X-Forwarded-Proto: https' http://127.0.0.1/wp-login.php", checked=False)
        check("P4", "the request of the health check of web", answered.stdout.strip() == "200",
              "HTTP 200", f"exit {answered.returncode}: {answered.stdout}{answered.stderr}")
        title = Web().get("/?rest_route=/").json().get("name")
        check("P1", "setup.php used the fields of the form", title == TITLE,
              f"the site is called {title!r}", f"the site is called {title!r}, not {TITLE!r}")


class Nextcloud:
    services = ("cron", "db", "redis", "web")
    number = "P2"
    setup_log = "Initializing nextcloud"
    has_port_by_hand = False
    request = "/ocs/v1.php/cloud/user"

    def ocs(self, path, password, login=LOGIN):
        return Web().get(path, headers={"OCS-APIRequest": "true"}, password=password, login=login)

    def signed_in(self):
        found = self.ocs("/ocs/v1.php/cloud/user?format=json", HIDDEN["ADMIN_PASSWORD"])
        data = found.json()["ocs"]["data"] if found.status == 200 else {}
        must("W2", "the administrator signs in over HTTPS with the generated password",
             data.get("id") == LOGIN and "admin" in data.get("groups", []),
             "a member of the group admin", f"answers {found.status}")

    def closed(self, port):
        wrong = self.ocs("/ocs/v1.php/cloud/user?format=json", WRONG)
        check("W2", "a wrong password", wrong.status == 401, "refused", f"answers {wrong.status}")
        Web().form("/index.php", {
            "install": "true", "adminlogin": "intruder", "adminpass": INTRUDER,
            "directory": "/var/www/html/data", "dbtype": "sqlite",
        })
        intruder = self.ocs("/ocs/v1.php/cloud/user?format=json", INTRUDER, login="intruder")
        users = self.ocs("/ocs/v1.php/cloud/users?format=json", HIDDEN["ADMIN_PASSWORD"])
        listed = users.json()["ocs"]["data"]["users"] if users.status == 200 else None
        check("W3", "a second installation through the web installer",
              intruder.status == 401 and listed == [LOGIN],
              "makes no account", f"intruder {intruder.status}, accounts {listed}")
        register = Web().get("/index.php/apps/registration/")
        check("W3", "the registration", register.status == 404, "there is none",
              f"answers {register.status}")
        trusted = on_the_port(port, "/index.php/login", DOMAIN)
        stranger = on_the_port(port, "/index.php/login", "stranger.example.org")
        check("W3", "a request for a domain that is not trusted",
              trusted == 200 and stranger == 400,
              "refused, the own domain answers 200", f"own {trusted}, stranger {stranger}")

    def write(self, state):
        found = self.ocs("/ocs/v2.php/cloud/capabilities?format=json", HIDDEN["ADMIN_PASSWORD"])
        files = found.json()["ocs"]["data"]["capabilities"]["files"]
        size = files.get("chunked_upload", {}).get("max_size")
        check("W5", "the chunk of an upload", size == 50 * 1024 * 1024, "50 MiB", f"{size}")
        put = Web().request("PUT", f"/remote.php/dav/files/{LOGIN}/keel.txt", body=PAYLOAD,
                            password=HIDDEN["ADMIN_PASSWORD"])
        must("W4", "a file of 3 MiB is written", put.status in (201, 204),
             "over WebDAV", f"answers {put.status}")

    def read(self, state, when):
        found = Web().get(f"/remote.php/dav/files/{LOGIN}/keel.txt",
                          password=HIDDEN["ADMIN_PASSWORD"])
        check("R2", f"the file {when}", found.status == 200 and found.body == PAYLOAD,
              "byte for byte", f"answers {found.status} with {len(found.body)} bytes")

    def files(self):
        owned_by("web", "/var/www/html/config/config.php", "33:33")
        owned_by("db", "/var/lib/mysql/ibdata1", "999:999")
        owner_on_server(f"{APP}_site")
        status = exec_in("web", "su", "-p", "www-data", "-s", "/bin/sh", "-c",
                         "php /var/www/html/occ status", checked=False)
        check("P3", "su to www-data in the container", "installed: true" in status.stdout,
              "occ answers", f"exit {status.returncode}: {(status.stdout + status.stderr)[-200:]}")

        def ran():
            found = self.lastcron().stdout.strip()
            return found if found.isdigit() and int(found) > 0 else None

        since = time.monotonic()
        if not check("P3", "busybox crond runs the job as www-data",
                     eventually(CRON_WAIT, ran, pause=15),
                     f"lastcron is set, waited {int(time.monotonic() - since)}s",
                     f"no pass came to its end within {CRON_WAIT}s"):
            self.tell_cron()

    def lastcron(self):
        return exec_in("web", "php", "/var/www/html/occ", "config:app:get", "core", "lastcron",
                       user="www-data", checked=False)

    def tell_cron(self):
        cron = container_of("cron")
        say(f"the time of the server: {datetime.now().astimezone().isoformat()}")
        for what, found in (
            ("the containers", engine("ps", "--all", "--format", "{{.Names}} {{.Status}}")),
            ("the processes of cron", engine("top", cron, checked=False)),
            ("the crontab of www-data", exec_in(
                "cron", "cat", "/var/spool/cron/crontabs/www-data", checked=False)),
            ("lastcron", self.lastcron()),
        ):
            say(f"{what}, exit {found.returncode}:\n{found.stdout}{found.stderr}")
        say(f"the log of {cron}:\n{logs_of(cron)[-6000:]}")
        say(f"the journal:\n{journal_of_the_units('--lines', '200')[-12000:]}")


class Gitea:
    services = ("web",)
    number = "P0"
    setup_log = "successfully created"
    has_port_by_hand = True
    request = "/api/v1/user"

    def signed_in(self):
        found = Web().get("/api/v1/user", password=HIDDEN["ADMIN_PASSWORD"])
        data = found.json() if found.status == 200 else {}
        must("W2", "the administrator signs in over HTTPS with the generated password",
             data.get("login") == LOGIN and data.get("is_admin") is True,
             "an administrator", f"answers {found.status}")

    def closed(self, port):
        wrong = Web().get("/api/v1/user", password=WRONG)
        check("W2", "a wrong password", wrong.status == 401, "refused", f"answers {wrong.status}")
        shown = Web().get("/install")
        sent = Web().form("/install", {
            "db_type": "sqlite3", "admin_name": "intruder", "admin_passwd": INTRUDER,
            "admin_confirm_passwd": INTRUDER, "admin_email": "intruder@example.org",
        })
        accounts = Web().get("/api/v1/admin/users", password=HIDDEN["ADMIN_PASSWORD"]).json()
        told_post = f"POST {sent.status} {sent.headers.get('location', '')}".strip()
        check("W3", "the web installer",
              shown.status == 404 and [one["login"] for one in accounts] == [LOGIN],
              f"GET 404, {told_post}, makes no account",
              f"GET {shown.status}, {told_post}, accounts {[one['login'] for one in accounts]}")
        page = Web().get("/user/sign_up")
        Web().form("/user/sign_up", {
            "user_name": "intruder", "email": "intruder@example.org",
            "password": INTRUDER, "retype": INTRUDER,
        })
        users = Web().get("/api/v1/admin/users", password=HIDDEN["ADMIN_PASSWORD"]).json()
        names = [one["login"] for one in users]
        check("W3", "the registration",
              "Registration is disabled" in page.text() and names == [LOGIN],
              "disabled", f"the page {page.status}, accounts {names}")

    def git(self, *argv, cwd):
        home = PRIVATE / "git"
        home.mkdir(exist_ok=True)
        netrc = home / ".netrc"
        netrc.write_text(f"machine {DOMAIN} login {LOGIN} password {HIDDEN['ADMIN_PASSWORD']}\n")
        netrc.chmod(0o600)
        env = {**os.environ, "HOME": str(home), "GIT_TERMINAL_PROMPT": "0",
               "GIT_SSL_CAINFO": str(ROOTS)}
        return run("git", *argv, cwd=cwd, env=env)

    def remote(self):
        return f"https://{DOMAIN}/{LOGIN}/keel-stand.git"

    def write(self, state):
        made_one = Web().post_json("/api/v1/user/repos", {"name": "keel-stand"},
                                   password=HIDDEN["ADMIN_PASSWORD"])
        must("W4", "a repository is made", made_one.status == 201, "over the API",
             f"answers {made_one.status}")
        with tempfile.TemporaryDirectory() as work:
            self.git("init", "--quiet", "--initial-branch=main", cwd=work)
            Path(work, "keel.txt").write_bytes(PAYLOAD)
            self.git("add", "keel.txt", cwd=work)
            self.git("-c", "user.name=Keel Stand", "-c", f"user.email={EMAIL}",
                     "commit", "--quiet", "-m", "keel stand", cwd=work)
            self.git("push", "--quiet", self.remote(), "main", cwd=work)
        emit("ok", "W4", "git push over HTTPS", "accepted")

    def read(self, state, when):
        with tempfile.TemporaryDirectory() as work:
            self.git("clone", "--quiet", self.remote(), "copy", cwd=work)
            check("R2", f"the repository {when}",
                  Path(work, "copy", "keel.txt").read_bytes() == PAYLOAD,
                  "cloned, the file byte for byte", "the file differs")

    def files(self):
        owned_by("web", "/var/lib/gitea", "1000:1000")
        owned_by("web", "/etc/gitea/app.ini", "1000:1000")
        owned_by("web", "/var/lib/gitea/data/gitea.db", "1000:1000")
        owner_on_server(f"{APP}_data")


APPS = {"wordpress": Wordpress, "nextcloud": Nextcloud, "gitea": Gitea}


def web_is_healthy():
    seen = inspect_service("web")
    if seen is None:
        return None
    return seen["State"].get("Health", {}).get("Status") == "healthy"


def journal_canary():
    canary = f"keel-journal-canary-{secrets.token_hex(8)}"
    run("logger", canary)
    return canary


def silent(app, container_logs):
    texts = {}
    for name, text in container_logs.items():
        texts.setdefault(service_of(name), []).append(text)
    missing = [f"no log of {service}" for service in app.services if service not in texts]
    empty = [f"an empty log of {service}" for service, found in texts.items()
             if not all(text.strip() for text in found)]
    unheard = [f"a log of web without {app.request}" for text in texts.get("web", [])
               if app.request not in text]
    return missing + empty + unheard


def search(app, label, canary, container_logs):
    found = leaked(container_logs)
    unheard = silent(app, container_logs)
    check("X2", f"passwords in the logs of the containers, {label}", not found and not unheard,
          f"none in {len(container_logs)} containers, none of them silent, and web tells of "
          f"{app.request}",
          f"seen: {found}, not heard: {unheard}, of {len(container_logs)} containers")
    time.sleep(2)
    journal = run("journalctl", "--no-pager", "--output", "cat").stdout
    found = leaked({"the journal": journal})
    check("X3", f"passwords in the journal of the server, {label}",
          canary in journal and not found, "none, and the canary is there",
          f"seen: {found}, the canary there: {canary in journal}")
    dump = run("runuser", "-u", "postgres", "--", "pg_dumpall", cwd="/").stdout
    calls = sql("select distinct function from audit_call where function like 'containers.app.%'")
    steps = int(sql("select count(*) from task_step where message is not null")[0])
    found = leaked({"the dump": dump})
    check("X4", f"passwords in the database with the task logs and the audit, {label}",
          {"containers.app.install", "containers.app.password"} <= set(calls) and steps > 0
          and DOMAIN in dump and not found,
          f"none; the audit has {sorted(calls)}, {steps} lines of task logs",
          f"seen: {found}, the audit has {sorted(calls)}, {steps} lines of task logs")


def every_password_is_known(label):
    missing = sorted(WANTED_SECRETS - set(HIDDEN))
    check("X5", f"the passwords that are searched for, {label}", not missing,
          f"all {len(WANTED_SECRETS)} generated ones, taken from the containers",
          f"not found in any container: {missing}")


def inventory():
    nginx = run("grep", "-rlF", DOMAIN, str(NGINX), checked=False)
    if nginx.returncode not in (0, 1):
        raise Stop(f"grep over {NGINX} exited {nginx.returncode}")
    return {
        "containers": container_names(),
        "volumes": volume_names(),
        "networks": lines("network", "ls", "--format", "{{.Name}}"),
        "images": [ref for ref in image_refs()
                   if engine("image", "inspect", ref, checked=False).returncode == 0],
        "sites": sorted(row["domain"] for row in rows("hosting.site.list")),
        "certificates": sorted(row["domain"] for row in rows("hosting.certificate.list")),
        "nginx files of the domain": sorted(nginx.stdout.split()),
        "certificate files": sorted(os.listdir(CERTIFICATES)) if CERTIFICATES.is_dir() else [],
        "stacks": sorted(row["name"] for row in rows("containers.stack.list")),
        "publications": sorted(sql("select domain from containers_publication")),
        "applications": sorted(row["name"] for row in rows("containers.app.list")),
    }


def made(baseline):
    now = inventory()
    return {kind: sorted(set(found) - set(baseline[kind])) for kind, found in now.items()}


def made_is_whole(number, what, found, kinds):
    for kind in kinds:
        check(number, f"{kind} {what}", found[kind], f"{found[kind]}", "none")


def gone(number, baseline, kinds, listed):
    def clean():
        found = made(baseline)
        return all(not set(found[kind]) - listed.get(kind, set()) for kind in kinds)

    eventually(420, clean, pause=10)
    found = made(baseline)
    for kind in kinds:
        rest = sorted(set(found[kind]) - listed.get(kind, set()))
        named = sorted(set(found[kind]) & listed.get(kind, set()))
        check(number, f"{kind} of the application after the removal", not rest,
              f"left and named in the answer: {named}" if named else "none", f"left: {rest}")


def app_row(app_id):
    found = sql(
        "select state, step, setup_done::int, port, coalesce(options->>'ordered', '') "
        f"from containers_app where id = '{app_id}'")
    if not found:
        raise Stop("the application has no row")
    state, step, setup_done, port, ordered = found[0].split("|")
    return {"state": state, "step": step, "setup_done": setup_done == "1", "port": int(port),
            "ordered": ordered}


def panel_pid():
    return run("systemctl", "show", "--value", "--property", "MainPID", "keel.service").stdout.strip()


def restart_when(app_id, label, wanted):
    def reached():
        row = app_row(app_id)
        if row["state"] != "installing":
            return ("over", row)
        return ("now", row) if wanted(row) else None

    found = eventually(2400, reached, pause=0.2)
    if found is None or found[0] != "now":
        check("Z1", f"the panel is restarted in the middle of {label}", False, "",
              f"that moment was never seen, the installation is {found and found[1]}")
        return
    row = found[1]
    operation = ask("task.get", {"id": row["ordered"]})["state"] if row["ordered"] else "none"
    earlier = panel_pid()
    run("systemctl", "restart", "keel.service")
    back = eventually(180, lambda: rows("containers.app.list") is not None, pause=1)
    after = panel_pid()
    seen = (f"at step {row['step']}, setup done {row['setup_done']}, the operation of the stack "
            f"{operation}; pid {earlier} became {after}")
    check("Z1", f"the panel is restarted in the middle of {label}",
          back and after not in (earlier, "0") and operation == "running", seen,
          f"the panel answers again: {bool(back)}, {seen}")


def ended(app_id, seconds):
    def over():
        found = ask("containers.app.get", {"id": app_id})
        return found if found["state"] in ("running", "failed", "kept") else None

    found = eventually(seconds, over, pause=3)
    if found is None:
        raise Stop(f"the application did not come to an end within {seconds}s")
    return found


def reason(found):
    error = found.get("error") or {}
    return f"{found['state']} at step {found['step']}: {json.dumps(error)}"


def certified(app_id):
    def issued():
        found = ask("containers.app.get", {"id": app_id})
        certificate = found["certificate"] or {}
        return found if certificate.get("state") == "issued" else None

    found = eventually(600, issued, pause=5)
    seen = found or ask("containers.app.get", {"id": app_id})
    must("T1", "the certificate of the domain from the ACME server of the stand",
         found and found["url"] == f"https://{DOMAIN}"
         and found["signIn"] == f"https://{DOMAIN}{manifest()['publish']['signIn']}",
         found and f"issued, the card leads to {found['signIn']}",
         f"certificate {seen['certificate']}, url {seen['url']}")
    Web().get("/")
    emit("ok", "T1", "HTTPS of the domain through the panel site",
         "the chain verifies against the root of the ACME server alone")
    return found


def journal_of_the_units(*argv):
    wanted = [word for unit in UNITS for word in ("--unit", unit)]
    journal = run("journalctl", "--no-pager", *argv, *wanted).stdout
    log(journal)
    return journal


def tell_the_journal(number):
    journal = journal_of_the_units("--lines", "400")
    telling = [line for line in journal.splitlines()
               if re.search(r"(?i)error|refus|toomanyrequests|rate exceeded|denied", line)]
    emit("note", number, "the journal of the engine and the agent about it",
         " // ".join(line[-500:] for line in telling[-6:]) or "no line that tells why")


def offered():
    return [one for one in ask("containers.app.catalog") if one["id"] == APP][0]


def order(offer, user):
    return ask("containers.app.install", {
        "app": APP, "domain": DOMAIN, "user": user,
        "fields": {field["name"]: FIELDS[field["name"]] for field in offer["fields"]},
        "letsEncrypt": True,
    })["id"]


def install(app, observer, probe):
    offer = offered()
    must("A1", "containers.app.catalog", offer["fits"],
         f"offers {offer['name']} {offer['version']}, it fits", f"{offer.get('whyNot')}")
    proposed = ask("containers.app.defaults", {"app": APP})
    must("A1", "containers.app.defaults",
         proposed["user"] and proposed["name"] == APP and not proposed["blockers"],
         f"one hosting user, the name {proposed['name']}, no blockers, warnings "
         f"{proposed['warnings']}", json.dumps(proposed))
    must("C0", "the domain before the installation", not domain_answers(),
         "no answer of the application", "something answers as the application")
    observer.start()
    probe.start()
    started = time.monotonic()
    app_id = order(offer, proposed["user"])
    probe.port = app_row(app_id)["port"]
    refused("A3", "containers.app.password before the installation ended",
            "containers.app.error.password_not_yet", "containers.app.password", {"id": app_id})
    restart_when(app_id, "the first phase",
                 lambda row: row["step"] == "setup" and not row["setup_done"] and observer.services)
    restart_when(app_id, "the second phase",
                 lambda row: row["step"] == "start" and "web" in observer.services)
    found = ended(app_id, 2400)
    check("Z2", "the installation goes to its end after two restarts of the panel",
          found["state"] == "running",
          f"running {int(time.monotonic() - started)}s after the call, the pulls included",
          reason(found))
    if found["state"] != "running":
        tell_the_journal("Z2")
        ask("containers.app.retry", {"id": app_id})
        found = ended(app_id, 2400)
        must("Z3", "containers.app.retry of the broken installation", found["state"] == "running",
             "running", reason(found))
    certified(app_id)
    eventually(120, lambda: probe.domain_answered and probe.port_answered, pause=1)
    observer.stop()
    probe.stop()
    return app_id, probe.port


def order_of_the_phases(app, observer, probe):
    must("S2", "the one-off service setup", observer.setup is not None, "ended with 0",
         f"no run that ended with 0 was seen, {observer.failures} looks failed")
    check("S2", "the apply waited for the end of setup",
          observer.done_started is not None and observer.done_started >= observer.setup,
          "the service done started after it", f"done started {observer.done_started}")
    check(app.number, f"the installation of {APP} in the image", app.setup_log in observer.setup_log,
          f"its log says {app.setup_log!r}", f"its log does not say {app.setup_log!r}")
    before_admin = len([at for at in probe.tried if at < observer.setup])
    check("C1", "the port before the administrator exists",
          before_admin > 0 and probe.port_answered is not None
          and probe.port_answered > observer.setup
          and (observer.published is None or observer.published > observer.setup),
          f"{before_admin} connections refused before setup ended, the first answer "
          f"{(probe.port_answered or 0) - observer.setup:.1f}s after it",
          f"tried {before_admin} times, setup ended {observer.setup}, the port answered "
          f"{probe.port_answered}, a port was published {observer.published}")
    check("C2", "the domain before the administrator exists",
          probe.domain_answered is not None and probe.domain_answered > observer.setup,
          f"no answer of the application, the first one "
          f"{(probe.domain_answered or 0) - observer.setup:.1f}s after setup ended",
          f"setup ended {observer.setup}, the domain answered {probe.domain_answered}")
    check("S4", "the web service was made after the administrator",
          observer.web_created is not None and observer.web_created > observer.setup,
          "after setup ended", f"made {observer.web_created}, setup ended {observer.setup}")
    names = sorted(service_of(name) for name in container_names())
    check("S4", "the one-off services of the first phase", names == sorted(app.services),
          "their containers are gone", f"the containers are {names}")
    if "db" in app.services:
        check("S4", "the database between the phases", len(observer.ids.get("db", ())) == 1,
              "the same container", f"{len(observer.ids.get('db', ()))} containers were seen")


def password_is_shown_once(app_id):
    waiting = ask("containers.app.get", {"id": app_id})["passwordWaiting"]
    given = HIDDEN.get("ADMIN_PASSWORD")
    shown = ask("containers.app.password", {"id": app_id})
    HIDDEN["ADMIN_PASSWORD"] = shown["password"]
    check("A4", "containers.app.password after the installation",
          waiting and shown["login"] == LOGIN and given == shown["password"],
          "the login of the form and the password the setup was given",
          f"waiting {waiting}, login {shown['login']}, the same as given {given == shown['password']}")
    refused("A4", "containers.app.password a second time",
            "containers.app.error.password_gone", "containers.app.password", {"id": app_id})
    now_waiting = ask("containers.app.get", {"id": app_id})["passwordWaiting"]
    check("A4", "the card after the password was shown", now_waiting is False,
          "nothing is waiting", f"passwordWaiting {now_waiting}")


def keep_and_bring_back(app, app_id, port, baseline, state):
    refused("D1", "containers.app.remove with data and a wrong domain",
            "containers.app.error.confirm", "containers.app.remove",
            {"id": app_id, "data": True, "confirm": "wrong.example.com"})
    before = made(baseline)
    made_is_whole("D0", "made by the installation", before, before)
    answer = ask("containers.app.remove", {"id": app_id, "data": False})
    task = task_ends(answer["task"]["id"], 900)
    must("D1", "containers.app.remove keeping the data", task["state"] == "done", "done",
         json.dumps(task.get("error")))
    named = {one["name"] for one in answer["left"] if one["kind"] == "volume"}
    images = [one["name"] for one in answer["left"] if one["kind"] == "image"]
    check("D1", "what the answer names as left",
          set(before["volumes"]) <= named and len(images) == len(before["images"]),
          f"volumes {sorted(named)}, images {sorted(images)}", json.dumps(answer["left"]))
    gone("D2", baseline, ("containers", "networks", "sites", "certificates",
                          "nginx files of the domain", "certificate files", "stacks",
                          "publications"), {})
    now = made(baseline)
    check("D2", "the volumes and the images after the removal keeping the data",
          now["volumes"] == before["volumes"] and now["images"] == before["images"],
          "all there", f"volumes {now['volumes']}, images {now['images']}")
    kept = ask("containers.app.get", {"id": app_id})
    check("D2", "the card of the removed application", kept["state"] == "kept" and kept["canRetry"],
          "kept, can be brought back", f"{reason(kept)}, canRetry {kept['canRetry']}")
    check("D2", "the port and the domain after the removal",
          not port_open(port) and not domain_answers(), "nothing answers as the application",
          f"port {port_open(port)}, domain {domain_answers()}")

    observer = Observer()
    observer.start()
    ask("containers.app.retry", {"id": app_id})
    found = ended(app_id, 1800)
    observer.stop()
    must("B1", "containers.app.retry brings the application back", found["state"] == "running",
         "running", reason(found))
    check("B1", "the return runs without the first phase",
          "web" in observer.services and not {"setup", "prepare", "done"} & set(observer.services),
          f"only {sorted(observer.services)} were seen", f"seen: {sorted(observer.services)}")
    certified(app_id)
    must("P4", "the health check of web after the return", eventually(300, web_is_healthy),
         "healthy", "not healthy within 5 minutes")
    app.signed_in()
    app.read(state, "after the removal and the return")


def address_of_the_server():
    return json.loads(run("ip", "-json", "route", "get", NOWHERE).stdout)[0]["prefsrc"]


def open_to_others():
    published = engine("port", container_of("web")).stdout.splitlines()
    return sorted(line.strip() for line in published if " -> 127.0.0.1:" not in line)


def save_by_hand(app_id, old, new):
    stack = ask("containers.stack.get", {"id": ask("containers.app.get", {"id": app_id})["stack"]})
    if old not in stack["file"]:
        raise Stop(f"the text of the stack has no {old}")

    def given(kind, value):
        return [{"name": one["name"], value: one[value], "secret": one["secret"]}
                for one in stack[kind]]

    ask("containers.stack.save", {
        "server": stack["server"], "name": stack["name"], "stack": stack["id"],
        "revision": stack["revision"], "file": stack["file"].replace(old, new, 1),
        "variables": given("variables", "value"), "files": given("files", "content"),
    })
    planned = ask("containers.stack.plan", {"id": stack["id"]})
    if not planned["plan"]:
        raise Stop(f"the stack changed by hand cannot be applied: {json.dumps(planned['checked'])}")
    return {"id": stack["id"], "revision": planned["revision"], "plan": planned["plan"]}


def apply_by_hand(number, order, wanted):
    task = task_ends(ask("containers.stack.apply", {**order, "open": True})["task"]["id"], 900)
    must(number, "containers.stack.apply of the text changed by hand", task["state"] == "done",
         "done", json.dumps(task.get("error")))
    found = open_to_others()
    must(number, "the ports open to others after the apply", found == wanted, f"{found}",
         f"{found}, not {wanted}")


def goes_and_returns(number, app_id, baseline, wanted):
    task = task_ends(ask("containers.app.remove", {"id": app_id, "data": False})["task"]["id"], 900)
    must(number, "containers.app.remove of the application changed by hand",
         task["state"] == "done", "done", json.dumps(task.get("error")))
    gone(number, baseline, ("containers", "sites", "certificates", "publications"), {})
    ask("containers.app.retry", {"id": app_id})
    found = ended(app_id, 1800)
    must(number, "containers.app.retry of the application changed by hand",
         found["state"] == "running", "running", reason(found))
    found = open_to_others()
    check(number, "the ports open to others after the return", found == wanted, f"{found}",
          f"{found}, not {wanted}")
    certified(app_id)


def port_by_hand(app, app_id, baseline, state):
    address = address_of_the_server()
    more = f'{OWN_PORT}, "{address}:{BY_HAND}:{BY_HAND}"'
    wanted = [f"{BY_HAND}/tcp -> {address}:{BY_HAND}"]
    order = save_by_hand(app_id, OWN_PORT, more)
    refused("B2", "an apply that opens a port without a consent", "containers.stack.error.opens",
            "containers.stack.apply", order)
    apply_by_hand("B2", order, wanted)
    goes_and_returns("B2", app_id, baseline, wanted)
    apply_by_hand("B3", save_by_hand(app_id, more, OWN_PORT), [])
    goes_and_returns("B3", app_id, baseline, [])
    app.signed_in()
    app.read(state, "after the returns with the ports changed by hand")


def before():
    PRIVATE.mkdir(mode=0o700, exist_ok=True)
    app = APPS[APP]()
    canary = journal_canary()
    baseline = inventory()
    check("D0", "the server before the installation",
          not baseline["containers"] and not baseline["volumes"] and not baseline["images"]
          and not baseline["sites"] and not baseline["certificates"],
          "no container, volume, image of the application, site or certificate", json.dumps(baseline))
    watcher = Watcher("installation")
    observer = Observer()
    probe = Probe()
    try:
        app_id, port = install(app, observer, probe)
        order_of_the_phases(app, observer, probe)
        must("P4", "the health check of web", eventually(300, web_is_healthy), "healthy",
             "not healthy within 5 minutes")
        password_is_shown_once(app_id)
        every_password_is_known("installation")
        listed = [(row["id"], row["state"]) for row in rows("containers.app.list")]
        check("A5", "containers.app.list", listed == [(app_id, "running")], "one, running",
              f"{listed}")
        state = {"app": app_id, "port": port, "baseline": baseline}
        app.signed_in()
        app.closed(port)
        app.write(state)
        app.files()
        running_logs = logs_of_containers("running")
        keep_and_bring_back(app, app_id, port, baseline, state)
        if app.has_port_by_hand:
            port_by_hand(app, app_id, baseline, state)
        state["hidden"] = HIDDEN
        STATE.write_text(json.dumps(state), encoding="utf-8")
        STATE.chmod(0o600)
        search(app, "before the reboot", canary,
               {"setup": observer.setup_log, **running_logs, **logs_of_containers("returned")})
    finally:
        if observer.is_alive():
            observer.stop()
        if probe.is_alive():
            probe.stop()
        observer.tell_peaks()
        watcher.judge()


def after():
    state = json.loads(STATE.read_text(encoding="utf-8"))
    HIDDEN.update(state["hidden"])
    app = APPS[APP]()
    app_id, port, baseline = state["app"], state["port"], state["baseline"]
    hosts = Path("/etc/hosts")
    if DOMAIN not in hosts.read_text(encoding="utf-8"):
        with open(hosts, "a", encoding="utf-8") as handle:
            handle.write(f"127.0.0.1 {DOMAIN}\n")
    canary = journal_canary()
    watcher = Watcher("after the reboot")
    try:
        booted = time.time() - float(Path("/proc/uptime").read_text().split()[0])
        healthy = eventually(600, web_is_healthy)
        must("R1", "web after the reboot", healthy,
             f"healthy {int(time.time() - booted)}s after the boot, started by nobody here",
             "not healthy within 10 minutes")
        down = [one for one in app.services
                if not (inspect_service(one) or {}).get("State", {}).get("Running")]
        check("R1", "the services after the reboot", not down, "all running", f"down: {down}")

        def ran_again():
            entries = inspect_service("web")["State"]["Health"].get("Log") or []
            return any(moment(entry["Start"]) >= booted for entry in entries)

        check("P4", "the health checks after the reboot", eventually(120, ran_again), "run again",
              "no run since the boot")
        found = eventually(120, lambda: ask("containers.app.get", {"id": app_id}))
        check("R1", "the application after the reboot",
              found["state"] == "running" and (found["certificate"] or {}).get("state") == "issued",
              "running, the certificate issued", f"{reason(found)} {found['certificate']}")
        app.signed_in()
        app.read(state, "after the reboot")
        service_logs = logs_of_containers("rebooted")

        before_removal = made(baseline)
        made_is_whole("D0", "of the application before the removal with data", before_removal,
                      before_removal)
        users = {row["repository"]: row["containers"] for row in rows("containers.image.list")}
        members = [(row["name"], row["project"]) for row in rows("containers.container.list")]
        answer = ask("containers.app.remove", {"id": app_id, "data": True, "confirm": DOMAIN})
        left = answer["left"]
        if left:
            emit("note", "D3", "the users of the images and the containers as the panel lists them",
                 f"images {json.dumps(users)}; containers with their stack {json.dumps(members)}")
        check("D3", "what the answer of the removal with data names as left", not left,
              "nothing, no other container needs any of it", json.dumps(left))
        task = task_ends(answer["task"]["id"], 900)
        must("D3", "containers.app.remove with data", task["state"] == "done", "done",
             json.dumps(task.get("error")))
        listed = {
            "volumes": {one["name"] for one in left if one["kind"] == "volume"},
            "images": {ref for ref in image_refs() for one in left
                       if one["kind"] == "image" and one["name"].split(":")[0] in ref},
        }
        gone("D4", baseline, tuple(before_removal), listed)
        refused("D4", "containers.app.get of the removed application", "keel.error.not_found",
                "containers.app.get", {"id": app_id})
        check("D4", "the port and the domain after the removal with data",
              not port_open(port) and not domain_answers(), "nothing answers as the application",
              f"port {port_open(port)}, domain {domain_answers()}")
        search(app, "after the reboot and the removal", canary, service_logs)
    finally:
        watcher.judge()


def registries():
    named = {ref.split("/")[0] for ref in image_refs()}
    if "docker.io" in named:
        named.add("registry-1.docker.io")
    return sorted(named | {MIRROR})


class Blocked:
    def __enter__(self):
        self.hosts = HOSTS.read_text(encoding="utf-8")
        run("ip", "route", "add", "unreachable", f"{NOWHERE}/32")
        with open(HOSTS, "a", encoding="utf-8") as handle:
            handle.writelines(f"{NOWHERE} {name}\n" for name in registries())
        time.sleep(6)
        return self

    def __exit__(self, *_):
        HOSTS.write_text(self.hosts, encoding="utf-8")
        run("ip", "route", "del", "unreachable", f"{NOWHERE}/32")
        time.sleep(6)


def pulls_are_blocked(turn):
    present = inventory()["images"]
    must("G1", f"the images of the application, {turn}", not present, "none is pulled",
         f"already there: {present}")
    for ref in image_refs():
        found = engine("pull", ref, checked=False, timeout=600)
        answer = " ".join(found.stderr.split())[-400:]
        must("G1", f"a pull of {ref.split('@')[0]} by hand under the block, {turn}",
             found.returncode != 0 and NOWHERE in found.stderr, f"fails: {answer}",
             f"exit {found.returncode}: {answer}")


def the_card_in_russian(app_id, english, image):
    ask("keel.principal.create", {"login": RUSSIAN, "level": "admin", "lang": "ru"})
    error = ask("containers.app.get", {"id": app_id}, login=RUSSIAN)["error"] or {}
    text = error.get("text", "")
    check("G2", "the text of the error for a user who reads Russian",
          re.search("[\u0400-\u04ff]", text) and text != english and image in text, text,
          json.dumps(error))


def fails_without_the_registry(baseline, turn):
    since = int(time.time())
    offer = offered()
    app_id = order(offer, ask("containers.app.defaults", {"app": APP})["user"])
    port = app_row(app_id)["port"]
    found = ended(app_id, 900)
    error = found.get("error") or {}
    named = {compose(file)["services"][service]["image"].partition("@")[0]
             for file in ("setup.yaml", "compose.yaml")
             for service in compose(file)["services"]}
    must("G2", f"the installation without the registry, {turn}",
         found["state"] == "failed" and error.get("key") == "containers.app.error.image_unavailable"
         and error.get("params", {}).get("image") in named
         and error["params"]["image"] in error.get("text", ""),
         f"failed at step {found['step']}, {error.get('key')}: {error.get('text')}",
         reason(found))
    emit("note", "G2", f"the error of containers.app.get, {turn}",
         json.dumps(error, ensure_ascii=False))
    tell_the_journal("G3")
    journal = journal_of_the_units("--since", f"@{since}")
    telling = [line[-700:] for line in journal.splitlines() if NOWHERE in line]
    emit("note", "G3", f"the journal line with the answer of the registry, {turn}",
         telling[-1] if telling else "neither the engine nor the agent logged it")

    left = made(baseline)
    for kind, names in left.items():
        emit("note", "G4", f"{kind} left by the failed installation, {turn}",
             ", ".join(names) or "none")
    emit("note", "G4", f"all images of the engine, {turn}",
         " ".join(engine("images", "--quiet").stdout.split()) or "none")
    emit("note", "G4", f"the records of the panel, {turn}", ", ".join(sql(
        "select 'application ' || name || ' ' || state || ' at ' || step from containers_app "
        "union all select 'publication ' || domain from containers_publication "
        "union all select 'site ' || domain from hosting_site")) or "none")
    for kind in ("containers", "images", "sites", "certificates", "nginx files of the domain",
                 "certificate files", "publications"):
        check("G4", f"{kind} after the failed installation, {turn}", not left[kind], "none",
              f"{left[kind]}")
    check("G4", f"the port and the domain after the failed installation, {turn}",
          not port_open(port) and not domain_answers(), "nothing answers",
          f"port {port_open(port)}, domain {domain_answers()}")
    return app_id, error


def removed_with_data(number, app_id, baseline, turn):
    port = app_row(app_id)["port"]
    answer = ask("containers.app.remove", {"id": app_id, "data": True, "confirm": DOMAIN})
    check(number, f"what the answer of the removal with data names as left, {turn}",
          not answer["left"], "nothing", json.dumps(answer["left"]))
    task = task_ends(answer["task"]["id"], 900)
    must(number, f"containers.app.remove with data, {turn}", task["state"] == "done", "done",
         json.dumps(task.get("error")))
    gone(number, baseline, tuple(baseline), {})
    refused(number, f"containers.app.get of the removed application, {turn}",
            "keel.error.not_found", "containers.app.get", {"id": app_id})
    check(number, f"the port and the domain after the removal with data, {turn}",
          not port_open(port) and not domain_answers(), "nothing answers",
          f"port {port_open(port)}, domain {domain_answers()}")


def registry():
    PRIVATE.mkdir(mode=0o700, exist_ok=True)
    baseline = inventory()
    must("G0", "the server before the installation",
         not any(baseline[kind] for kind in
                 ("containers", "volumes", "images", "sites", "certificates")),
         "no container, volume, image of the application, site or certificate",
         json.dumps(baseline))

    turn = "first round"
    with Blocked():
        pulls_are_blocked(turn)
        app_id, error = fails_without_the_registry(baseline, turn)
        the_card_in_russian(app_id, error["text"], error["params"]["image"])
    ask("containers.app.retry", {"id": app_id})
    found = ended(app_id, 2400)
    must("G5", "containers.app.retry once the registry answers again", found["state"] == "running",
         "running", reason(found))
    certified(app_id)
    check("G5", "the domain after the retry", eventually(300, domain_answers),
          "the application answers", "nothing answers as the application")
    removed_with_data("G6", app_id, baseline, turn)

    turn = "second round"
    with Blocked():
        pulls_are_blocked(turn)
        app_id, _ = fails_without_the_registry(baseline, turn)
        removed_with_data("G7", app_id, baseline, turn)


def process_of(pid):
    base = Path("/proc") / pid
    status = dict(
        line.split(":", 1) for line in (base / "status").read_text().splitlines() if ":" in line
    )
    facts = {key: status.get(key, "").split() for key in ("State", "Uid", "Gid", "CapEff", "Seccomp")}
    line = (base / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")[:200]
    wait = (base / "wchan").read_text()
    return f"pid {pid}: {line} | {facts} | wchan {wait}"


def diagnose(name):
    seen = inspect(name)
    if seen is None:
        return
    say(f"{name}: {json.dumps(seen['State'])[-1500:]}")
    host = seen.get("HostConfig", {})
    kept = ("CapAdd", "CapDrop", "SecurityOpt", "UsernsMode", "Memory", "PidsLimit", "Tmpfs")
    say(f"{name}: {json.dumps({key: host.get(key) for key in kept})}")
    say(f"{name}: {logs_of(name)[-6000:]}")
    pid = seen["State"].get("Pid")
    if seen["State"].get("Running") and pid:
        say(f"{name}: {process_of(str(pid))}")


def main():
    LOGS.mkdir(parents=True, exist_ok=True)
    try:
        {"before": before, "after": after, "registry": registry}[PHASE]()
    except Exception as error:
        log(traceback.format_exc())
        emit("FAIL", "E0", f"the phase {PHASE}", f"{type(error).__name__}: {error}")
        for name in container_names():
            try:
                diagnose(name)
            except (OSError, subprocess.SubprocessError, Stop, ValueError, KeyError) as error_of_it:
                say(f"{name}: no diagnosis: {error_of_it!r}")
        say(run("dmesg", checked=False).stdout[-4000:])
        say(run("journalctl", "--boot", "--no-pager", "--lines", "300", "--unit", "keel.service",
                "--unit", "keel-privileged.service", "--unit", "keel-containers.service",
                "--unit", "keel-podman.service", "--unit", "docker.service", "--unit",
                "nginx.service", "--unit", "stand-pebble.service", checked=False).stdout)
        sys.exit(1)


main()
