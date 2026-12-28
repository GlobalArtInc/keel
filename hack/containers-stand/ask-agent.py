import json
import os
import pwd
import socket
import sys

SOCKET = "/run/keel/agent.sock"
PANEL = "keel"
PATIENCE = 60


def main():
    op, args = sys.argv[1], json.loads(sys.argv[2])
    request = {
        "id": 1,
        "op": op,
        "actor": {"login": "stand", "level": "admin"},
        "request_id": "stand-turn-on",
        "product": "containers",
        "args": args,
    }
    agent = socket.socket(socket.AF_UNIX)
    agent.settimeout(PATIENCE)
    os.seteuid(pwd.getpwnam(PANEL).pw_uid)
    agent.connect(SOCKET)
    os.seteuid(0)
    agent.sendall(json.dumps(request).encode() + b"\n")
    line = b""
    while not line.endswith(b"\n"):
        piece = agent.recv(65536)
        if not piece:
            sys.exit("the agent closed the connection without an answer")
        line += piece
    print(line.decode().rstrip("\n"))


main()
