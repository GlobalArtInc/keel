#!/usr/bin/env bash
set -euo pipefail

python3 -I - "$@" <<'EOF'
import argparse
import collections
import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile

SAME, DIFFERENT, UNASKED = 0, 1, 2
TIMEOUT = 5
ANSWERED = ("NOERROR", "NXDOMAIN")
FOLDED = ("CNAME", "DNAME", "MX", "NS", "PTR", "SRV")
STRINGS = ("SPF", "TXT")
GENERATED = ("CDNSKEY", "CDS", "DNSKEY", "NSEC", "NSEC3", "NSEC3PARAM", "RRSIG")
APEX = ("NS", "SOA")
FORMAT = "keel-import-mgr5"
MEMBER_LIMIT = 256 * 1024 * 1024
CELL_LIMIT = 4096
USAGE = ("hack/import-compare.sh [--archive FILE] [--records FILE]... [--ttl] OLD NEW [ZONE...]"
         "  |  --self-test")
HELP = """compare the answers of two name servers for every name and type of some zones

  OLD, NEW   a server address or name, optionally HOST#PORT
  ZONE       a zone name; with --archive and no ZONE every zone of the archive
  --archive FILE
             the tar of the reader (read-mgr5.py): the names and types of every zone come from
             its PowerDNS rows, so a record that Keel lost is found, and the types Keel does not
             carry are asked as well. Recommended first. A zone the archive holds as a zone file
             needs a zone transfer or --records. It may be combined with either: the names are
             united. Rows with a damaged or an oversized cell are counted and said
  --records FILE
             the JSON answer of "keel ctl dns.record.list zone=ID" for the zone; one file per
             ZONE, in the order of the zones
  --ttl      a different TTL counts as a difference (it is shown either way)
  --self-test  run the built-in checks with canned answers

Without --records a zone transfer of the zone from OLD is tried too; it is needed when neither the
archive nor the records give the names of a zone, and the script stops for that zone without it.
dig +norec +noall +answer +comments asks each server directly (-q NAME -t TYPE); the comments are
read for the status alone: anything but NOERROR and NXDOMAIN means the server was not asked.
Answers are compared without their order; names and the targets of NS, CNAME, MX, PTR, SRV and
DNAME records without case; the strings of a TXT record are joined first, and when only their
split differs it is printed as "split differently" and not counted. SOA and the NS of the apex
differ by design: they are printed apart and never counted.
exit code: 0 equal, 1 different, 2 could not ask"""

Row = collections.namedtuple("Row", "owner klass rtype key raw ttl pieces")
Archive = collections.namedtuple("Archive", "zones files damaged left_out")


class Unasked(Exception):
    pass


def real_run(command):
    try:
        done = subprocess.run(
            command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=TIMEOUT * 4
        )
    except FileNotFoundError:
        raise Unasked("dig is not installed")
    except subprocess.TimeoutExpired:
        raise Unasked(f"{' '.join(command)} did not finish")
    if done.returncode != 0:
        reason = done.stderr.decode("utf-8", "replace").strip() or done.stdout.decode(
            "utf-8", "replace"
        ).strip()
        raise Unasked(f"{' '.join(command)} failed with {done.returncode}: {reason}")
    return done.stdout.decode("utf-8", "replace")


def dig(run, server, name, rtype, comments):
    host, _, port = server.partition("#")
    target = ["@" + host] + (["-p", port] if port else [])
    options = ["+norec", "+noall", "+answer"] + (["+comments"] if comments else [])
    options += [f"+time={TIMEOUT}", "+tries=1"]
    return run(["dig"] + options + target + ["-q", name, "-t", rtype])


def strings_of(rdata):
    pieces, index, size = [], 0, len(rdata)
    while index < size:
        if rdata[index].isspace():
            index += 1
            continue
        quoted = rdata[index] == '"'
        index += 1 if quoted else 0
        piece = bytearray()
        while True:
            if index >= size:
                if quoted:
                    raise Unasked(f"a string without its closing quote: {rdata!r}")
                break
            char = rdata[index]
            if quoted and char == '"':
                index += 1
                break
            if not quoted and char.isspace():
                break
            if char == "\\":
                digits = rdata[index + 1:index + 4]
                if len(digits) == 3 and digits.isdigit():
                    if int(digits) > 255:
                        raise Unasked(f"an escape beyond \\255: {rdata!r}")
                    piece.append(int(digits))
                    index += 4
                    continue
                if index + 1 >= size:
                    raise Unasked(f"an escape without a character: {rdata!r}")
                piece.extend(rdata[index + 1].encode("utf-8"))
                index += 2
                continue
            piece.extend(char.encode("utf-8"))
            index += 1
        pieces.append(bytes(piece))
    return pieces


def rows_of(text, server, what):
    rows = []
    for line in text.splitlines():
        if not line.strip() or line.startswith(";"):
            continue
        fields = line.split(None, 4)
        if len(fields) != 5 or not fields[1].isdigit():
            raise Unasked(f"{server} answered {what} with a line that is not a record: {line!r}")
        owner, ttl, klass, rtype, rdata = fields
        rtype, rdata, pieces = rtype.upper(), rdata.strip(), None
        if rtype in STRINGS:
            pieces = tuple(strings_of(rdata))
            key = b"".join(pieces).decode("latin-1")
        elif rtype in FOLDED:
            key = rdata.lower()
        else:
            key = rdata
        rows.append(Row(owner.lower().rstrip("."), klass.upper(), rtype, key, rdata, int(ttl),
                        pieces))
    return rows


def ask(run, server, name, rtype):
    text = dig(run, server, name, rtype, True)
    status = None
    for line in text.splitlines():
        if "status:" in line:
            status = line.split("status:", 1)[1].split(",", 1)[0].strip()
    if status is None:
        raise Unasked(f"{server} sent no header for {name} {rtype}")
    if status not in ANSWERED:
        raise Unasked(f"{server} answered {status} for {name} {rtype}")
    return rows_of(text, server, f"{name} {rtype}")


def transfer(run, server, zone):
    try:
        rows = rows_of(dig(run, server, zone, "AXFR", False), server, f"the transfer of {zone}")
    except Unasked as error:
        raise Unasked(f"{server} does not give the zone {zone} by transfer ({error})")
    if not any(row.rtype == "SOA" for row in rows):
        raise Unasked(f"{server} does not give the zone {zone} by transfer")
    return {(row.owner, row.rtype) for row in rows if row.rtype not in GENERATED}


def qualified(name, zone):
    name = name.strip().lower()
    if name in ("", "@"):
        return zone
    if name.endswith("."):
        return name.rstrip(".")
    return f"{name}.{zone}"


def from_records(path, zone):
    try:
        with open(path, encoding="utf-8") as handle:
            body = json.load(handle)
    except (OSError, ValueError) as error:
        raise Unasked(f"{path} cannot be read: {error}")
    page = body.get("data", body) if isinstance(body, dict) else body
    total = None
    if isinstance(page, dict):
        total = page.get("total")
        page = page.get("data")
    if not isinstance(page, list):
        raise Unasked(f"{path} is not the answer of dns.record.list")
    if isinstance(total, int) and total > len(page):
        raise Unasked(f"{path} holds {len(page)} of {total} records; list them all")
    found = set()
    for record in page:
        if not isinstance(record, dict) or "name" not in record or "type" not in record:
            raise Unasked(f"{path} holds a record without a name and a type")
        found.add((qualified(str(record["name"]), zone), str(record["type"]).upper()))
    return found


def read_archive(path):
    try:
        tar = tarfile.open(path, "r:")
    except (OSError, tarfile.TarError) as error:
        raise Unasked(f"{path} is not a tar: {error}")

    def member(name):
        try:
            info = tar.getmember(name)
        except KeyError:
            return None
        if not info.isreg() or info.size > MEMBER_LIMIT:
            raise Unasked(f"{path}: {name} is not a regular file of a sensible size")
        try:
            return json.loads(tar.extractfile(info).read().decode("utf-8"))
        except (OSError, ValueError, tarfile.TarError) as error:
            raise Unasked(f"{path}: {name} cannot be read: {error}")

    with tar:
        manifest = member("keel-import/manifest.json")
        if not isinstance(manifest, dict) or manifest.get("format") != FORMAT:
            raise Unasked(f"{path} is not an archive of the reader (format {FORMAT})")
        domains, records = member("dns/pdns/domains.json"), member("dns/pdns/records.json")
        index = member("dns/bind/index.json")
    zones, damaged = {}, 0
    if domains is not None:
        names = {}
        try:
            id_at, name_at = domains["columns"].index("id"), domains["columns"].index("name")
            for row in domains["rows"]:
                names[row[id_at]] = str(row[name_at]).strip().lower().rstrip(".")
            columns = records["columns"] if records is not None else []
            wanted = [columns.index(column) for column in ("domain_id", "name", "type")]
            disabled = columns.index("disabled") if "disabled" in columns else None
            rows = records["rows"] if records is not None else []
        except (KeyError, ValueError, TypeError, IndexError, AttributeError):
            raise Unasked(f"{path}: the PowerDNS tables are not in the columns the reader writes")
        for zone in names.values():
            zones.setdefault(zone, set())
        for row in rows:
            owner, name, rtype = (row[at] if at < len(row) else None for at in wanted)
            readable = all(
                isinstance(cell, str) and cell and "\ufffd" not in cell
                and len(cell.encode("utf-8")) <= CELL_LIMIT
                for cell in (name, rtype)
            )
            if not readable or owner not in names:
                damaged += 1
            elif disabled is None or not row[disabled]:
                zones[names[owner]].add((name.strip().lower().rstrip("."), rtype.upper()))
    files = set()
    for entry in index or []:
        if isinstance(entry, dict) and isinstance(entry.get("zone"), str):
            zone = entry["zone"].strip().lower().rstrip(".")
            if zone not in zones:
                files.add(zone)
    skipped = manifest.get("skipped")
    left_out = sum(
        1 for item in (skipped if isinstance(skipped, list) else [])
        if isinstance(item, dict) and str(item.get("path", "")).startswith("dns/pdns/records.json")
    )
    return Archive(zones, files, damaged, left_out)


def names_of(run, args, archive, records, zone, out):
    pairs, held = set(), False
    if archive is not None and zone in archive.zones:
        pairs |= archive.zones[zone]
        held = True
    if records is not None:
        pairs |= from_records(records, zone)
        held = True
    else:
        try:
            pairs |= transfer(run, args.old, zone)
            held = True
        except Unasked as error:
            if archive is not None and zone in archive.files:
                raise Unasked(
                    f"the zone {zone} is held by the archive as a zone file: it needs a zone "
                    f"transfer or --records FILE ({error})"
                )
            if not held:
                raise Unasked(f"{error}; give --archive FILE or --records FILE")
            out.append(f"  no transfer of {zone}, the names are those of the archive")
    return pairs


def compare_zone(run, args, archive, zone, records, out):
    zone = zone.strip().lower().rstrip(".")
    pairs = names_of(run, args, archive, records, zone, out)
    pairs |= {(zone, kind) for kind in APEX}
    counted, by_design, ttl_only, split = 0, 0, 0, 0
    for name, rtype in sorted(pairs):
        old = ask(run, args.old, name, rtype)
        new = ask(run, args.new, name, rtype)
        left = {row[:4]: row for row in old}
        right = {row[:4]: row for row in new}
        label = f"{name} {rtype}"
        if name == zone and rtype in APEX:
            if set(left) != set(right):
                by_design += 1
                out.append(f"  by design  {label}: old {sorted(k[3] for k in left)} "
                           f"new {sorted(k[3] for k in right)}")
            continue
        for key in sorted(set(left) - set(right)):
            counted += 1
            out.append(f"  only on {args.old}: {label} {left[key].raw}")
        for key in sorted(set(right) - set(left)):
            counted += 1
            out.append(f"  only on {args.new}: {label} {right[key].raw}")
        for key in sorted(set(left) & set(right)):
            before, after = left[key], right[key]
            if before.ttl != after.ttl:
                ttl_only += 1
                counted += 1 if args.ttl else 0
                out.append(f"  ttl {before.ttl} against {after.ttl}: {label} {key[3]}"
                           + ("" if args.ttl else " (not counted)"))
            if before.pieces != after.pieces:
                split += 1
                out.append(f"  split differently: {label} {before.raw} against {after.raw}"
                           " (not counted)")
    out.append(f"zone {zone}: {len(pairs)} names and types, {counted} different, "
               f"{ttl_only} with another TTL, {split} split differently, "
               f"{by_design} apex set(s) by design")
    return counted


def parse(argv):
    parser = argparse.ArgumentParser(usage=USAGE, add_help=False)
    parser.add_argument("--archive")
    parser.add_argument("--records", action="append", default=[])
    parser.add_argument("--ttl", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("servers", nargs="*")
    return parser.parse_args(argv)


def drive(argv, run, out, problems):
    try:
        args = parse(argv)
    except SystemExit:
        raise Unasked(f"usage: {USAGE}")
    if len(args.servers) < 2 or (len(args.servers) < 3 and not args.archive):
        raise Unasked(f"usage: {USAGE}")
    args.old, args.new, zones = args.servers[0], args.servers[1], args.servers[2:]
    archive = read_archive(args.archive) if args.archive else None
    if archive is not None:
        out.append(
            f"archive: {len(archive.zones)} zones from PowerDNS rows, {len(archive.files)} held "
            f"as zone files, {archive.damaged} rows with a damaged or an oversized cell, "
            f"{archive.left_out} rows left out by the reader"
        )
        if archive.damaged or archive.left_out:
            out.append("  the names of those rows cannot be asked")
        if not zones:
            zones = sorted(set(archive.zones) | archive.files)
    if args.records and len(args.records) != len(zones):
        raise Unasked("give one --records FILE for each ZONE, in the order of the zones")
    different = 0
    for index, zone in enumerate(zones):
        records = args.records[index] if args.records else None
        try:
            different += compare_zone(run, args, archive, zone, records, out)
        except Unasked as error:
            problems.append(f"zone {zone} was not compared: {error}")
    return DIFFERENT if different else SAME


def main(argv, run=real_run, emit=print, complain=None):
    if argv and argv[0] in ("-h", "--help"):
        emit(HELP)
        return SAME
    out, problems = [], []
    try:
        code = drive(argv, run, out, problems)
    except Unasked as error:
        problems.append(str(error))
        code = UNASKED
    for line in out:
        emit(line)
    for problem in problems:
        message = f"import-compare: {problem}"
        if complain is None:
            print(message, file=sys.stderr)
        else:
            complain(message)
    return UNASKED if problems else code


def answer(status, *lines):
    header = f";; ->>HEADER<<- opcode: QUERY, status: {status}, id: 1\n"
    return header + "".join(line + "\n" for line in lines)


def archive_of(directory, domains, rows, index=None, skipped=None, name="old.tar"):
    path = os.path.join(directory, name)
    members = {
        "keel-import/manifest.json": {"format": FORMAT, "version": 1, "skipped": skipped or []},
        "dns/pdns/domains.json": {"columns": ["id", "name"], "rows": domains},
        "dns/pdns/records.json": {"columns": ["domain_id", "name", "type", "content", "disabled"],
                                  "rows": rows},
    }
    if index is not None:
        members["dns/bind/index.json"] = index
    with tarfile.open(path, "w", format=tarfile.PAX_FORMAT) as tar:
        for member, value in members.items():
            data = json.dumps(value).encode("utf-8")
            info = tarfile.TarInfo(member)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
    return path


def self_test():
    old = "198.51.100.1"
    new = "198.51.100.2"
    seen = []

    def canned(table):
        def run(command):
            seen.append(command)
            host = [part for part in command if part.startswith("@")][0][1:]
            name = command[command.index("-q") + 1]
            rtype = command[command.index("-t") + 1]
            key = (host, name, rtype)
            if key not in table:
                raise Unasked(f"no canned answer for {key}")
            return table[key]
        return run

    def table(extra=None, ttl=300, case="Web.Example.org."):
        both = {
            ("a", "example.org", "A"): answer("NOERROR", f"Example.org. {ttl} IN A 192.0.2.1",
                                              f"example.org. {ttl} IN A 192.0.2.2"),
            ("b", "example.org", "A"): answer("NOERROR", "example.org. 300 IN A 192.0.2.2",
                                              "EXAMPLE.org. 300 IN A 192.0.2.1"),
            ("a", "www.example.org", "CNAME"): answer("NOERROR",
                                                      f"www.example.org. 300 IN CNAME {case}"),
            ("b", "www.example.org", "CNAME"): answer(
                "NOERROR", "WWW.example.org. 300 IN CNAME web.example.org."),
            ("a", "example.org", "SOA"): answer("NOERROR", "example.org. 300 IN SOA ns1 h 1 2 3 4 5"),
            ("b", "example.org", "SOA"): answer("NOERROR", "example.org. 300 IN SOA ns9 h 7 2 3 4 5"),
            ("a", "example.org", "NS"): answer("NOERROR", "example.org. 300 IN NS ns1.old.net."),
            ("b", "example.org", "NS"): answer("NOERROR", "example.org. 300 IN NS ns1.keel.net."),
        }
        both.update(extra or {})
        return {(old if k[0] == "a" else new, k[1], k[2]): v for k, v in both.items()}

    records = {"ok": True, "data": {"data": [
        {"name": "@", "type": "A"}, {"name": "WWW", "type": "CNAME"}], "total": 2}}
    with tempfile.TemporaryDirectory() as directory:
        def write(name, value):
            path = os.path.join(directory, name)
            with open(path, "w", encoding="utf-8") as handle:
                json.dump(value, handle)
            return path

        path = write("records.json", records)
        partial = write("partial.json", {"data": {"data": records["data"]["data"], "total": 9}})
        base = ["--records", path, old, new, "example.org"]

        def result(argv, table_, expected, needle=None):
            lines = []
            code = main(argv, canned(table_), lines.append, lines.append)
            text = "\n".join(lines)
            assert code == expected, f"{argv}: exit {code} instead of {expected}\n{text}"
            assert needle is None or needle in text, f"{argv}: {needle!r} is not in\n{text}"
            return text

        text = result(base, table(), SAME, "by design  example.org SOA")
        assert "by design  example.org NS" in text, text
        text = result(base, table(ttl=60), SAME, "ttl 60 against 300: example.org A")
        assert "(not counted)" in text, text
        result(["--ttl"] + base, table(ttl=60), DIFFERENT, "ttl 60 against 300")
        extra = {("b", "example.org", "A"): answer("NOERROR", "example.org. 300 IN A 192.0.2.1")}
        result(base, table(extra), DIFFERENT, f"only on {old}: example.org A 192.0.2.2")
        result(base, table(case="other.example.org."), DIFFERENT, "www.example.org CNAME")
        refused = {("b", "example.org", "A"): answer("REFUSED")}
        result(base, table(refused), UNASKED)
        result(["--records", partial, old, new, "example.org"], table(), UNASKED)
        result([old, new], table(), UNASKED)
        axfr = {("a", "example.org", "AXFR"): "example.org. 300 IN SOA ns1 h 1 2 3 4 5\n"
                "example.org. 300 IN A 192.0.2.1\nwww.example.org. 300 IN CNAME web.example.org.\n"
                "www.example.org. 300 IN RRSIG CNAME 8 3 300 1 1 1 x s\n"}
        result([old, new, "example.org"], table(axfr), SAME)
        denied = table({("a", "example.org", "AXFR"): "; Transfer failed.\n"})
        result([old, new, "example.org"], denied, UNASKED)

        def txt(first, second):
            return table({
                ("a", "example.org", "TXT"): answer("NOERROR", f"example.org. 300 IN TXT {first}"),
                ("b", "example.org", "TXT"): answer("NOERROR", f"example.org. 300 IN TXT {second}"),
            })

        with_txt = write("txt.json", {"data": [{"name": "@", "type": "TXT"}]})
        txt_args = ["--records", with_txt, old, new, "example.org"]
        text = result(txt_args, txt('"abc" "def"', '"abcdef"'), SAME, "split differently")
        assert "1 split differently" in text, text
        result(txt_args, txt('"a\\"b" "c\\\\d"', '"a\\034bc\\092d"'), SAME)
        text = result(txt_args, txt('"abc" "def"', '"abc" "dex"'), DIFFERENT, "only on")
        assert "0 split differently" in text, text
        result(txt_args, txt('"abc', '"abc"'), UNASKED)

        odd = write("odd.json", {"data": [{"name": "-odd", "type": "A"}]})
        both = table({
            ("a", "-odd.example.org", "A"): answer("NOERROR", "-odd.example.org. 300 IN A 192.0.2.7"),
            ("b", "-odd.example.org", "A"): answer("NOERROR", "-odd.example.org. 300 IN A 192.0.2.7"),
        })
        del seen[:]
        result(["--records", odd, old, new, "example.org"], both, SAME)
        asked = [command for command in seen if "-odd.example.org" in command]
        assert asked and all(
            command[-4:] == ["-q", "-odd.example.org", "-t", "A"] for command in asked
        ), asked

        domains = [[1, "example.org"], [2, "other.example"]]
        rows = [
            [1, "example.org", "A", "192.0.2.1", 0],
            [1, "www.example.org", "CNAME", "web.example.org", 0],
            [1, "lost.example.org", "SSHFP", "1 1 abc", 0],
            [1, "off.example.org", "A", "192.0.2.9", 1],
            [1, "bad\ufffd.example.org", "A", "192.0.2.9", 0],
            [2, "other.example", "A", "192.0.2.5", 0],
        ]
        skipped = [{"path": "dns/pdns/records.json domain_id 1 name x type A", "reason": "long"}]
        index = [{"zone": "filed.example", "file": "dns/bind/0.zone", "masters": [], "type": "master"}]
        tar = archive_of(directory, domains, rows, index, skipped)
        lost = table({
            ("a", "lost.example.org", "SSHFP"): answer("NOERROR", "lost.example.org. 300 IN SSHFP 1 1 abc"),
            ("b", "lost.example.org", "SSHFP"): answer("NOERROR"),
            ("a", "other.example", "A"): answer("NOERROR", "other.example. 300 IN A 192.0.2.5"),
            ("b", "other.example", "A"): answer("NOERROR", "other.example. 300 IN A 192.0.2.5"),
            ("a", "other.example", "SOA"): answer("NOERROR", "other.example. 300 IN SOA n h 1 2 3 4 5"),
            ("b", "other.example", "SOA"): answer("NOERROR", "other.example. 300 IN SOA n h 1 2 3 4 5"),
            ("a", "other.example", "NS"): answer("NOERROR", "other.example. 300 IN NS n."),
            ("b", "other.example", "NS"): answer("NOERROR", "other.example. 300 IN NS n."),
        })
        text = result(["--archive", tar, old, new, "example.org"], lost, DIFFERENT,
                      f"only on {old}: lost.example.org SSHFP 1 1 abc")
        assert "1 rows with a damaged or an oversized cell" in text, text
        assert "1 rows left out by the reader" in text, text
        assert "off.example.org" not in text, text
        text = result(["--archive", tar, old, new, "example.org", "filed.example"], lost,
                      UNASKED, "only on")
        lines = []
        main(["--archive", tar, old, new, "filed.example"], canned(lost), lines.append, lines.append)
        for needle in ("filed.example", "zone file"):
            assert needle in "\n".join(lines), lines
        text = result(["--archive", tar, old, new], lost, UNASKED, "zone other.example:")
        assert "zone example.org:" in text, text
        united = write("united.json", {"data": [{"name": "extra", "type": "A"}]})
        extra_rows = table({
            ("a", "lost.example.org", "SSHFP"): answer("NOERROR"),
            ("b", "lost.example.org", "SSHFP"): answer("NOERROR"),
            ("a", "extra.example.org", "A"): answer("NOERROR", "extra.example.org. 300 IN A 192.0.2.8"),
            ("b", "extra.example.org", "A"): answer("NOERROR"),
        })
        result(["--archive", tar, "--records", united, old, new, "example.org"], extra_rows,
               DIFFERENT, f"only on {old}: extra.example.org A")
        wrong = os.path.join(directory, "wrong.tar")
        with tarfile.open(wrong, "w") as handle:
            handle.addfile(tarfile.TarInfo("x"))
        result(["--archive", wrong, old, new], table(), UNASKED)
    print("self-test passed")
    return SAME


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        sys.exit(self_test())
    sys.exit(main(sys.argv[1:]))
EOF
