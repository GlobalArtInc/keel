import base64
import imaplib
import os
import smtplib
import ssl
import sys

NAME = "mail.stand.test"
CERTIFICATE = "work/server.crt"
ADDRESSES = {"25": "127.0.0.1", "25-outside": "192.0.2.1"}
NOBODY = "-"


def trusted():
    context = ssl.create_default_context(cafile=CERTIFICATE)
    context.verify_flags &= ~ssl.VERIFY_X509_STRICT
    context.verify_flags |= ssl.VERIFY_X509_PARTIAL_CHAIN
    return context


def connected(way):
    port = int(way.partition("-")[0])
    if port == 465:
        return smtplib.SMTP_SSL(NAME, port, timeout=60, context=trusted())
    smtp = smtplib.SMTP(ADDRESSES.get(way, NAME), port, timeout=60)
    if way == "587":
        smtp.starttls(context=trusted())
    smtp.ehlo()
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


def send(way, login, sender, recipient):
    try:
        with connected(way) as smtp:
            if login != NOBODY:
                sign_in(smtp, way, login)
            smtp.sendmail(sender, [recipient], sys.stdin.buffer.read())
    except smtplib.SMTPRecipientsRefused as refused:
        code, said = refused.recipients[recipient]
        return f"{code} {said.decode()}"
    except smtplib.SMTPResponseException as refused:
        said = refused.smtp_error
        return f"{refused.smtp_code} {said.decode() if isinstance(said, bytes) else said}"
    return "250 sent"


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


def main():
    verb, *args = sys.argv[1:]
    print({"send": send, "folders": folders, "enter": enter}[verb](*args))


main()
