import json
import socket
import sys


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: agent.py <op> <args as JSON>")
    request = {
        "id": 1,
        "op": sys.argv[1],
        "actor": {"login": "stand", "level": "admin"},
        "request_id": "mariadb-stand",
        "product": "panel",
        "args": json.loads(sys.argv[2]),
    }
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stream:
        stream.settimeout(60)
        stream.connect("/run/keel/agent.sock")
        stream.sendall(json.dumps(request).encode() + b"\n")
        with stream.makefile("rb") as answers:
            line = answers.readline()
    if not line.endswith(b"\n"):
        sys.exit("the agent closed the connection without an answer")
    sys.stdout.write(line.decode())


if __name__ == "__main__":
    main()
