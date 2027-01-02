import http.client
import json
import os
import re
import shutil
import signal
import ssl
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.parse import urlsplit

COLD_ROUNDS = 25
LOAD_ROUNDS = 6
REQUESTS = 1000
PRODUCTS = ("dns", "panel", "containers", "kube", "vm")
ENDPOINTS = (
    ("healthz", "/healthz"),
    ("boot", "/api/v1/boot"),
    ("functions", "/api/v1/functions"),
    ("i18n-ru", "/api/v1/i18n?lang=ru"),
    ("product-list", "/api/v1/call/keel.product.list"),
    ("index", "/"),
)
LOGIN = "first"
PASSWORD = "correct-horse-battery"
CONTEXT = ssl._create_unverified_context()


def connection(port):
    return http.client.HTTPSConnection("127.0.0.1", port, context=CONTEXT, timeout=30)


def request(conn, method, path, body=None, cookie=None):
    headers = {"Content-Type": "application/json"}
    if cookie:
        headers["Cookie"] = cookie
    conn.request(method, path, body=body, headers=headers)
    answer = conn.getresponse()
    data = answer.read()
    return answer, data


def drop_caches():
    os.sync()
    subprocess.run(["sudo", "tee", "/proc/sys/vm/drop_caches"], input=b"3", stdout=subprocess.DEVNULL, check=True)


class Site:
    def __init__(self, label, binary, admin_url, port):
        self.label = label
        self.binary = str(Path(binary).resolve())
        self.port = port
        self.root = Path(tempfile.mkdtemp(prefix=f"timing-{label}-"))
        (self.root / "run").mkdir()
        (self.root / "lib").mkdir()
        database = f"timing_{label}"
        subprocess.run(["psql", admin_url, "-qAt", "-v", "ON_ERROR_STOP=1", "-c", f"CREATE DATABASE {database}"], check=True)
        url = urlsplit(admin_url)
        self.config = self.root / "config.yaml"
        self.config.write_text(
            f"listen: 127.0.0.1:{port}\n"
            f"socket: {self.root}/run/core.sock\n"
            f"data_dir: {self.root}/lib\n"
            f"database: {url.scheme}://{url.netloc}/{database}\n"
            "log: { level: info, format: text }\n"
            f"host: {{ socket: {self.root}/run/agent.sock }}\n"
        )
        self.log = self.root / "serve.log"

    def command(self, *args):
        return [self.binary, "--config", str(self.config), *args]

    def start(self):
        out = self.log.open("ab")
        began = time.perf_counter()
        process = subprocess.Popen(self.command("serve"), stdout=out, stderr=out)
        out.close()
        while True:
            if process.poll() is not None:
                sys.exit(f"{self.label}: serve ended with {process.returncode}\n{self.log.read_text()[-3000:]}")
            try:
                conn = connection(self.port)
                answer, _ = request(conn, "GET", "/readyz")
                conn.close()
                if answer.status == 200:
                    return process, (time.perf_counter() - began) * 1000
            except (OSError, http.client.HTTPException):
                pass
            if time.perf_counter() - began > 60:
                sys.exit(f"{self.label}: not ready in 60 s\n{self.log.read_text()[-3000:]}")
            time.sleep(0.002)

    def stop(self, process):
        process.send_signal(signal.SIGTERM)
        process.wait(timeout=60)

    def login(self, conn):
        answer, data = request(conn, "POST", "/api/v1/call/auth.login", json.dumps({"login": LOGIN, "password": PASSWORD}))
        if answer.status != 200:
            sys.exit(f"{self.label}: login answered {answer.status} {data[:300]}")
        return answer.getheader("set-cookie").split(";")[0]

    def prepare(self):
        for product in PRODUCTS:
            subprocess.run(self.command("product", "enable", product), check=True, stdout=subprocess.DEVNULL)
        process, _ = self.start()
        key = re.findall(r"setup\?key=(kok_[0-9a-f]{64})", self.log.read_text())[0]
        conn = connection(self.port)
        answer, data = request(conn, "POST", "/api/v1/call/keel.setup.admin", json.dumps({"key": key, "login": LOGIN, "password": PASSWORD}))
        if answer.status != 200:
            sys.exit(f"{self.label}: setup answered {answer.status} {data[:300]}")
        cookie = self.login(conn)
        answer, data = request(conn, "GET", "/api/v1/functions", cookie=cookie)
        names = set(re.findall(rb'"name":"(vm\.[a-z_.]+)"', data))
        print(f"{self.label}: products {' '.join(PRODUCTS)} enabled, {len(names)} vm functions in the descriptors")
        conn.close()
        self.stop(process)


def cpu_ms(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) * 1000 / os.sysconf("SC_CLK_TCK")


def rss_kb(pid):
    return int(re.search(r"VmRSS:\s+(\d+)", Path(f"/proc/{pid}/status").read_text()).group(1))


def show(title, values, unit="ms"):
    for label, found in values.items():
        ordered = sorted(found)
        print(
            f"{title:28} {label:5} median={statistics.median(ordered):9.3f} min={ordered[0]:9.3f} "
            f"p90={ordered[int(len(ordered) * 0.9) - 1]:9.3f} {unit} n={len(ordered)}"
        )


def main():
    admin_url = os.environ["KEEL_TEST_DATABASE_URL"]
    sites = []
    for number, given in enumerate(sys.argv[1:]):
        label, binary = given.split("=", 1)
        sites.append(Site(label, binary, admin_url, 18500 + number))
    for site in sites:
        print(f"{site.label}: {os.path.getsize(site.binary)} bytes")
        site.prepare()

    def rounds(count):
        for number in range(count):
            yield from (sites if number % 2 == 0 else reversed(sites))

    version = {site.label: [] for site in sites}
    for site in rounds(COLD_ROUNDS):
        drop_caches()
        began = time.perf_counter()
        subprocess.run([site.binary, "--version"], check=True, stdout=subprocess.DEVNULL)
        version[site.label].append((time.perf_counter() - began) * 1000)
    show("cold keel --version", version)

    for title, cold in (("cold start to /readyz", True), ("warm start to /readyz", False)):
        starts = {site.label: [] for site in sites}
        for site in rounds(COLD_ROUNDS):
            if cold:
                drop_caches()
            process, took = site.start()
            starts[site.label].append(took)
            site.stop(process)
        show(title, starts)

    latency = {name: {site.label: [] for site in sites} for name, _ in ENDPOINTS}
    spent = {name: {site.label: [] for site in sites} for name, _ in ENDPOINTS}
    memory = {site.label: [] for site in sites}
    for site in rounds(LOAD_ROUNDS):
        process, _ = site.start()
        conn = connection(site.port)
        cookie = site.login(conn)
        for name, path in ENDPOINTS:
            for _ in range(50):
                request(conn, "GET", path, cookie=cookie)
            times = []
            before = cpu_ms(process.pid)
            for _ in range(REQUESTS):
                began = time.perf_counter()
                answer, data = request(conn, "GET", path, cookie=cookie)
                times.append((time.perf_counter() - began) * 1000)
                if answer.status != 200:
                    sys.exit(f"{site.label} {name}: {answer.status} {data[:300]}")
            spent[name][site.label].append((cpu_ms(process.pid) - before) / REQUESTS)
            latency[name][site.label].append(statistics.median(times))
        memory[site.label].append(rss_kb(process.pid) / 1024)
        conn.close()
        site.stop(process)
    for name, _ in ENDPOINTS:
        show(f"latency {name}", latency[name])
        show(f"server cpu/request {name}", spent[name])
    show("rss after load", memory, "MiB")
    for site in sites:
        shutil.rmtree(site.root)


main()
