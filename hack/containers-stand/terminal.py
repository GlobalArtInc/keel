import json
import os
import pwd
import select
import socket
import struct
import subprocess
import sys
import time

PATIENCE = 30
AGAIN = 2
PANEL = "keel"
COLUMNS = 80
ROWS = 24
ENDS = {2: "stopped", 3: "lost", 4: "misused"}


class Terminal:
    def __init__(self, agent, stream):
        self.agent = agent
        self.stream = stream
        self.frames = b""
        self.output = b""
        self.end = None
        self.is_over = False

    def say(self, line):
        typed = line.encode() + b"\n"
        self.stream.sendall(struct.pack(">BH", 0, len(typed)) + typed)

    def size(self, window):
        columns, rows = window.split("x")
        self.stream.sendall(struct.pack(">BHH", 1, int(columns), int(rows)))

    def see(self, text, patience=PATIENCE):
        wanted = text.encode()
        until = time.monotonic() + patience
        while wanted not in self.output:
            if not self.hear(until):
                return False
        self.output = self.output.split(wanted, 1)[1]
        return True

    def ask(self, line, text):
        until = time.monotonic() + PATIENCE
        while time.monotonic() < until and not self.is_over:
            self.say(line)
            if self.see(text, AGAIN):
                return True
        return False

    def ended(self):
        until = time.monotonic() + PATIENCE
        while self.hear(until):
            pass
        if not self.is_over:
            return "open"
        return self.end or "gone"

    def leave(self):
        self.stream.close()
        self.agent.close()

    def hear(self, until):
        left = until - time.monotonic()
        if self.is_over or left <= 0:
            return False
        if select.select([self.stream], [], [], left)[0]:
            piece = self.stream.recv(65536)
            self.is_over = not piece
            self.frames += piece
            while self.take():
                pass
        return True

    def take(self):
        if not self.frames:
            return False
        if self.end:
            sys.exit(f"{len(self.frames)} bytes after the end")
        if self.frames[0] == 0:
            return self.take_output()
        if self.frames[0] == 1:
            return self.take_end()
        sys.exit(f"a frame of the kind {self.frames[0]}")

    def take_output(self):
        if len(self.frames) < 3:
            return False
        length = struct.unpack(">H", self.frames[1:3])[0]
        if length == 0:
            sys.exit("a frame without output")
        if len(self.frames) < 3 + length:
            return False
        self.output += self.frames[3 : 3 + length]
        self.frames = self.frames[3 + length :]
        return True

    def take_end(self):
        if len(self.frames) < 6:
            return False
        reason, code = struct.unpack(">Bi", self.frames[1:6])
        self.frames = self.frames[6:]
        if reason == 1:
            self.end = f"exited {code}"
        elif reason in ENDS and code == 0:
            self.end = ENDS[reason]
        else:
            sys.exit(f"an end with the reason {reason} and the code {code}")
        return True


def opened(path, container, shell):
    agent = socket.socket(socket.AF_UNIX)
    agent.settimeout(PATIENCE)
    os.seteuid(pwd.getpwnam(PANEL).pw_uid)
    agent.connect(path)
    os.seteuid(0)
    request = {
        "id": 1,
        "op": "containers.terminal",
        "actor": {"login": "stand", "level": "admin"},
        "request_id": "stand-terminal",
        "product": "containers",
        "args": {
            "id": container,
            "shell": shell,
            "size": {"columns": COLUMNS, "rows": ROWS},
        },
    }
    agent.sendall(json.dumps(request).encode() + b"\n")
    line = b""
    descriptors = []
    while not line.endswith(b"\n"):
        piece, handed, _, _ = socket.recv_fds(agent, 65536, 1)
        if not piece:
            sys.exit("the agent closed the connection without an answer")
        line += piece
        descriptors += handed
    answer = json.loads(line)
    if not answer["ok"]:
        print("refused", answer["error"]["key"])
        sys.exit()
    if answer["data"] != {} or len(descriptors) != 1:
        sys.exit(f"{len(descriptors)} streams with {answer['data']}")
    return Terminal(agent, socket.socket(fileno=descriptors[0]))


def main():
    path, container, shell, *rest = sys.argv[1:]
    terminal = opened(path, container, shell)
    steps = iter(rest)
    for step in steps:
        if step == "say":
            terminal.say(next(steps))
        elif step == "see":
            text = next(steps)
            if not terminal.see(text):
                sys.exit(f"{text} is not seen")
        elif step == "ask":
            line, text = next(steps), next(steps)
            if not terminal.ask(line, text):
                sys.exit(f"{text} is not seen after {line}")
        elif step == "size":
            terminal.size(next(steps))
        elif step == "run":
            subprocess.run(["bash", "-c", next(steps)], check=True, stdout=sys.stderr)
        elif step == "misuse":
            terminal.stream.sendall(b"\x09")
        elif step == "leave":
            terminal.leave()
            print("left")
            return
        else:
            sys.exit(f"no such step: {step}")
    print(terminal.ended())


main()
