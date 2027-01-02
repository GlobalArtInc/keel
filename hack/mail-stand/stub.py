import os
import socket
import sys

ANSWER = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"


def main():
    path, asked = sys.argv[1:]
    os.umask(0o117)
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(path)
    listener.listen()
    while True:
        line, _ = listener.accept()
        with line, open(asked, "ab") as file:
            head = b""
            while b"\r\n\r\n" not in head and (part := line.recv(65536)):
                head += part
            file.write(head)
            file.flush()
            line.sendall(ANSWER)


main()
