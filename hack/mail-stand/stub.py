import os
import pwd
import socket
import sys

ANSWER = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"


def become(user):
    known = pwd.getpwnam(user)
    os.setgroups([])
    os.setgid(known.pw_gid)
    os.setuid(known.pw_uid)


def main():
    path, asked, user = sys.argv[1:]
    file = open(asked, "ab")
    become(user)
    os.umask(0o117)
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(path)
    listener.listen()
    while True:
        line, _ = listener.accept()
        with line:
            head = b""
            while b"\r\n\r\n" not in head and (part := line.recv(65536)):
                head += part
            if not head:
                continue
            file.write(head)
            file.flush()
            line.sendall(ANSWER)


main()
