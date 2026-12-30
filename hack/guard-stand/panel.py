import http.client
import json
import os
import socket
import ssl
import sys
import time

import h2.config
import h2.connection
import h2.events

PATIENCE = 8
PAUSE = 6
PAGE = {"page": 1, "pageSize": 500}


def token():
    with open("/root/stand/token", encoding="ascii") as kept:
        return kept.read().strip()


def unchecked():
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    return context


def source():
    address = os.environ.get("STAND_FROM")
    return (address, 0) if address else None


def failure(key, **params):
    return {"ok": False, "error": {"key": key, "params": params}}


class Panel:
    def __init__(self, host, port):
        self.host = host
        self.port = int(port)

    def authority(self):
        name = self.host.partition("%")[0]
        return f"[{name}]:{self.port}" if ":" in name else f"{name}:{self.port}"

    def wrapped(self, context):
        plain = socket.create_connection((self.host, self.port), PATIENCE, source())
        return context.wrap_socket(plain, server_hostname=None if "%" in self.host else self.host)

    def call(self, function, params):
        link = http.client.HTTPSConnection(self.host, self.port, context=unchecked(), timeout=PATIENCE)
        headers = {
            "Host": self.authority(),
            "Authorization": f"Bearer {token()}",
            "Content-Type": "application/json",
        }
        try:
            link.sock = self.wrapped(unchecked())
            link.request("POST", f"/api/v1/call/{function}", json.dumps(params), headers)
            return json.loads(link.getresponse().read())
        except TimeoutError:
            return failure("stand.timeout")
        except (OSError, http.client.HTTPException, ValueError) as error:
            return failure("stand.unreachable", reason=str(error))
        finally:
            link.close()

    def rows(self):
        listed = self.call("guard.port.list", PAGE)
        if not listed["ok"]:
            sys.exit(f"guard.port.list: {json.dumps(listed)}")
        return listed["data"]["data"]

    def row(self, row_id):
        found = [row for row in self.rows() if row["id"] == row_id]
        if not found:
            sys.exit(f"there is no row {row_id}")
        return found[0]

    def turning_on(self, wanted, accept):
        wanted = json.loads(wanted)
        answers = []
        for row in self.rows():
            if not row["isOffered"]:
                continue
            to = wanted.pop(row["id"], "everyone")
            if isinstance(to, list):
                answers.append({"id": row["id"], "openTo": "addresses", "addresses": to})
            else:
                answers.append({"id": row["id"], "openTo": to})
        if wanted:
            sys.exit(f"not offered at turning on: {', '.join(wanted)}")
        return "guard.firewall.on", {"ports": answers, "accept": json.loads(accept)}

    def closing(self, row_id):
        return "guard.port.close", {"id": row_id, "revision": self.row(row_id)["revision"], "accept": []}

    def editing(self, row_id, open_to, addresses="[]", accept="[]"):
        return "guard.port.edit", {
            "id": row_id,
            "revision": self.row(row_id)["revision"],
            "openTo": open_to,
            "addresses": json.loads(addresses),
            "accept": json.loads(accept),
        }


class Held:
    def __init__(self, panel):
        self.authority = panel.authority()
        context = unchecked()
        context.set_alpn_protocols(["h2"])
        self.link = panel.wrapped(context)
        if self.link.selected_alpn_protocol() != "h2":
            sys.exit("the panel does not speak HTTP/2")
        config = h2.config.H2Configuration(client_side=True, header_encoding="utf-8")
        self.state = h2.connection.H2Connection(config=config)
        self.state.initiate_connection()
        self.link.sendall(self.state.data_to_send())

    def call(self, function, params):
        stream = self.state.get_next_available_stream_id()
        body = json.dumps(params).encode()
        self.state.send_headers(
            stream,
            [
                (":method", "POST"),
                (":authority", self.authority),
                (":scheme", "https"),
                (":path", f"/api/v1/call/{function}"),
                ("authorization", f"Bearer {token()}"),
                ("content-type", "application/json"),
                ("content-length", str(len(body))),
            ],
        )
        self.state.send_data(stream, body, end_stream=True)
        self.link.sendall(self.state.data_to_send())
        said = b""
        while True:
            chunk = self.link.recv(65536)
            if not chunk:
                raise EOFError("closed")
            for event in self.state.receive_data(chunk):
                if isinstance(event, h2.events.DataReceived) and event.stream_id == stream:
                    said += event.data
                    self.state.acknowledge_received_data(event.flow_controlled_length, stream)
                elif isinstance(event, h2.events.StreamEnded) and event.stream_id == stream:
                    self.link.sendall(self.state.data_to_send())
                    return json.loads(said)
            self.link.sendall(self.state.data_to_send())

    def outcome(self, function, params):
        try:
            return self.call(function, params)
        except (ConnectionResetError, BrokenPipeError):
            return "reset"
        except TimeoutError:
            return "timeout"
        except (EOFError, ssl.SSLEOFError):
            return "closed"


def held(panel, function, params):
    link = Held(panel)
    link.call("guard.firewall.get", {})
    time.sleep(PAUSE)
    idle = link.outcome("guard.firewall.get", {})
    change = link.call(function, params)
    seen = {"idle": idle, "change": change}
    if change["ok"]:
        keep = {"id": change["data"]["id"]}
        time.sleep(PAUSE)
        seen["held"] = link.outcome("guard.firewall.keep", keep)
        seen["fresh"] = panel.call("guard.firewall.keep", keep)
    return seen


def main(host, port, verb, *rest):
    panel = Panel(host, port)
    if verb == "call":
        said = panel.call(rest[0], json.loads(rest[1]))
    elif verb == "row":
        said = panel.row(rest[0])
    elif verb == "on":
        said = panel.call(*panel.turning_on(*rest))
    elif verb == "close":
        said = panel.call(*panel.closing(rest[0]))
    elif verb == "edit":
        said = panel.call(*panel.editing(*rest))
    elif verb == "held-on":
        said = held(panel, *panel.turning_on(*rest))
    elif verb == "held-edit":
        said = held(panel, *panel.editing(*rest))
    else:
        sys.exit(f"unknown verb {verb}")
    print(json.dumps(said))


if __name__ == "__main__":
    main(*sys.argv[1:])
