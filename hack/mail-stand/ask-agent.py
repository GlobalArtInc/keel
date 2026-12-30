import json
import os
import pwd
import socket
import sys

SOCKET = "/run/keel/agent.sock"
PANEL = "keel"
PATIENCE = 120


def main():
    op, args = sys.argv[1], json.loads(sys.argv[2])
    request = {
        "id": 1,
        "op": op,
        "actor": {"login": "stand", "level": "admin"},
        "request_id": "stand-mail",
        "product": "panel",
        "args": args,
    }
    agent = socket.socket(socket.AF_UNIX)
    agent.settimeout(PATIENCE)
    os.seteuid(pwd.getpwnam(PANEL).pw_uid)
    agent.connect(SOCKET)
    os.seteuid(0)
    agent.sendall(json.dumps(request).encode() + b"\n")
    with agent.makefile() as answers:
        answer = answers.readline()
    if not answer:
        sys.exit("the agent closed the connection without an answer")
    print(answer.rstrip("\n"))


main()
