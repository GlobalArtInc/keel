#!/usr/bin/env python3
import hashlib
import http.server
import os
import pathlib
import re
import ssl
import subprocess
import sys
import tempfile
import threading

LIBRARY = pathlib.Path(__file__).resolve().parent.parent.parent / "deploy/iso/target/usr/local/lib/keel-setup/fetch.sh"
CONTENT = os.urandom(1_000_000)
PIECE = 300_000
SCRIPT = 'set -Eeuo pipefail; . "$1"; fetch_resumed "$2" "$3" "$4"'


class Channel(http.server.BaseHTTPRequestHandler):
    requests = []

    def do_GET(self):
        self.requests.append(self.path)
        if self.path == "/missing":
            self.send_error(404)
            return
        asked = re.fullmatch(r"bytes=(\d+)-", self.headers.get("Range", ""))
        start = int(asked.group(1)) if asked and self.path != "/whole-only" else 0
        if start >= len(CONTENT):
            self.send_error(416)
            return
        self.send_response(206 if start else 200)
        self.send_header("Content-Length", str(len(CONTENT) - start))
        if start:
            self.send_header("Content-Range", f"bytes {start}-{len(CONTENT) - 1}/{len(CONTENT)}")
        self.end_headers()
        piece = 0 if self.path == "/silent" else PIECE
        self.close_connection = True
        try:
            self.wfile.write(CONTENT[start:start + piece])
        except (BrokenPipeError, ConnectionResetError):
            self.log_message("the client went away")

    def log_message(self, *arguments):
        pass


def main():
    with tempfile.TemporaryDirectory() as folder:
        work = pathlib.Path(folder)
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost",
                        "-addext", "subjectAltName=DNS:localhost", "-keyout", work / "key.pem", "-out", work / "cert.pem"],
                       check=True, capture_output=True)
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Channel)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(work / "cert.pem", work / "key.pem")
        server.socket = context.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        failed = []
        for path, arrives, requests in (("/archive", True, 4), ("/whole-only", False, 2), ("/silent", False, 1), ("/missing", False, 1)):
            Channel.requests.clear()
            out = work / "out"
            code = subprocess.run(["bash", "-c", SCRIPT, "bash", LIBRARY, f"https://localhost:{server.server_port}{path}", out, work / "reason"],
                                  env={**os.environ, "CURL_CA_BUNDLE": str(work / "cert.pem")}, timeout=60).returncode
            whole = out.exists() and hashlib.sha256(out.read_bytes()).digest() == hashlib.sha256(CONTENT).digest()
            if (code == 0, whole, len(Channel.requests)) != (arrives, arrives, requests):
                failed.append(f"{path}: ended with {code}, whole {whole}, {len(Channel.requests)} requests: {(work / 'reason').read_text().strip()}")
        server.shutdown()
    if failed:
        sys.exit("\n".join(failed))
    print("a download that is cut goes on where it was cut")


main()
