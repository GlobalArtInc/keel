#!/usr/bin/env python3
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.realpath(__file__))
IGNORED = re.compile(r"^(SET|START|BEGIN|COMMIT|ROLLBACK|USE)\b", re.I)
SELECT = re.compile(
    r"^SELECT\s+(?P<list>.+?)\s+FROM\s+(?:`?\w+`?\.)?`?(?P<table>\w+)`?(?:\s+(?:AS\s+)?(?!WHERE|GROUP|ORDER|LIMIT)\w+)?(?P<rest>.*)$",
    re.I | re.S,
)
ITEM = re.compile(r"^(?:\w+\.)?`?(?P<col>\w+)`?(?:\s+AS\s+`?(?P<alias>\w+)`?)?$", re.I)
COUNT = re.compile(r"^COUNT\(\s*\*\s*\)(?:\s+AS\s+`?(?P<alias>\w+)`?)?$", re.I)
COND = re.compile(r"`?(\w+)`?\s*(?:IN\s*\(([^)]*)\)|=\s*('[^']*'|\d+))", re.I)


def fail(message):
    sys.stderr.write("ERROR 1064 (42000): shim cannot answer: %s\n" % message)
    sys.exit(1)


def log(argv, query):
    with open(os.path.join(HERE, "calls.log"), "a") as handle:
        handle.write(json.dumps({"args": argv, "query": query}) + "\n")


def parse_args(argv):
    query, names = None, True
    index = 0
    while index < len(argv):
        arg = argv[index]
        if arg in ("-e", "--execute") and index + 1 < len(argv):
            query = argv[index + 1]
            index += 1
        elif arg.startswith("--execute="):
            query = arg[len("--execute="):]
        elif arg.startswith("-e") and len(arg) > 2 and not arg.startswith("--"):
            query = arg[2:]
        elif arg in ("-N", "--skip-column-names"):
            names = False
        index += 1
    if query is None:
        query = sys.stdin.read()
    return query, names


def split_list(text):
    items, depth, current = [], 0, ""
    for char in text:
        if char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
        if char == "," and depth == 0:
            items.append(current.strip())
            current = ""
        else:
            current += char
    items.append(current.strip())
    return items


def literal(text):
    text = text.strip()
    return text[1:-1] if text.startswith("'") else text


def filter_rows(table, rest):
    columns = table["columns"]
    rows = table["rows"]
    where = re.search(r"\bWHERE\b(.*?)(?:\bGROUP\b|\bORDER\b|\bLIMIT\b|$)", rest, re.I | re.S)
    for name, many, one in COND.findall(where.group(1) if where else ""):
        if name not in columns:
            fail("unknown column %s" % name)
        wanted = {literal(v) for v in (many.split(",") if many else [one])}
        position = columns.index(name)
        rows = [r for r in rows if str(r[position]) in wanted]
    return rows


def answer(statement, tables, names):
    match = SELECT.match(statement.strip())
    if not match or match.group("table") not in tables:
        fail(statement)
    table = tables[match.group("table")]
    columns = table["columns"]
    rows = filter_rows(table, match.group("rest"))
    group = re.search(r"\bGROUP\s+BY\s+`?(?:\w+\.)?(\w+)`?", match.group("rest"), re.I)
    header, picks = [], []
    for item in split_list(match.group("list")):
        if item == "*":
            header += columns
            picks += [("col", c) for c in columns]
        elif COUNT.match(item):
            header.append(COUNT.match(item).group("alias") or item)
            picks.append(("count", None))
        elif ITEM.match(item) and ITEM.match(item).group("col") in columns:
            found = ITEM.match(item)
            header.append(found.group("alias") or found.group("col"))
            picks.append(("col", found.group("col")))
        else:
            fail(item)
    if any(kind == "count" for kind, _ in picks):
        buckets = {}
        for row in rows:
            buckets.setdefault(row[columns.index(group.group(1))] if group else None, []).append(row)
        if not group:
            buckets.setdefault(None, [])
        body = [[len(buckets[k]) if kind == "count" else k for kind, _ in picks] for k in sorted(buckets, key=str)]
    else:
        body = [[row[columns.index(name)] for _, name in picks] for row in rows]
    return ([header] if names else []) + body


def cell(value):
    if value is None:
        return "NULL"
    return str(value).replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n")


def main():
    argv = sys.argv[1:]
    query, names = parse_args(argv)
    log(argv, query)
    with open(os.path.join(HERE, "answers.json")) as handle:
        tables = json.load(handle)["tables"]
    for statement in query.split(";"):
        if not statement.strip() or IGNORED.match(statement.strip()):
            continue
        for line in answer(statement, tables, names):
            sys.stdout.write("\t".join(cell(v) for v in line) + "\n")


main()
