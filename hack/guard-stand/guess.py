import ftplib
import imaplib
import os
import secrets
import smtplib
import socket
import ssl
import subprocess
import sys
import tempfile
import time
from pathlib import Path

TIMEOUT = 90

plain_connection = socket.create_connection


def wrong():
    return secrets.token_hex(8)


def leave_from(source):
    def connection(address, timeout=TIMEOUT, *_, **__):
        return plain_connection(address, timeout, (source, 0))

    socket.create_connection = connection


def trusting():
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    return context


def tell(refusal):
    print(f"{time.time():.1f} said: {refusal}", flush=True)


def imap(server, login):
    client = imaplib.IMAP4_SSL(server, 993, ssl_context=trusting(), timeout=TIMEOUT)
    try:
        client.authenticate("PLAIN", lambda _: f"\0{login}\0{wrong()}".encode())
    except imaplib.IMAP4.error as refusal:
        return str(refusal)
    finally:
        client.logout()
    return None


def imap_held(server, login):
    client = imaplib.IMAP4_SSL(server, 993, ssl_context=trusting(), timeout=TIMEOUT)
    while True:
        try:
            client.authenticate("PLAIN", lambda _: f"\0{login}\0{wrong()}".encode())
        except imaplib.IMAP4.abort:
            return None
        except imaplib.IMAP4.error as refusal:
            tell(refusal)


def smtp(server, login, port, way):
    if port == 465:
        client = smtplib.SMTP_SSL(server, port, timeout=TIMEOUT, context=trusting())
    else:
        client = smtplib.SMTP(server, port, timeout=TIMEOUT)
        client.starttls(context=trusting())
    with client:
        client.ehlo()
        client.user, client.password = login, wrong()
        answer = {"PLAIN": client.auth_plain, "LOGIN": client.auth_login}[way]
        try:
            client.auth(way, answer)
        except smtplib.SMTPAuthenticationError as refusal:
            return str(refusal)
    return None


def smtps(server, login):
    return smtp(server, login, 465, "PLAIN")


def submission(server, login):
    return smtp(server, login, 587, "LOGIN")


def ftp(server, login):
    with ftplib.FTP(timeout=TIMEOUT) as client:
        client.connect(server, 21)
        try:
            client.login(login, wrong())
        except ftplib.error_perm as refusal:
            return str(refusal)
    return None


def ssh(server, login, source, keys=0):
    with tempfile.TemporaryDirectory() as folder:
        askpass = Path(folder, "askpass")
        askpass.write_text(f"#!/bin/sh\necho {wrong()}\n")
        askpass.chmod(0o700)
        command = ["ssh", "-F", "none", "-b", source, "-l", login]
        for option in (
            "StrictHostKeyChecking=no",
            "UserKnownHostsFile=/dev/null",
            f"PubkeyAuthentication={'yes' if keys else 'no'}",
            "IdentitiesOnly=yes",
            "NumberOfPasswordPrompts=1",
            "ConnectTimeout=20",
        ):
            command += ["-o", option]
        for number in range(keys):
            key = str(Path(folder, f"key{number}"))
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key], check=True)
            command += ["-i", key]
        environment = os.environ | {"SSH_ASKPASS": str(askpass), "SSH_ASKPASS_REQUIRE": "force"}
        done = subprocess.run(
            [*command, server, "true"],
            env=environment,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=TIMEOUT,
        )
    said = done.stderr.strip().splitlines()[-1:] or ["nothing"]
    if "Permission denied" not in said[0]:
        raise OSError(said[0])
    return said[0]


def main():
    way, source, server, login, seconds = sys.argv[1:]
    leave_from(source)
    ways = {
        "imaps": imap,
        "imaps-held": imap_held,
        "smtps": smtps,
        "submission": submission,
        "ftp": ftp,
        "ssh": lambda server, login: ssh(server, login, source),
        "ssh-keys": lambda server, login: ssh(server, login, source, 3),
    }
    until = time.monotonic() + float(seconds)
    while time.monotonic() < until:
        try:
            said = ways[way](server, login)
        except (OSError, EOFError, smtplib.SMTPException, imaplib.IMAP4.error) as broken:
            print(f"{time.time():.1f} broken: {broken!r}", flush=True)
        else:
            if said is not None:
                tell(said)
        time.sleep(0.5)


main()
