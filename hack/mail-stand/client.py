import base64
import imaplib
import os
import smtplib
import socket
import ssl
import sys
import time
from pathlib import Path

NAME = "mail.stand.test"
CERTIFICATE = "work/server.crt"
SUBMIT = "/run/keel-mail/submit.sock"
READ = "/run/keel-mail/imap.sock"
ADDRESSES = {"25": "127.0.0.1", "25-outside": "192.0.2.1"}
NOBODY = "-"
ENTRY = "/private/vendor/keel/stand"


def trusted():
    context = ssl.create_default_context(cafile=CERTIFICATE)
    context.verify_flags &= ~ssl.VERIFY_X509_STRICT
    context.verify_flags |= ssl.VERIFY_X509_PARTIAL_CHAIN
    return context


def untrusted():
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    return context


class OverUnix(smtplib.SMTP):
    def _get_socket(self, host, port, timeout):
        line = socket.socket(socket.AF_UNIX)
        line.settimeout(timeout)
        line.connect(SUBMIT)
        return line


class ReadOverUnix(imaplib.IMAP4):
    def _create_socket(self, timeout):
        line = socket.socket(socket.AF_UNIX)
        line.settimeout(60)
        line.connect(READ)
        return line


def connected(way):
    if way == "unix":
        return OverUnix(NAME, local_hostname="localhost", timeout=60)
    port = int(way.partition("-")[0])
    if port == 465:
        smtp = smtplib.SMTP_SSL(NAME, port, timeout=60, context=trusted())
    else:
        smtp = smtplib.SMTP(ADDRESSES.get(way, NAME), port, timeout=60)
    if way == "587":
        smtp.starttls(context=trusted())
    code, said = smtp.ehlo()
    if code != 250:
        raise smtplib.SMTPHeloError(code, said)
    return smtp


def sign_in(smtp, way, login):
    password = os.environ["STAND_PASSWORD"]
    if smtp.has_extn("auth"):
        if way == "465":
            smtp.user, smtp.password = login, password
            smtp.ehlo()
            smtp.auth("LOGIN", smtp.auth_login)
        else:
            smtp.login(login, password)
        return
    pair = base64.b64encode(f"\0{login}\0{password}".encode()).decode()
    code, said = smtp.docmd("AUTH", f"PLAIN {pair}")
    if code != 235:
        raise smtplib.SMTPAuthenticationError(code, said)


def answer(work):
    try:
        refused = work()
    except smtplib.SMTPRecipientsRefused as error:
        refused = error.recipients
    except smtplib.SMTPResponseException as error:
        said = error.smtp_error
        return f"{error.smtp_code} {said.decode() if isinstance(said, bytes) else said}"
    for code, said in refused.values():
        return f"{code} {said.decode()}"
    return "250 sent"


def send(way, login, sender, *recipients):
    def work():
        with connected(way) as smtp:
            if login != NOBODY:
                sign_in(smtp, way, login)
            return smtp.sendmail(sender, recipients, sys.stdin.buffer.read())

    return answer(work)


def spoilt(way, login, to):
    letter = sys.stdin.buffer.read().replace(b"%00", b"\0")

    def work():
        with connected(way) as smtp:
            sign_in(smtp, way, login)
            return smtp.sendmail(login, [to], letter)

    return answer(work)


def recipient(way, login, line):
    with connected(way) as smtp:
        sign_in(smtp, way, login)
        smtp.mail(login)
        code, said = smtp.docmd("RCPT", line)
    return f"{code} {said.decode()}"


def twice(way, login, to, first, second):
    letter = sys.stdin.buffer.read()
    with connected(way) as smtp:
        sign_in(smtp, way, login)
        print(answer(lambda: smtp.sendmail(login, [to], letter)), flush=True)
        Path(first).touch()
        until = time.monotonic() + 200
        while not Path(second).exists() and time.monotonic() < until:
            time.sleep(0.2)
        return answer(lambda: smtp.sendmail(login, [to], letter))


def folders(login):
    with imaplib.IMAP4_SSL(NAME, ssl_context=trusted()) as imap:
        imap.login(login, os.environ["STAND_PASSWORD"])
        _, listed = imap.list()
        _, subscribed = imap.lsub()
        _, letters = imap.select("INBOX", readonly=True)
    lines = [f"list {line.decode()}" for line in listed]
    lines += [f"lsub {line.decode()}" for line in subscribed]
    return "\n".join([*lines, f"letters {letters[0].decode()}"])


def enter(login):
    with imaplib.IMAP4("127.0.0.1") as imap:
        imap.login(login, os.environ["STAND_PASSWORD"])
    return "let in"


def entry(login, *values):
    with ReadOverUnix() as imap:
        imap.login(login, os.environ["STAND_PASSWORD"])
        asked = [("SETMETADATA", f'({ENTRY} "{value}")') for value in values]
        for name, what in [*asked, ("GETMETADATA", f"({ENTRY})")]:
            status, told = imap._simple_command(name, '""', what)
            if status != "OK":
                sys.exit(f"{name}: {status} {told}")
        _, lines = imap.response("METADATA")
    parts = [line if isinstance(line, tuple) else (line,) for line in lines if line]
    return b"".join(part for line in parts for part in line).decode()


def entries_outside(login):
    answers = []
    for way in [
        lambda: imaplib.IMAP4("127.0.0.1"),
        lambda: imaplib.IMAP4_SSL("::1", ssl_context=untrusted()),
        lambda: imaplib.IMAP4_SSL("192.0.2.1", ssl_context=untrusted()),
    ]:
        with way() as imap:
            imap.login(login, os.environ["STAND_PASSWORD"])
            for name, what in [("SETMETADATA", f'({ENTRY} "theirs")'), ("GETMETADATA", f"({ENTRY})")]:
                status, _ = imap._simple_command(name, '""', what)
                answers.append(status)
    return " ".join(answers)


def greets():
    try:
        with socket.create_connection(("127.0.0.1", 143), timeout=2) as line:
            return line.recv(64).startswith(b"* OK")
    except OSError:
        return False


def silence(while_there):
    heard, longest = time.monotonic(), 0.0
    while Path(while_there).exists():
        is_there = greets()
        now = time.monotonic()
        longest = max(longest, now - heard)
        if is_there:
            heard = now
        time.sleep(0.1)
    return round(longest * 1000)


def main():
    imaplib.Commands.update(GETMETADATA=("AUTH",), SETMETADATA=("AUTH",))
    verb, *args = sys.argv[1:]
    verbs = {
        "send": send,
        "recipient": recipient,
        "spoilt": spoilt,
        "twice": twice,
        "folders": folders,
        "enter": enter,
        "entry": entry,
        "entries-outside": entries_outside,
        "silence": silence,
    }
    print(verbs[verb](*args))


main()
