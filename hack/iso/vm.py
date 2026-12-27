#!/usr/bin/env python3
import argparse
import hashlib
import json
import os
import pathlib
import re
import secrets
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
KEYS = {" ": "spc", "-": "minus", ".": "dot", "/": "slash", ":": "shift-semicolon", "\n": "ret"}
SSH_PORT = 2222
PANEL_PORT = 1500
CODE = "/usr/share/OVMF/OVMF_CODE_4M.secboot.fd"
VARS = "/usr/share/OVMF/OVMF_VARS_4M.ms.fd"
BOOT_MENU_WAIT = 15
INSTALL_WAIT = 25 * 60
FIRST_START_WAIT = 20 * 60


class Failed(Exception):
    pass


def say(text):
    print(f"[{time.strftime('%H:%M:%S')}] {text}", flush=True)


class Machine:
    def __init__(self, iso, firmware, out, memory, answers=None, medium="cd", installed=None):
        self.out = out
        self.shots = 0
        self.work = pathlib.Path(tempfile.mkdtemp(prefix="keel-iso."))
        self.disk = installed or self.work / "disk.qcow2"
        if not installed:
            subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", self.disk, "24G"], check=True)
        disk_format = "raw" if self.disk.suffix == ".raw" else "qcow2"
        disk_place, cd_place = (2, 1) if installed else (1, 2)
        self.serial = out / ("serial-again.log" if installed else "serial.log")
        monitor = self.work / "qmp.sock"
        command = [
            "qemu-system-x86_64", "-machine", "q35,accel=kvm,smm=on", "-cpu", "host", "-smp", "2",
            "-m", str(memory), "-display", "none", "-vga", "std", 
            "-chardev", f"socket,id=serial,path={self.work / 'serial.sock'},server=on,wait=off,logfile={self.serial}",
            "-serial", "chardev:serial",
            "-qmp", f"unix:{monitor},server=on,wait=off",
            "-drive", f"if=none,id=disk,file={self.disk},format={disk_format},cache=unsafe",
            "-device", f"virtio-blk-pci,drive=disk,bootindex={disk_place}",
            "-drive", f"if=none,id=cd,file={iso},format=raw,media=cdrom,readonly=on",
            "-device", f"ide-cd,drive=cd,bus=ide.0,bootindex={cd_place}",
            "-netdev", f"user,id=net{',hostname=named-by-dhcp' if answers else ''},hostfwd=tcp:127.0.0.1:{SSH_PORT}-:22,hostfwd=tcp:127.0.0.1:{PANEL_PORT}-:1500",
            "-device", "virtio-net-pci,netdev=net",
        ]
        if answers and medium == "usb":
            command += [
                "-drive", f"if=none,id=answers,file={answers},format=raw,readonly=on",
                "-device", "qemu-xhci", "-device", "usb-storage,drive=answers,removable=on",
            ]
        elif answers:
            command += [
                "-drive", f"if=none,id=answers,file={answers},format=raw,media=cdrom,readonly=on",
                "-device", "ide-cd,drive=answers,bus=ide.1",
            ]
        if firmware == "uefi":
            variables = self.work / "vars.fd"
            shutil.copy(VARS, variables)
            command += [
                "-global", "driver=cfi.pflash01,property=secure,value=on",
                "-drive", f"if=pflash,format=raw,unit=0,file={CODE},readonly=on",
                "-drive", f"if=pflash,format=raw,unit=1,file={variables}",
            ]
        self.process = subprocess.Popen(command)
        self.qmp = self.connect(monitor)
        self.reader = self.qmp.makefile()
        self.reader.readline()
        self.tell("qmp_capabilities")

    def connect(self, path):
        for _ in range(100):
            if self.process.poll() is not None:
                raise Failed(f"QEMU ended with {self.process.returncode}")
            try:
                channel = socket.socket(socket.AF_UNIX)
                channel.connect(str(path))
                return channel
            except OSError:
                channel.close()
                time.sleep(0.1)
        raise Failed("QEMU opened no monitor")

    def tell(self, command, **arguments):
        self.qmp.sendall(json.dumps({"execute": command, "arguments": arguments}).encode() + b"\n")
        while True:
            line = self.reader.readline()
            if not line:
                raise Failed("QEMU closed its monitor")
            answer = json.loads(line)
            if "error" in answer:
                raise Failed(f"QEMU refused {command}: {answer['error']}")
            if "return" in answer:
                return answer["return"]

    def press(self, *names):
        for name in names:
            self.tell("send-key", keys=[{"type": "qcode", "data": part} for part in name.split("-")])
            time.sleep(0.15)

    def type(self, text):
        for letter in text:
            self.press(KEYS.get(letter, f"shift-{letter.lower()}" if letter.isupper() else letter))

    def picture(self, path):
        self.tell("screendump", filename=str(path), format="png")
        return hashlib.sha256(path.read_bytes()).hexdigest()

    def shot(self, name):
        self.shots += 1
        path = self.out / f"{self.shots:02d}-{name}.png"
        digest = self.picture(path)
        say(f"screenshot {path.name}")
        return digest

    def settle(self, earlier, quiet=8, limit=240):
        probe = self.work / "probe.png"
        deadline = time.monotonic() + limit
        seen = {}
        while time.monotonic() < deadline:
            current = self.picture(probe)
            seen[current] = seen.get(current, 0) + 1
            if current not in earlier and seen[current] >= quiet:
                return set(seen)
            time.sleep(1)
        self.shot("stuck")
        raise Failed(f"the screen did not settle within {limit} s")

    def installer_log(self, path):
        begin, end = b"KEEL-LOG-BEGIN", b"KEEL-LOG-END"
        script = "{ printf 'KEEL-LOG-%s\\n' BEGIN; cat /var/log/syslog /proc/net/dev /proc/modules; printf 'KEEL-LOG-%s\\n' END; } >/dev/ttyS0\r"
        received = b""
        with socket.socket(socket.AF_UNIX) as channel:
            channel.connect(str(self.work / "serial.sock"))
            channel.settimeout(1)
            for keys, pause in ((b"\x012", 3), (b"\r", 3), (script.encode(), 60)):
                channel.sendall(keys)
                deadline = time.monotonic() + pause
                while time.monotonic() < deadline and end not in received:
                    try:
                        received += channel.recv(65536)
                    except TimeoutError:
                        continue
        if begin not in received or end not in received:
            say("the installer did not give its log on the serial console")
            return
        path.write_bytes(received.split(begin, 1)[1].split(end, 1)[0])
        say(f"kept {path.name}")

    def stop(self):
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(20)
            except subprocess.TimeoutExpired:
                self.process.kill()
        shutil.rmtree(self.work, ignore_errors=True)


class Guest:
    def __init__(self, work):
        self.key = work / "id_ed25519"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "iso-test", "-f", self.key], check=True)
        self.public = (work / "id_ed25519.pub").read_text().strip()

    def command(self, *extra):
        return [
            "ssh", "-p", str(SSH_PORT), "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
            "-o", "LogLevel=ERROR", "-o", "ConnectTimeout=10", *extra, "root@127.0.0.1",
        ]

    def run(self, script, check=True, timeout=120):
        done = subprocess.run(
            [*self.command("-i", str(self.key), "-o", "BatchMode=yes"), script],
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout,
        )
        if check and done.returncode != 0:
            raise Failed(f"{script}: exit {done.returncode}: {done.stderr.strip()[-600:]}")
        return done.stdout.strip()

    def answers(self):
        try:
            return self.run("echo up", check=False, timeout=20) == "up"
        except subprocess.TimeoutExpired:
            return False

    def inside(self, *arguments):
        return self.run(" ".join(["bash", "/root/inside.sh", *arguments]))

    def copy_tools(self):
        script = (HERE / "inside.sh").read_bytes()
        subprocess.run([*self.command("-i", str(self.key), "-o", "BatchMode=yes"), "cat >/root/inside.sh"], input=script, check=True)

    def password_works(self, password):
        done = subprocess.run(
            ["sshpass", "-e", *self.command("-o", "PubkeyAuthentication=no", "-o", "PreferredAuthentications=password,keyboard-interactive",
                                            "-o", "NumberOfPasswordPrompts=1"), "echo in"],
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60, env={**os.environ, "SSHPASS": password},
        )
        if done.stdout.strip() == "in":
            return True
        if "Permission denied" in done.stderr:
            return False
        raise Failed(f"signing in with the password gave neither a session nor a refusal: {done.stderr.strip()}")


class Checks:
    def __init__(self, out):
        self.lines = []
        self.out = out

    def check(self, what, passed, fact=""):
        line = f"{'ok' if passed else 'FAILED'}: {what}{f' ({fact})' if fact else ''}"
        self.lines.append(line)
        say(line)
        (self.out / "results.txt").write_text("\n".join(self.lines) + "\n")

    def failed(self):
        return [line for line in self.lines if line.startswith("FAILED")]


def ready_status():
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    try:
        with urllib.request.urlopen(f"https://127.0.0.1:{PANEL_PORT}/readyz", timeout=5, context=context) as answer:
            return answer.status
    except urllib.error.HTTPError as error:
        return error.code
    except OSError:
        return 0


def wait_for(what, probe, limit, every=5):
    deadline = time.monotonic() + limit
    while time.monotonic() < deadline:
        found = probe()
        if found:
            return found
        time.sleep(every)
    raise Failed(f"{what} did not happen within {limit} s")


def answer_medium(work, options, password, public_key):
    version = options.version
    values = {
        "netcfg/get_hostname": "keel-iso",
        "netcfg/hostname": "keel-iso",
        "passwd/root-password": password,
        "passwd/root-password-again": password,
        "keel-setup/products": ", ".join(options.products.split(",")),
        "keel-setup/version": version if version in ("stable", "beta") else "exact",
        "keel-setup/exact-version": "" if version in ("stable", "beta") else version,
        "keel-setup/ssh-key": public_key,
        "keel-setup/ssh-password": "true" if options.ssh_password else "false",
        "partman-auto/disk": "/dev/vda",
        "grub-installer/bootdev": "/dev/vda",
    }
    lines = []
    for line in (ROOT / "deploy/iso/answers.example.cfg").read_text().splitlines():
        words = line.split(" ", 3)
        if len(words) >= 3 and words[1] in values:
            line = " ".join([*words[:3], values.pop(words[1])])
        lines.append(line)
    if values:
        raise Failed(f"answers.example.cfg has no line for {', '.join(values)}")
    folder = work / "answers"
    folder.mkdir()
    answers = folder / "answers.cfg"
    answers.write_text("\n".join(lines) + "\n")
    if options.medium == "usb":
        medium = work / "answers.img"
        subprocess.run(["truncate", "-s", "16M", medium], check=True)
        subprocess.run(["mkfs.vfat", "-n", "KEELANSWERS", medium], check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["mcopy", "-i", medium, answers, "::answers.cfg"], check=True)
        return medium
    medium = work / "answers.iso"
    subprocess.run(["xorriso", "-as", "mkisofs", "-quiet", "-V", "KEELANSWERS", "-r", "-o", medium, folder], check=True)
    return medium


def key_on(screen):
    found = re.search(r"kok_[0-9a-f]{64}", screen)
    return found.group(0) if found else ""


def words(screen):
    return " ".join(screen.split())


def wait_for_debian(machine, guest):
    started = time.monotonic()
    next_shot = started
    same = []
    while time.monotonic() - started < INSTALL_WAIT:
        if time.monotonic() >= next_shot:
            same = [*same, machine.shot("installing")][-4:]
            next_shot += 90
            if len(same) == 4 and len(set(same)) == 1:
                say("the screen has not changed for four and a half minutes")
                break
        if guest.answers():
            say(f"the installed system answers after {int(time.monotonic() - started)} s")
            return
        time.sleep(10)
    machine.press("ctrl-alt-f4")
    time.sleep(2)
    machine.shot("installer-log")
    raise Failed("the installed system did not answer over SSH")


def console_matches(guest):
    screen, key = guest.inside("screen"), guest.inside("key")
    return key if key and key_on(screen) == key else ""


def wait_for_keel(machine, guest):
    def settled():
        state = guest.inside("state")
        return state if state in ("done", "failed") else ""
    time.sleep(15)
    machine.shot("first-start")
    state = wait_for("the end of the installation of Keel", settled, FIRST_START_WAIT)
    if state != "done":
        time.sleep(6)
        machine.shot("failed")
        raise Failed("Keel was not installed: " + words(guest.inside("screen")))


def refused_then_retried(machine, guest, checks):
    wait_for("the refusal of a product the release does not have", lambda: guest.inside("state") == "failed", FIRST_START_WAIT)
    time.sleep(6)
    machine.shot("product-missing")
    screen = words(guest.inside("screen"))
    checks.check("the console says why a release without the product was not installed",
                 "Keel was not installed" in screen and "not carried by this binary" in screen and "keel-setup retry" in screen)
    guest.run("echo 127.0.0.1 dl.globalart.hu >>/etc/hosts")
    guest.run("keel-setup retry --products panel --channel stable")
    wait_for("waiting for the channel", lambda: guest.inside("state") == "waiting", 120)
    time.sleep(6)
    machine.shot("channel-unreachable")
    checks.check("the console says that the channel cannot be reached", "cannot be read" in words(guest.inside("screen")))
    guest.run("sed -i /dl.globalart.hu/d /etc/hosts")


def digest_of(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def spoken(serial):
    text = serial.read_bytes().decode("utf-8", "replace")
    return words(re.sub(r"\x1b(\[[0-9;?]*[A-Za-z]|[()][A-Z0-9])", " ", text))


def leaves_the_disk_alone(options, out, disk, medium, checks, reason):
    before = digest_of(disk)
    machine = Machine(options.iso, options.firmware, out, options.memory, medium, options.medium, disk)
    try:
        time.sleep(BOOT_MENU_WAIT)
        machine.press("down", "down", "ret")
        wait_for("the note that the answers about the disk were not used",
                 lambda: "answers about the disk were not used" in spoken(machine.serial), 420)
        time.sleep(20)
        said = spoken(machine.serial)
        checks.check("the installer says that the disk is not empty and does not use the answers", reason in said, reason)
        checks.check("the installer waits for the person", "Write the changes" not in said and "Installing the base system" not in said)
    finally:
        try:
            machine.shot("installer")
            machine.installer_log(out / "installer-again.log")
        except (Failed, OSError) as error:
            say(f"no log of the installer: {error}")
        finally:
            machine.stop()
    checks.check("the disk is unchanged", before == digest_of(disk))


def kept(options, out):
    checks = Checks(out)
    work = pathlib.Path(tempfile.mkdtemp(prefix="keel-iso-answers."))
    try:
        guest = Guest(work)
        medium = answer_medium(work, options, secrets.token_hex(8), guest.public)
        leaves_the_disk_alone(options, out, options.disk.resolve(), medium, checks, "vda is not empty")
    finally:
        shutil.rmtree(work, ignore_errors=True)
    if checks.failed():
        raise Failed("\n".join(checks.failed()))


def keep_logs(guest, out):
    if guest.answers():
        (out / "keel-setup.log").write_text(guest.run("journalctl -u keel-setup -u keel-console --no-pager", check=False))
        (out / "installer.log").write_text(guest.run("cat /var/log/installer/syslog", check=False, timeout=60))


def retry_says(guest):
    guest.run("mv /var/lib/keel-setup/done /var/lib/keel-setup/started")
    said = guest.run("keel-setup retry 2>&1", check=False)
    guest.run("mv /var/lib/keel-setup/started /var/lib/keel-setup/done")
    return said.splitlines()[-1] if said else ""


def install(options, out):
    checks = Checks(out)
    work = pathlib.Path(tempfile.mkdtemp(prefix="keel-iso-answers."))
    guest = Guest(work)
    password = secrets.token_hex(8)
    medium = answer_medium(work, options, password, guest.public)
    machine = Machine(options.iso, options.firmware, out, options.memory, medium, options.medium)
    try:
        wait_for_debian(machine, guest)
        guest.copy_tools()
        if options.refused:
            refused_then_retried(machine, guest, checks)
        wait_for_keel(machine, guest)
        checks.check("/readyz answers 200 through the forwarded port", ready_status() == 200)
        first = wait_for("the setup link of the journal on the console", lambda: console_matches(guest), 60)
        checks.check("the setup link on the console matches the journal", bool(first))
        machine.shot("ready")
        checks.check("keel-setup link prints the same link", guest.run("keel-setup link").endswith(first))
        facts = dict(line.split("=", 1) for line in guest.inside("facts").splitlines())
        say(json.dumps(facts, indent=2))
        checks.check("root signs in with the password over SSH only when it was allowed",
                     guest.password_works(password) == options.ssh_password, f"PermitRootLogin {facts['permitrootlogin']}")
        checks.check("the database is UTF8", facts["encoding"] == "UTF8", facts["encoding"])
        checks.check("the machine booted from the expected firmware", facts["firmware"] == options.firmware, facts["firmware"])
        if options.firmware == "uefi":
            checks.check("Secure Boot is on", facts["secureboot"] == "1")
        checks.check("the server has the name of the answers", facts["hostname"] == "keel-iso", facts["hostname"])
        checks.check("no account can sign in but root", facts["accounts"] == "root", facts["accounts"])
        checks.check("no unit has failed", not facts["failed"].strip(), facts["failed"])
        checks.check("the release is installed", bool(facts["version"]), f"{facts['version']}; {facts['products']}")

        said = retry_says(guest)
        checks.check("retry sees that Keel has no administrator, and stops without the release to remove it with",
                     "uninstall.sh is missing" in said and ready_status() == 200, said)

        guest.run("systemctl restart keel.service", timeout=300)
        second = wait_for("the new setup link on the console", lambda: console_matches(guest), 60)
        checks.check("after a restart of Keel the console shows the new link", second != first)
        checks.check("the setup link creates the administrator", guest.inside("setup", secrets.token_hex(12)) == "200")
        wait_for("the link leaving the console", lambda: not key_on(guest.inside("screen")), 60)
        screen = words(guest.inside("screen"))
        checks.check("the console shows the address of the panel instead of the link", "Panel: https://10.0.2.15:1500/" in screen)
        machine.shot("administrator-exists")
        said = retry_says(guest)
        checks.check("retry removes nothing when Keel has an administrator",
                     "has an administrator already; nothing was removed" in said and ready_status() == 200, said)
        guest.run("systemctl mask --runtime postgresql.service && systemctl stop 'postgresql@*'")
        said = retry_says(guest)
        checks.check("retry removes nothing when PostgreSQL does not answer", "does not say whether Keel has an administrator" in said, said)

        boot = guest.run("cat /proc/sys/kernel/random/boot_id")
        guest.run("systemctl reboot", check=False)

        def back():
            return guest.answers() and guest.run("cat /proc/sys/kernel/random/boot_id", check=False) not in ("", boot)
        wait_for("the restart of the server", back, 300)
        wait_for("/readyz after the restart", lambda: ready_status() == 200, 180)
        checks.check("after a restart of the server Keel is ready again", True)
        time.sleep(5)
        screen = words(guest.inside("screen"))
        checks.check("after a restart the console shows the panel and no link", "Panel: https://10.0.2.15:1500/" in screen and not key_on(screen))
        machine.shot("after-restart")
        keep_logs(guest, out)
        if options.again:
            guest.run("systemctl poweroff", check=False)
            machine.process.wait(180)
            leaves_the_disk_alone(options, out, machine.disk, medium, checks, "vda has partitions")
    except Exception:
        try:
            if machine.process.poll() is None:
                machine.shot("last")
        except (Failed, OSError) as error:
            say(f"no last screenshot: {error}")
        raise
    finally:
        try:
            keep_logs(guest, out)
        finally:
            machine.stop()
            shutil.rmtree(work, ignore_errors=True)
    if checks.failed():
        raise Failed("\n".join(checks.failed()))


SCREENS = [
    ("hostname", ["ret"]),
    ("root-password", ["@password"]),
    ("products", ["shift-tab", "shift-tab", "ret"]),
    ("version", ["ret"]),
    ("ssh-key", ["ret"]),
    ("ssh-password", ["ret"]),
    ("partitioning", ["ret"]),
    ("disk", ["ret"]),
    ("partitions", ["ret"]),
    ("write-changes", []),
]


def screens(options, out):
    machine = Machine(options.iso, options.firmware, out, options.memory)
    try:
        seen = set()
        time.sleep(BOOT_MENU_WAIT)
        machine.shot("boot-menu")
        machine.press("ret")
        for name, keys in SCREENS:
            seen |= machine.settle(seen)
            machine.shot(name)
            for key in keys:
                if key == "@password":
                    machine.type("keel1234")
                    machine.press("tab", "tab")
                    machine.type("keel1234")
                    machine.press("ret")
                else:
                    machine.press(key)
    finally:
        machine.stop()


def serial(options, out):
    machine = Machine(options.iso, options.firmware, out, options.memory)
    try:
        time.sleep(BOOT_MENU_WAIT)
        machine.press("down", "down")
        machine.shot("boot-menu-serial")
        machine.press("ret")
        wait_for("the question of the host name on the serial console",
                 lambda: b"hostname" in machine.serial.read_bytes().lower(), 180)
        say("ok: the installer asks its questions on the serial console")
    except Failed:
        machine.shot("last")
        raise
    finally:
        machine.stop()


def main():
    parser = argparse.ArgumentParser(description="Install Keel from the ISO in QEMU and look at the result")
    parser.add_argument("case", choices=["install", "kept", "screens", "serial"])
    parser.add_argument("--iso", required=True, type=pathlib.Path)
    parser.add_argument("--out", required=True, type=pathlib.Path)
    parser.add_argument("--firmware", choices=["uefi", "bios"], default="uefi")
    parser.add_argument("--memory", type=int, default=4096)
    parser.add_argument("--products", default="panel")
    parser.add_argument("--version", default="beta")
    parser.add_argument("--ssh-password", action="store_true")
    parser.add_argument("--refused", action="store_true")
    parser.add_argument("--again", action="store_true")
    parser.add_argument("--medium", choices=["cd", "usb"], default="cd")
    parser.add_argument("--disk", type=pathlib.Path)
    options = parser.parse_args()
    options.out.mkdir(parents=True, exist_ok=True)
    try:
        {"install": install, "kept": kept, "screens": screens, "serial": serial}[options.case](options, options.out.resolve())
    except (Failed, subprocess.SubprocessError) as error:
        say(f"FAILED: {error}")
        sys.exit(1)


main()
