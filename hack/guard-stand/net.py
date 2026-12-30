import ftplib
import io
import os
import selectors
import socket
import sys

ANSWER = b"answers\n"


def listen(tcp_ports, udp_ports):
    watched = selectors.DefaultSelector()
    for port in map(int, tcp_ports.split(",")):
        server = socket.create_server(("::", port), family=socket.AF_INET6, dualstack_ipv6=True)
        watched.register(server, selectors.EVENT_READ, "tcp")
    for port in map(int, udp_ports.split(",")):
        server = socket.socket(socket.AF_INET6, socket.SOCK_DGRAM)
        server.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0)
        server.bind(("::", port))
        watched.register(server, selectors.EVENT_READ, "udp")
    while True:
        for key, _ in watched.select():
            try:
                if key.data == "tcp":
                    peer, _ = key.fileobj.accept()
                    with peer:
                        peer.sendall(ANSWER)
                else:
                    _, sender = key.fileobj.recvfrom(64)
                    key.fileobj.sendto(ANSWER, sender)
            except OSError as error:
                print(error, file=sys.stderr, flush=True)


def connect(source, address, port):
    return socket.create_connection((address, int(port)), 3, None if source == "-" else (source, 0))


def answer(job):
    try:
        print(job())
    except TimeoutError:
        print("timeout")
    except ConnectionRefusedError:
        print("refused")
    except OSError as error:
        print(f"errno={error.errno}")


def tcp(source, address, port):
    def job():
        with connect(source, address, port):
            return "open"

    answer(job)


def banner(source, address, port):
    def job():
        with connect(source, address, port) as peer:
            return "open " + peer.makefile("rb").readline().decode(errors="replace").strip()

    answer(job)


def udp(source, address, port):
    def job():
        family = socket.AF_INET6 if ":" in address else socket.AF_INET
        with socket.socket(family, socket.SOCK_DGRAM) as peer:
            peer.settimeout(2)
            peer.bind((source, 0))
            peer.connect((address, int(port)))
            peer.send(b"knock")
            return "open" if peer.recv(64) == ANSWER else "silent"

    answer(job)


def ftp(address, user, password):
    sent = os.urandom(1 << 20)
    received = io.BytesIO()
    with ftplib.FTP() as client:
        client.connect(address, 21, timeout=10)
        client.login(user, password)
        client.set_pasv(True)
        client.storbinary("STOR stand.bin", io.BytesIO(sent))
        client.retrbinary("RETR stand.bin", received.write)
    if received.getvalue() != sent:
        sys.exit(f"sent {len(sent)} bytes, {len(received.getvalue())} came back")
    print("same")


if __name__ == "__main__":
    {"listen": listen, "tcp": tcp, "banner": banner, "udp": udp, "ftp": ftp}[sys.argv[1]](*sys.argv[2:])
