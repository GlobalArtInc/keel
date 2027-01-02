import json
import socket
import sys

request = {
    "id": 1,
    "op": sys.argv[1],
    "actor": {"login": "stand", "level": "admin"},
    "request_id": "stand",
    "product": "guard",
    "args": json.loads(sys.argv[2]),
}
with socket.socket(socket.AF_UNIX) as line:
    line.settimeout(180)
    line.connect("/run/keel/agent.sock")
    line.sendall(json.dumps(request).encode() + b"\n")
    print(line.makefile().readline(), end="")
