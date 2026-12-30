import socket
import sys
import time

PATIENCE = 60


class Console:
    def __init__(self, path):
        self.link = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.link.connect(path)
        self.heard = b""

    def say(self, line):
        self.link.sendall(line.encode() + b"\r")

    def hear(self, wanted):
        until = time.monotonic() + PATIENCE
        while wanted.encode() not in self.heard:
            left = until - time.monotonic()
            if left <= 0:
                sys.exit(f"the console did not say {wanted!r}; it said {self.heard[-600:]!r}")
            self.link.settimeout(left)
            try:
                chunk = self.link.recv(4096)
            except TimeoutError:
                continue
            if not chunk:
                sys.exit("the console closed")
            self.heard += chunk
        before, _, self.heard = self.heard.partition(wanted.encode())
        print(before[-400:].decode(errors="replace"), wanted, flush=True)


def main(path, password):
    console = Console(path)
    console.say("")
    console.hear("login: ")
    console.say("root")
    console.hear("assword:")
    console.say(password)
    console.hear(":~# ")
    for label, asked in (("as one list", "--property=Remote,TTY"), ("one by one", "-p Remote -p TTY")):
        console.say(f'echo "{label}: $(loginctl show-session $XDG_SESSION_ID {asked} | tr \\\\n " ")"')
        console.hear(":~# ")
    console.say("keel guard keep")
    console.hear("[yes/No]")
    console.say("no")
    console.hear("the console did not say yes")
    console.hear(":~# ")
    console.say("keel guard keep")
    console.hear("[yes/No]")
    console.say("yes")
    console.hear("the change is kept")
    console.hear(":~# ")
    console.say("exit")


if __name__ == "__main__":
    main(*sys.argv[1:])
