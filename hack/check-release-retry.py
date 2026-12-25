#!/usr/bin/env python3
from __future__ import annotations

import contextlib
import hashlib
import http.server
import importlib.util
import io
import os
import socket
import sys
import threading
from pathlib import Path

sys.dont_write_bytecode = True
os.environ["no_proxy"] = "*"
spec = importlib.util.spec_from_file_location("release", Path(__file__).with_name("release.py"))
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)

OBJECT = "versions/1.0.0/keel.tar.zst"
HEAD = "stable/manifest.json"
DATA = os.urandom(4 * 1024 * 1024)
OLD = b"the previous object"
PASSWORD = "not-a-real-password"
problems = 0


class Server(http.server.ThreadingHTTPServer):
    def __init__(self, faults: list[str], held: dict[str, bytes]) -> None:
        super().__init__(("127.0.0.1", 0), Handler)
        self.faults = faults
        self.held = held
        self.seen: list[str] = []

    def handle_error(self, request, client_address) -> None:
        pass


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args) -> None:
        pass

    def answer(self, status: int, body: bytes = b"", length: int | None = None) -> None:
        self.send_response(status)
        self.send_header("Content-Length", str(len(body) if length is None else length))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def serve(self) -> None:
        server = self.server
        path = self.path.lstrip("/")
        server.seen.append(self.command)
        fault = server.faults.pop(0) if server.faults else ""
        if fault == "cut":
            self.rfile.read(min(1024, int(self.headers.get("Content-Length", 0))))
            self.connection.shutdown(socket.SHUT_RDWR)
            self.close_connection = True
            return
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if fault.isdigit():
            self.answer(int(fault), f"refused {self.headers.get('Authorization')}".encode())
        elif self.command == "PUT":
            server.held[path] = body
            if fault == "silent":
                self.close_connection = True
            else:
                self.answer(201)
        elif path not in server.held:
            self.answer(404)
        elif fault == "short":
            held = server.held[path]
            self.answer(200, held[: len(held) // 2], len(held))
            self.close_connection = True
        else:
            self.answer(200, server.held[path])

    do_PUT = do_GET = do_HEAD = serve


def run(faults: list[str], call, held: dict[str, bytes] | None = None):
    server = Server(list(faults), dict(held or {}))
    threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True).start()
    store = release.Http(
        f"http://127.0.0.1:{server.server_address[1]}/", "deploy", PASSWORD, pauses=(0, 0, 0)
    )
    output = io.StringIO()
    value, failure = None, ""
    try:
        with contextlib.redirect_stdout(output):
            value = call(store)
    except release.Failure as error:
        failure = str(error)
    finally:
        server.shutdown()
        server.server_close()
    for text in (output.getvalue(), failure):
        if store.token in text or PASSWORD in text:
            check("no message carries the credentials", False, text)
    return server, value, failure, output.getvalue()


def check(name: str, passed: bool, detail: object = "") -> None:
    global problems
    if not passed:
        problems += 1
        print(f"  {name}: {detail}", file=sys.stderr)


def upload(path: str = OBJECT, overwrite: bool = False):
    return lambda store: store.put(path, DATA, "application/octet-stream", overwrite)


server, _, failure, output = run(["cut"], upload())
check("a cut upload is made again", not failure and server.held.get(OBJECT) == DATA, failure)
check("the path is read before it is made again", server.seen == ["PUT", "GET", "PUT"], server.seen)
check("the retry is one line", output.count("attempt 1 of 4 failed") == 1, output)

server, _, failure, _ = run(["silent"], upload())
check("an upload that arrived is a success", not failure and server.held[OBJECT] == DATA, failure)
check("an upload that arrived is not repeated", server.seen == ["PUT", "GET"], server.seen)

server, _, failure, _ = run(["403"], upload())
check("403 fails at once", server.seen == ["PUT"] and "answered 403" in failure, server.seen)

server, _, failure, _ = run(["503", ""] * 4, upload())
check("503 is tried four times", server.seen.count("PUT") == 4, server.seen)
check("the fourth 503 fails", "answered 503: refused Basic [redacted]" in failure, failure)

server, _, failure, _ = run(["cut"], upload(), {OBJECT: OLD})
check("other content stops the upload", "holds other content" in failure, failure)
check("other content is left alone", server.held[OBJECT] == OLD, server.seen)

server, _, failure, _ = run(["502"], upload(HEAD, overwrite=True), {HEAD: OLD})
check("a head is written over after a failure", not failure and server.held[HEAD] == DATA, failure)

server, value, failure, _ = run(["429"], lambda store: store.get(HEAD), {HEAD: OLD})
check("a refused read is made again", value == OLD and server.seen == ["GET", "GET"], failure)

server, value, failure, _ = run(["short"], lambda store: store.sha256(OBJECT), {OBJECT: DATA})
check("a short download is read again", value == hashlib.sha256(DATA).hexdigest(), failure or value)

server, value, failure, _ = run(["504"], lambda store: store.exists(HEAD))
answered = value is False and server.seen == ["HEAD", "HEAD"]
check("404 is an answer, not a failure", answered, failure or server.seen)

sys.exit(1 if problems else 0)
