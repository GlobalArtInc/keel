import json
import os
import pwd
import signal
import sys
import time


def main():
    report = open(sys.argv[1], "w", encoding="utf-8")
    nobody = pwd.getpwnam("nobody")
    stopped = []
    signal.signal(signal.SIGTERM, lambda *_: stopped.append(True))
    os.setgroups([])
    os.setgid(nobody.pw_gid)
    os.setuid(nobody.pw_uid)
    seen = set()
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
            seen.add(line)
        scans += 1
        time.sleep(0.02)
    lines = [line.replace(b"\0", b" ").decode(errors="replace") for line in seen]
    json.dump({"scans": scans, "lines": lines}, report)
    report.close()


main()
