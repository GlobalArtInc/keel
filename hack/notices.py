#!/usr/bin/env python3
from __future__ import annotations

import argparse
import base64
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import zipfile
import zlib
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

sys.dont_write_bytecode = True

import release
from release import Failure

PROXY_URL = "https://proxy.golang.org/"
GO_URL = "https://go.dev/dl/"
GO_INDEX_URL = f"{GO_URL}?mode=json&include=all"
SOURCE_LIMIT = 500 * 1024 * 1024
CHUNK = 1024 * 1024
ZIP_METHODS = (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)
CONTROL = re.compile(r"[\x00-\x1f\x7f]")
WORKERS = 4
LICENSE_NAME = re.compile(r"(un)?licen[sc]e([._-].*)?|copying([._-].*)?", re.IGNORECASE)
NOTICE_NAME = re.compile(r"(notice|copyright)([._-].*)?", re.IGNORECASE)
GO_VERSION = re.compile(r"go\d+(\.\d+)+")
SOURCE_WANTED = "mozilla public license"
RULE = "=" * 80


@dataclass(frozen=True, order=True)
class Module:
    path: str
    version: str
    sum: str

    @property
    def name(self) -> str:
        return f"{self.path}@{self.version}"

    @property
    def url(self) -> str:
        path, version = (
            re.sub(r"[A-Z]", lambda upper: "!" + upper[0].lower(), part)
            for part in (self.path, self.version)
        )
        return f"{PROXY_URL}{path}/@v/{version}.zip"


@dataclass(frozen=True, order=True)
class Text:
    origin: str
    source: str
    content: str


def build_of(description: str) -> tuple[str, set[Module]]:
    first, *lines = description.splitlines() or [""]
    go = first.rsplit(": ", 1)[-1]
    if not GO_VERSION.fullmatch(go):
        raise Failure(f"go version -m names no released Go: {first!r}")
    modules = set()
    for line in lines:
        fields = line.strip().split("\t")
        if fields[0] != "dep":
            continue
        if len(fields) != 4 or not fields[3].startswith("h1:"):
            raise Failure(f"a module without a sum, such as a replaced one: {line.strip()!r}")
        modules.add(Module(*fields[1:]))
    if not modules:
        raise Failure("go version -m names no module")
    return go, modules


def described(binary: bytes, work: Path) -> str:
    path = work / "binary"
    path.write_bytes(binary)
    try:
        result = subprocess.run(
            ["go", "version", "-m", str(path)],
            cwd=work,
            env={**os.environ, "GOTOOLCHAIN": "local", "GOFLAGS": ""},
            capture_output=True,
            text=True,
            check=False,
        )
    except FileNotFoundError as error:
        raise Failure("go is not installed") from error
    if result.returncode != 0:
        raise Failure(f"go version -m failed: {result.stderr.strip()}")
    return result.stdout


def fetched(name: str, url: str) -> bytes:
    content = release.download(name, url, SOURCE_LIMIT)
    if len(content) > SOURCE_LIMIT:
        raise Failure(f"{name}: {url} is larger than {SOURCE_LIMIT} bytes")
    return content


def is_terms(path: str) -> bool:
    name = path.rsplit("/", 1)[-1]
    return not name.endswith(".go") and bool(
        LICENSE_NAME.fullmatch(name) or NOTICE_NAME.fullmatch(name)
    )


def text_of(root: str, path: str, content: bytes, url: str) -> Text:
    origin = f"{root}/{path}"
    try:
        text = content.decode("utf-8")
    except UnicodeDecodeError as error:
        raise Failure(f"{origin} is not UTF-8: {error}") from error
    text = text.replace("\r\n", "\n").strip("\n")
    if not text.strip():
        raise Failure(f"{origin} is empty")
    source = url if SOURCE_WANTED in " ".join(text.lower().split()) else ""
    return Text(origin, source, text)


def with_license(name: str, texts: list[Text]) -> list[Text]:
    if not any(LICENSE_NAME.fullmatch(text.origin[len(name) + 1 :]) for text in texts):
        raise Failure(f"{name} carries no text of a license at its root")
    return texts


def texts_of_module(module: Module) -> list[Text]:
    content = fetched(module.name, module.url)
    prefix = f"{module.name}/"
    lines, terms, total = [], {}, 0
    try:
        with zipfile.ZipFile(io.BytesIO(content)) as archive:
            for member in sorted(archive.infolist(), key=lambda member: member.filename):
                name = member.filename
                if CONTROL.search(name):
                    raise Failure(f"{module.url} holds a control character in the name {name!r}")
                if member.compress_type not in ZIP_METHODS:
                    raise Failure(f"{module.url} holds {name!r} in a compression Go does not read")
                wanted = name.startswith(prefix) and is_terms(name)
                digest, kept = hashlib.sha256(), []
                with archive.open(member) as file:
                    while chunk := file.read(CHUNK):
                        total += len(chunk)
                        if total > SOURCE_LIMIT:
                            raise Failure(f"{module.url} unpacks to more than {SOURCE_LIMIT} bytes")
                        digest.update(chunk)
                        if wanted:
                            kept.append(chunk)
                lines.append(f"{digest.hexdigest()}  {name}\n")
                if wanted:
                    terms[name[len(prefix) :]] = b"".join(kept)
    except (zipfile.BadZipFile, zlib.error, EOFError, RuntimeError) as error:
        raise Failure(f"{module.url} is not a zip file: {error}") from error
    listed = hashlib.sha256("".join(lines).encode()).digest()
    found = f"h1:{base64.b64encode(listed).decode()}"
    if found != module.sum:
        raise Failure(f"{module.url} has the sum {found}, the binary names {module.sum}")
    return with_license(
        module.name,
        [text_of(module.name, path, data, module.url) for path, data in terms.items()],
    )


def texts_of_go(version: str) -> list[Text]:
    try:
        sources = [
            (file["filename"], file["sha256"])
            for entry in json.loads(fetched(version, GO_INDEX_URL))
            if entry["version"] == version
            for file in entry["files"]
            if file["kind"] == "source"
        ]
    except (ValueError, KeyError, TypeError) as error:
        raise Failure(f"{GO_INDEX_URL} is not the list of Go releases: {error!r}") from error
    name = f"{version}.src.tar.gz"
    if len(sources) != 1 or sources[0][0] != name:
        raise Failure(f"{GO_INDEX_URL} does not name {name} once")
    url = GO_URL + name
    content = fetched(version, url)
    digest = hashlib.sha256(content).hexdigest()
    if digest != sources[0][1]:
        raise Failure(f"{url} has sha256 {digest}, not {sources[0][1]}")
    texts = []
    with tarfile.open(fileobj=io.BytesIO(content), mode="r:gz") as archive:
        for member in archive:
            path = member.name.split("/", 1)[-1]
            if member.isfile() and is_terms(path) and not path.startswith("src/cmd/"):
                texts.append(text_of(version, path, archive.extractfile(member).read(), url))
    return with_license(version, texts)


def composed(tool: release.Shipped, versions: list[str], count: int, texts: list[Text]) -> bytes:
    groups: dict[str, list[Text]] = {}
    for text in sorted(texts):
        groups.setdefault(text.content, []).append(text)
    parts = [
        f"{release.notices_title(tool)}\n\n"
        f"The file {tool.name} is built with {' and '.join(versions)}. It holds code of the\n"
        f"standard library of Go and of {count} modules. The terms of {tool.name} itself are in\n"
        f"{tool.name}.LICENSE. Below are the files with the terms and the notices that the\n"
        "sources of Go and of the modules carry. A text that several of them share stands\n"
        "once, under the names of all the files that hold it: <module>@<version>/<file>.\n"
        "Where the terms ask for the address of the source code, it follows the name.\n"
    ]
    for content, members in groups.items():
        parts.append(f"\n{RULE}\n")
        for member in members:
            parts.append(f"{member.origin}\n")
            if member.source:
                parts.append(f"  source code: {member.source}\n")
        parts.append(f"\n{content}\n")
    return "".join(parts).encode()


def notices_of(builds: list[tuple[release.Shipped, bytes]]) -> bytes:
    versions: set[str] = set()
    modules: set[Module] = set()
    with tempfile.TemporaryDirectory(prefix="keel-notices-") as work:
        for _, binary in builds:
            version, named = build_of(described(binary, Path(work)))
            versions.add(version)
            modules |= named
    with ThreadPoolExecutor(WORKERS) as pool:
        texts = [
            text
            for found in (
                *pool.map(texts_of_go, sorted(versions)),
                *pool.map(texts_of_module, sorted(modules)),
            )
            for text in found
        ]
    return composed(builds[0][0], sorted(versions), len(modules), texts)


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="hack/notices.py",
        description=(
            "Write hack/<tool>.NOTICES for every tool of hack/tools.json: the terms and the "
            "notices of the Go modules inside its published files and of Go itself. The modules "
            "and their sums are read with go version -m, the sources come from "
            f"{PROXY_URL} and {GO_URL} and are compared with the sums. The tool is never run. "
            "The same tools file gives the same bytes."
        ),
    )
    parser.add_argument(
        "--tools-dir",
        type=Path,
        default=os.environ.get(release.TOOLS_VARIABLE) or None,
        help=(
            "the directory with the published files for every platform; default: the one "
            f"{release.TOOLS_VARIABLE} names, else they are downloaded"
        ),
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        help="write <tool>.NOTICES into this directory instead of hack",
    )
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    builds: dict[str, list[tuple[release.Shipped, bytes]]] = {}
    for platform in release.TOOL_MACHINES:
        for tool in release.read_tools_file(release.TOOLS_FILE, platform):
            binary = release.tool_binary(tool, platform, args.tools_dir)
            builds.setdefault(tool.name, []).append((tool, binary))
    for name, files in builds.items():
        out = release.TOOL_NOTICES[name]
        if args.out_dir is not None:
            out = args.out_dir / out.name
        content = notices_of(files)
        out.write_bytes(content)
        print(f"notices: {out} ({len(content)} bytes)")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except Failure as failure:
        print(f"notices.py: {failure}", file=sys.stderr)
        sys.exit(1)
