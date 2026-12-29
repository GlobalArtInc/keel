import base64
import http.client
import json
import os
import pwd
import re
import secrets
import socket
import string
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from pathlib import Path
from urllib.parse import urlencode, urlsplit

import yaml

ROOT = Path(__file__).resolve().parent
OUT = ROOT / "out"
LOGS = OUT / "logs"
PRIVATE = Path("/root/stand-private")
STATE = PRIVATE / "state.json"
DOMAIN = "app.example.com"
PORT = 20000
LOGIN = "keeper"
EMAIL = "keeper@example.com"
TITLE = "Keel stand"
WRONG = "wrong-password-of-the-stand"
INTRUDER = "Intruder-password-of-the-stand-1"
ALPHABET = string.ascii_letters + string.digits
PAYLOAD = ("keel stand payload\n" * 170000).encode()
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

PHASE = sys.argv[1]
APP = sys.argv[2]
HIDDEN = {}


class Stop(Exception):
    pass


class Refused(Exception):
    def __init__(self, func, error):
        super().__init__(f"{func}: {error.get('key')} {json.dumps(error.get('params', {}))}")


def redact(text):
    for name, value in HIDDEN.items():
        text = text.replace(value, f"<{name}>")
    return text


def log(text):
    with open(LOGS / f"app-{PHASE}.log", "a", encoding="utf-8") as handle:
        handle.write(redact(text) + "\n")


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
    return held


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


def eventually(seconds, probe, pause=2):
    deadline = time.monotonic() + seconds
    while True:
        try:
            found = probe()
        except (OSError, http.client.HTTPException, Refused, Stop, ValueError, KeyError, TypeError) as error:
            log(f"not yet: {error!r}")
            found = None
        if found:
            return found
        if time.monotonic() > deadline:
            return None
        time.sleep(pause)


def ask(func, params=None):
    keel = pwd.getpwnam("keel")
    request = json.dumps({"func": func, "params": params or {}}) + "\n"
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


def told(task):
    error = task.get("error") or {}
    return f"the task is {task['state']}: {error.get('key')} {json.dumps(error.get('params', {}))}"


def text_of(name):
    return (ROOT / "catalog" / APP / name).read_text(encoding="utf-8")


def manifest():
    return yaml.safe_load(text_of("app.yaml"))


def new_values():
    fields = {"adminLogin": LOGIN, "adminEmail": EMAIL, "title": TITLE}
    values = {}
    hidden = {}
    for name, variable in manifest()["variables"].items():
        source = variable["from"]
        if source == "domain":
            values[name] = DOMAIN
        elif source == "port":
            values[name] = str(PORT)
        elif source == "field":
            values[name] = fields[variable["field"]]
        else:
            values[name] = "".join(secrets.choice(ALPHABET) for _ in range(variable["length"]))
            hidden[name] = values[name]
    return values, hidden


def saved_from(file_name, values, hidden):
    file = text_of(file_name)
    referenced = set(re.findall(r"(?<!\$)\$\{?([A-Za-z_]\w*)", file))
    variables = [
        {"name": name, "value": values[name], "secret": name in hidden}
        for name in values
        if name in referenced
    ]
    files = [
        {"name": one["name"], "content": text_of(one["name"]), "secret": False}
        for one in manifest()["files"]
        if f"./{one['name']}:" in file
    ]
    return file, variables, files


def save_and_apply(server, name, file, variables, files, stack=None, seconds=2400):
    params = {
        "server": server,
        "name": name,
        "file": file,
        "variables": variables,
        "files": files,
    }
    if stack is not None:
        params["stack"] = stack["id"]
        params["revision"] = stack["revision"]
    saved = ask("containers.stack.save", params)
    if not saved["checked"]["applicable"]:
        log(f"containers.stack.save: {json.dumps(saved['checked'])}")

    def begin():
        plan = ask("containers.stack.plan", {"id": saved["id"]})
        if not plan["plan"]:
            log(f"containers.stack.plan: {json.dumps(plan['checked'])}")
            return None
        return ask(
            "containers.stack.apply",
            {"id": saved["id"], "revision": plan["revision"], "plan": plan["plan"]},
        )

    begun = eventually(180, begin, pause=5)
    if begun is None:
        raise Stop(f"the stack {name} could not be applied; see the log")
    task = task_ends(begun["task"]["id"], seconds)
    return {"id": saved["id"], "revision": saved["revision"]}, task


def inspect(name):
    found = run("podman", "inspect", "--type", "container", name, checked=False)
    return json.loads(found.stdout)[0] if found.returncode == 0 else None


def container_names():
    return run("podman", "ps", "--all", "--format", "{{.Names}}").stdout.split()


def service_of(name):
    found = re.fullmatch(f"{APP}-(.+)-[0-9a-z]{{26}}", name)
    return found[1] if found else name


def container_of(service):
    found = [name for name in container_names() if service_of(name) == service]
    return found[0] if len(found) == 1 else f"{APP}-{service}"


def inspect_service(service):
    return inspect(container_of(service))


def volume_names():
    return sorted(run("podman", "volume", "ls", "--quiet").stdout.split())


def exec_in(service, *argv, user=None, timeout=300, checked=True):
    who = ["--user", user] if user else []
    return run("podman", "exec", *who, container_of(service), *argv, timeout=timeout, checked=checked)


def logs_of_containers(label):
    found = {}
    for name in container_names():
        taken = run("podman", "logs", name, checked=False)
        found[name] = taken.stdout + taken.stderr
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
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
        )
        self.process.stdin.write(json.dumps({**HIDDEN, "CANARY": self.canary}))
        self.process.stdin.close()
        if self.process.stdout.readline().strip() != "watching":
            raise Stop("the watcher of command lines did not start")
        run(sys.executable, "-I", "-c", "import time; time.sleep(2)", self.canary)

    def judge(self):
        self.process.terminate()
        self.process.wait(timeout=60)
        found = json.loads(self.report.read_text(encoding="utf-8"))
        hits = found["hits"]
        check("X0", f"the watcher of command lines, {self.label}", "CANARY" in hits,
              f"it saw the canary, {found['scans']} passes as nobody", "it did not see the canary")
        leaks = {name: lines for name, lines in hits.items() if name != "CANARY"}
        check("X1", f"passwords in /proc/*/cmdline, {self.label}", not leaks,
              "none", f"seen: {json.dumps(leaks)}")


class Probe(threading.Thread):
    def __init__(self):
        super().__init__(daemon=True)
        self.over = threading.Event()
        self.answered = 0
        self.tried = 0

    def run(self):
        while not self.over.is_set():
            with socket.socket() as link:
                link.settimeout(2)
                if link.connect_ex(("127.0.0.1", PORT)) == 0:
                    self.answered += 1
            self.tried += 1
            self.over.wait(0.2)


class Peaks(threading.Thread):
    def __init__(self):
        super().__init__(daemon=True)
        self.over = threading.Event()
        self.found = {}

    def run(self):
        while not self.over.is_set():
            listed = subprocess.run(
                ["podman", "ps", "--quiet"], capture_output=True, text=True, check=False
            ).stdout.split()
            for one in listed:
                seen = inspect(one)
                if seen is None:
                    continue
                path = Path("/sys/fs/cgroup") / seen["State"].get("CgroupPath", "").lstrip("/")
                try:
                    peak = int((path / "memory.peak").read_text())
                except (OSError, ValueError):
                    continue
                name = seen["Name"]
                self.found[name] = max(peak, self.found.get(name, 0))
            self.over.wait(3)

    def tell(self):
        self.over.set()
        self.join(timeout=60)
        for name, peak in sorted(self.found.items()):
            emit("note", "M", f"the memory peak of {service_of(name)}", f"{peak // (1 << 20)} MiB")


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
        sent = {"Host": DOMAIN, "X-Forwarded-Proto": "https"}
        if self.cookies:
            sent["Cookie"] = "; ".join(f"{name}={value}" for name, value in self.cookies.items())
        if password is not None:
            pair = base64.b64encode(f"{login}:{password}".encode()).decode()
            sent["Authorization"] = f"Basic {pair}"
        sent.update(headers or {})
        link = http.client.HTTPConnection("127.0.0.1", PORT, timeout=120)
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


def owner(service, path):
    return exec_in(service, "stat", "-c", "%u:%g", path).stdout.strip()


def owned_by(service, path, wanted):
    found = owner(service, path)
    check("P3", f"the owner of {path} inside {service}", found == wanted, found,
          f"{found}, not {wanted}")


def owner_on_server(volume):
    point = run("podman", "volume", "inspect", "--format", "{{.Mountpoint}}", volume).stdout.strip()
    names = sorted(os.listdir(point))[:1]
    status = os.stat(os.path.join(point, names[0]) if names else point)
    emit("note", "P3", f"the owner of the files of {volume} as the server counts",
         f"{status.st_uid}:{status.st_gid}")


class Wordpress:
    services = ("db", "web")
    number = "P1"
    setup_log = "successfully copied"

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
        must("W2", "the administrator signs in with the generated password",
             entered and dashboard.status == 200 and "Dashboard" in dashboard.text(),
             "the dashboard answers", f"sign-in {entered}, the dashboard {dashboard.status}")
        nonce = web.get("/wp-admin/admin-ajax.php?action=rest-nonce").text().strip()
        return web, {"X-WP-Nonce": nonce}

    def closed(self):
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

    def read(self, state):
        post = Web().get(f"/?rest_route=/wp/v2/posts/{state['post']}")
        media = Web().get(state["media"])
        check("R2", "the article and the file after the reboot",
              post.status == 200 and "keel-stand-post" in post.text() and media.body == PAYLOAD,
              "both there, the file byte for byte",
              f"the article {post.status}, the file {media.status} of {len(media.body)} bytes")

    def files(self):
        owned_by("web", "/var/www/html/wp-config.php", "33:33")
        owned_by("db", "/var/lib/mysql/ibdata1", "999:999")
        owner_on_server(f"{APP}_site")
        limit = exec_in("web", "php", "-r", "echo ini_get('upload_max_filesize');").stdout.strip()
        check("W5", "limits.ini", limit == "100M", "PHP takes uploads of 100M", f"the limit is {limit}")


class Nextcloud:
    services = ("db", "redis", "web", "cron")
    number = "P2"
    setup_log = "Initializing nextcloud"

    def ocs(self, path, password, login=LOGIN):
        return Web().get(path, headers={"OCS-APIRequest": "true"}, password=password, login=login)

    def signed_in(self):
        found = self.ocs("/ocs/v1.php/cloud/user?format=json", HIDDEN["ADMIN_PASSWORD"])
        data = found.json()["ocs"]["data"] if found.status == 200 else {}
        must("W2", "the administrator signs in with the generated password",
             data.get("id") == LOGIN and "admin" in data.get("groups", []),
             "a member of the group admin", f"answers {found.status}")

    def closed(self):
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
        stranger = Web().get("/index.php/login", headers={"Host": "stranger.example.org"})
        check("W3", "a request for a domain that is not trusted", stranger.status == 400,
              "refused", f"answers {stranger.status}")

    def write(self, state):
        found = self.ocs("/ocs/v2.php/cloud/capabilities?format=json", HIDDEN["ADMIN_PASSWORD"])
        files = found.json()["ocs"]["data"]["capabilities"]["files"]
        size = files.get("chunked_upload", {}).get("max_size")
        check("W5", "the chunk of an upload", size == 50 * 1024 * 1024, "50 MiB", f"{size}")
        put = Web().request("PUT", f"/remote.php/dav/files/{LOGIN}/keel.txt", body=PAYLOAD,
                            password=HIDDEN["ADMIN_PASSWORD"])
        must("W4", "a file of 3 MiB is written", put.status in (201, 204),
             "over WebDAV", f"answers {put.status}")

    def read(self, state):
        found = Web().get(f"/remote.php/dav/files/{LOGIN}/keel.txt",
                          password=HIDDEN["ADMIN_PASSWORD"])
        check("R2", "the file after the reboot", found.status == 200 and found.body == PAYLOAD,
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
            found = exec_in("web", "php", "/var/www/html/occ", "config:app:get", "core", "lastcron",
                            user="www-data", checked=False).stdout.strip()
            return found if found.isdigit() and int(found) > 0 else None

        check("P3", "busybox crond runs the job as www-data", eventually(420, ran, pause=15),
              "lastcron is set", "no run within 7 minutes")


class Gitea:
    services = ("web",)
    number = "P0"
    setup_log = "successfully created"

    def signed_in(self):
        found = Web().get("/api/v1/user", password=HIDDEN["ADMIN_PASSWORD"])
        data = found.json() if found.status == 200 else {}
        must("W2", "the administrator signs in with the generated password",
             data.get("login") == LOGIN and data.get("is_admin") is True,
             "an administrator", f"answers {found.status}")

    def closed(self):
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
        netrc.write_text(f"machine 127.0.0.1 login {LOGIN} password {HIDDEN['ADMIN_PASSWORD']}\n")
        netrc.chmod(0o600)
        env = {**os.environ, "HOME": str(home), "GIT_TERMINAL_PROMPT": "0"}
        return run("git", *argv, cwd=cwd, env=env)

    def remote(self):
        return f"http://127.0.0.1:{PORT}/{LOGIN}/keel-stand.git"

    def write(self, state):
        made = Web().post_json("/api/v1/user/repos", {"name": "keel-stand"},
                               password=HIDDEN["ADMIN_PASSWORD"])
        must("W4", "a repository is made", made.status == 201, "over the API",
             f"answers {made.status}")
        with tempfile.TemporaryDirectory() as work:
            self.git("init", "--quiet", "--initial-branch=main", cwd=work)
            Path(work, "keel.txt").write_bytes(PAYLOAD)
            self.git("add", "keel.txt", cwd=work)
            self.git("-c", "user.name=Keel Stand", "-c", f"user.email={EMAIL}",
                     "commit", "--quiet", "-m", "keel stand", cwd=work)
            self.git("push", "--quiet", self.remote(), "main", cwd=work)
        emit("ok", "W4", "git push over HTTP", "accepted")

    def read(self, state):
        with tempfile.TemporaryDirectory() as work:
            self.git("clone", "--quiet", self.remote(), "copy", cwd=work)
            check("R2", "the repository after the reboot",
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


def search(label, container_logs):
    found = leaked(container_logs)
    check("X2", f"passwords in the logs of the containers, {label}", not found,
          "none", f"seen: {found}")
    journal = run("journalctl", "--boot", "--no-pager", "--output", "cat").stdout
    found = leaked({"the journal": journal})
    check("X3", f"passwords in the journal, {label}", not found, "none", f"seen: {found}")
    dump = run("runuser", "-u", "postgres", "--", "pg_dumpall", cwd="/").stdout
    found = leaked({"the dump": dump})
    check("X4", f"passwords in the database of the panel, {label}",
          "containers_stack" in dump and not found,
          "none", f"seen: {found}, or the dump has no stacks")


def remove_stack(stack, name, volumes):
    begun = eventually(120, lambda: ask("containers.stack.remove", {"id": stack}), pause=5)
    if begun is None:
        raise Stop(f"containers.stack.remove of {name} was refused")
    task = task_ends(begun["task"]["id"], 900)
    must("D1", f"containers.stack.remove of {name}", task["state"] == "done", "done", told(task))
    for volume in volumes:
        def removed():
            found = [row for row in rows("containers.volume.list") if row["name"] == volume]
            return ask("containers.volume.remove", {"id": found[0]["id"]}) if found else None

        begun = eventually(180, removed, pause=5)
        if begun is None:
            raise Stop(f"containers.volume.remove of {volume} was refused")
        task = task_ends(begun["task"]["id"], 300)
        must("D2", f"containers.volume.remove of {volume}", task["state"] == "done", "done",
             told(task))


def probe_without_prepare(server):
    image = yaml.safe_load(text_of("setup.yaml"))["services"]["prepare"]["image"]
    file = yaml.safe_dump({
        "services": {
            "write": {
                "image": image, "restart": "no", "mem_limit": "64m",
                "entrypoint": ["touch"], "command": ["/var/lib/gitea/probe", "/etc/gitea/probe"],
                "volumes": ["data:/var/lib/gitea", "config:/etc/gitea"],
            },
            "done": {
                "image": image, "restart": "no", "mem_limit": "32m",
                "depends_on": {"write": {"condition": "service_completed_successfully"}},
                "entrypoint": ["true"], "tmpfs": ["/var/lib/gitea", "/etc/gitea"],
            },
        },
        "volumes": {"data": {}, "config": {}},
    })
    stack, task = save_and_apply(server, "probe", file, [], [])
    emit("note", "P3", "uid 1000 writes into fresh volumes without the service prepare",
         "it does" if task["state"] == "done" else f"it does not, {told(task)}")
    remove_stack(stack["id"], "probe", ["probe_config", "probe_data"])


def install(app, server, values, hidden):
    probe = Probe()
    probe.start()
    started = time.monotonic()
    stack, task = save_and_apply(server, APP, *saved_from("setup.yaml", values, hidden))
    probe.over.set()
    probe.join(timeout=30)
    setup_logs = logs_of_containers("setup")
    must("S1", "setup.yaml saved and applied by containers.stack", task["state"] == "done",
         f"done in {int(time.monotonic() - started)}s with the pulls", told(task))
    setup = inspect_service("setup")
    done = inspect_service("done")
    must("S2", "the one-off service setup",
         setup is not None and setup["State"]["Status"] == "exited"
         and setup["State"]["ExitCode"] == 0,
         "ended with 0", f"{setup['State'] if setup else 'no container'}")
    check("S2", "the apply waited for the end of setup",
          done is not None and done["State"]["StartedAt"] >= setup["State"]["FinishedAt"],
          "the service done started after it", "the service done did not start after it")
    check(app.number, f"the installation of {APP} in the image",
          any(app.setup_log in text for name, text in setup_logs.items()
              if service_of(name) == "setup"),
          f"its log says {app.setup_log!r}", f"its log does not say {app.setup_log!r}")
    published = run("podman", "ps", "--all", "--format", "{{.Ports}}").stdout.strip()
    check("C1", "during the first phase", probe.answered == 0 and "->" not in published,
          f"no published port, {probe.tried} connections refused",
          f"{probe.answered} connections answered, ports {published}")
    database = inspect_service("db")

    stack, task = save_and_apply(
        server, APP, *saved_from("compose.yaml", values, hidden), stack=stack)
    must("S3", "compose.yaml applied to the same stack", task["state"] == "done", "done", told(task))
    names = sorted(service_of(name) for name in container_names())
    wanted = sorted(app.services)
    check("S4", "the one-off services of the first phase", names == wanted,
          "their containers are gone", f"the containers are {names}")
    if database is not None:
        now = inspect_service("db")
        check("S4", "the database between the phases",
              now is not None and now["Id"] == database["Id"], "the same container", "made again")
    return stack, setup_logs


def before():
    PRIVATE.mkdir(mode=0o700, exist_ok=True)
    values, hidden = new_values()
    HIDDEN.update(hidden)
    app = APPS[APP]()
    watcher = Watcher("installation")
    peaks = Peaks()
    peaks.start()
    try:
        server = eventually(120, lambda: rows("containers.server.list"))[0]["id"]
        stack, setup_logs = install(app, server, values, hidden)
        must("P4", "the health check of web", eventually(300, web_is_healthy), "healthy",
             "not healthy within 5 minutes")
        state = {"hidden": hidden, "stack": stack["id"]}
        app.signed_in()
        app.closed()
        app.write(state)
        app.files()
        STATE.write_text(json.dumps(state), encoding="utf-8")
        STATE.chmod(0o600)
        search("installation", {**setup_logs, **logs_of_containers("running")})
        if APP == "gitea":
            probe_without_prepare(server)
    finally:
        peaks.tell()
        watcher.judge()


def after():
    state = json.loads(STATE.read_text(encoding="utf-8"))
    HIDDEN.update(state["hidden"])
    app = APPS[APP]()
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
            since = time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(booted))
            return any(entry["Start"][:19] >= since for entry in entries)

        check("P4", "the health checks after the reboot", eventually(120, ran_again), "run again",
              "no run since the boot")
        app.signed_in()
        app.read(state)
        search("after the reboot", logs_of_containers("rebooted"))

        expected = sorted(f"{APP}_{key}" for key in yaml.safe_load(text_of("compose.yaml"))["volumes"])
        check("D0", "the volumes of the stack", volume_names() == expected,
              f"{expected} and no nameless one", f"the volumes are {volume_names()}")
        remove_stack(state["stack"], APP, expected)

        def gone():
            return not container_names() and not volume_names() and not rows("containers.stack.list")

        check("D3", "after the removal", eventually(120, gone), "no container, volume or stack",
              f"containers {container_names()}, volumes {volume_names()}")
        networks = run("podman", "network", "ls", "--format", "{{.Name}}").stdout.split()
        check("D3", "the networks after the removal", networks == ["podman"],
              "the default one only", f"{networks}")
        with socket.socket() as link:
            link.settimeout(5)
            answered = link.connect_ex(("127.0.0.1", PORT)) == 0
        check("D3", "the port after the removal", not answered, "nothing listens",
              "something answers")
    finally:
        watcher.judge()


def process_of(pid):
    base = Path("/proc") / pid
    status = dict(
        line.split(":", 1) for line in (base / "status").read_text().splitlines() if ":" in line
    )
    facts = {key: status.get(key, "").split() for key in ("State", "Uid", "Gid", "Groups", "CapEff", "Seccomp")}
    line = (base / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")[:200]
    wait = (base / "wchan").read_text()
    stack = " / ".join(part.split()[-1] for part in (base / "stack").read_text().splitlines()[:8])
    files = []
    for one in sorted((base / "fd").iterdir(), key=lambda path: int(path.name))[:12]:
        files.append(f"{one.name}={os.readlink(one)}")
    return f"pid {pid}: {line} | {facts} | wchan {wait} | stack {stack} | fd {files}"


def diagnose(name):
    seen = inspect(name)
    if seen is None:
        return
    say(f"{name}: {json.dumps(seen['State'])[-1500:]}")
    host = seen.get("HostConfig", {})
    kept = ("CapAdd", "CapDrop", "SecurityOpt", "UsernsMode", "IDMappings", "Memory", "PidsLimit",
            "Ulimits", "CgroupParent", "Tmpfs")
    say(f"{name}: {json.dumps({key: host.get(key) for key in kept})}")
    say(f"{name}: user {seen['Config'].get('User')!r}, mounts {json.dumps(seen.get('Mounts'))}")
    tail = run("podman", "logs", "--tail", "60", name, checked=False)
    say(f"{name}: {tail.stdout}{tail.stderr}")
    if not seen["State"].get("Running"):
        return
    group = Path("/sys/fs/cgroup") / seen["State"].get("CgroupPath", "").lstrip("/")
    for procs in [group / "cgroup.procs", *group.glob("**/cgroup.procs")]:
        for pid in procs.read_text().split():
            try:
                say(f"{name}: {process_of(pid)}")
            except OSError as error:
                say(f"{name}: pid {pid}: {error}")
    inside = run(
        "podman", "exec", name, "sh", "-c",
        "id; cat /proc/self/uid_map; ls -land /var/lib/mysql /run/mysqld /tmp; ls -lan /var/lib/mysql | head; "
        "timeout 20 gosu mysql id", checked=False, timeout=60)
    say(f"{name}: exit {inside.returncode}\n{inside.stdout}{inside.stderr}")


def main():
    LOGS.mkdir(parents=True, exist_ok=True)
    try:
        {"before": before, "after": after}[PHASE]()
    except Exception as error:
        log(traceback.format_exc())
        emit("FAIL", "E0", f"the phase {PHASE}", f"{type(error).__name__}: {error}")
        for name in container_names():
            try:
                diagnose(name)
            except (OSError, subprocess.SubprocessError, Stop, ValueError, KeyError) as error_of_it:
                say(f"{name}: no diagnosis: {error_of_it!r}")
        say(run("dmesg", checked=False).stdout[-4000:])
        say(run("journalctl", "--boot", "--no-pager", "--lines", "80", "--unit", "keel.service",
                "--unit", "keel-privileged.service", "--unit", "keel-containers.service",
                "--unit", "keel-podman.service", checked=False).stdout)
        sys.exit(1)


main()
