import json
import os
import pwd
import signal
import sys
import time


def main():
    wanted = json.load(sys.stdin)
    report = open(sys.argv[1], "w", encoding="utf-8")
    nobody = pwd.getpwnam("nobody")
    stopped = []
    signal.signal(signal.SIGTERM, lambda *_: stopped.append(True))
    os.setgroups([])
    os.setgid(nobody.pw_gid)
    os.setuid(nobody.pw_uid)
    needles = {name: value.encode() for name, value in wanted.items()}
    hits = {}
    scans = 0
    print("watching", flush=True)
    while not stopped:
        for pid in os.listdir("/proc"):
            if not pid.isdigit():
                continue
            try:
                with open(f"/proc/{pid}/cmdline", "rb") as handle:
                    line = handle.read()
            except OSError:
                continue
            found = [name for name, needle in needles.items() if needle in line]
            if not found:
                continue
            shown = line
            for needle in needles.values():
                shown = shown.replace(needle, b"***")
            text = shown.replace(b"\0", b" ").decode(errors="replace")[:300]
            for name in found:
                hits.setdefault(name, set()).add(text)
        scans += 1
        time.sleep(0.02)
    json.dump({"scans": scans, "hits": {name: sorted(lines) for name, lines in hits.items()}}, report)
    report.close()


main()
