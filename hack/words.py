#!/usr/bin/env python3
import argparse
import http.client
import json
import os
import sys
import tempfile
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROJECTS_FILE = "contracts/i18n.json"
VERSIONS_FILE = "target/words.json"
URL_ENV = "KEEL_OWNLATE_URL"
BUNDLES_PATH = "/public/v1/ota"
LANGUAGES = ("en", "ru")
TIMEOUT = 20
PAUSES = (2, 5)
BODY_EXCERPT = 300
UNAVAILABLE = 3


class Refused(Exception):
    pass


class Unavailable(Refused):
    pass


def read_json(path):
    try:
        return json.loads(path.read_bytes())
    except (OSError, ValueError, RecursionError) as error:
        raise Refused(f"{path}: {error}") from None


def covers(prefix, key):
    return key == prefix or key.startswith(prefix + ".")


def load_projects(root):
    config = read_json(root / PROJECTS_FILE)
    owners = {}
    for project in config["projects"]:
        for prefixes in project["directories"].values():
            for prefix in prefixes:
                first = owners.setdefault(prefix, project["name"])
                if first != project["name"]:
                    raise Refused(f"the prefix {prefix} is claimed by both {first} and {project['name']}")
    for project in config["projects"]:
        for prefix in project.get("retired", []):
            if prefix in owners:
                raise Refused(f"the prefix {prefix} of {project['name']} is retired and also claimed by a directory")
    return config


def ask(url):
    request = urllib.request.Request(url, headers={"Accept": "application/json", "User-Agent": "keel-words"})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    deadline = time.monotonic() + TIMEOUT
    try:
        with opener.open(request, timeout=TIMEOUT) as response:
            body = bytearray()
            while chunk := response.read1(65536):
                body += chunk
                if time.monotonic() > deadline:
                    raise TimeoutError(f"no whole answer within {TIMEOUT} s")
            if response.length:
                raise http.client.IncompleteRead(bytes(body), response.length)
            return response.status, bytes(body)
    except urllib.error.HTTPError as error:
        with error:
            return error.code, error.read(BODY_EXCERPT * 4)


def fetch(url, ask=ask, pauses=PAUSES):
    for pause in (*pauses, None):
        try:
            status, body = ask(url)
        except (OSError, http.client.HTTPException) as error:
            reason, kind = str(error) or type(error).__name__, Unavailable
        except ValueError as error:
            raise Refused(f"GET {url} failed: {error}") from None
        else:
            if status == 200:
                return body
            reason = f"the answer was {status}: {body.decode('utf-8', 'replace')[:BODY_EXCERPT]!r}"
            if status != 429 and not 500 <= status <= 599:
                raise Refused(f"GET {url} failed: {reason}")
            kind = Refused if status == 429 else Unavailable
        if pause is None:
            raise kind(f"GET {url} failed: {reason}")
        print(f"words: GET {url} failed: {reason}; trying again in {pause} s", file=sys.stderr)
        time.sleep(pause)


def flatten(messages, path, into):
    for key, value in sorted(messages.items()):
        if isinstance(value, dict):
            flatten(value, (*path, key), into)
        elif isinstance(value, str) and value:
            into[".".join((*path, key))] = value
    return into


def release_of(url, body):
    try:
        value = json.loads(body)
    except (ValueError, RecursionError):
        raise Refused(f"GET {url} answered a body that is not JSON") from None
    if not isinstance(value, dict):
        raise Refused(f"GET {url} answered no release object")
    version = value.get("version")
    if not isinstance(version, int) or isinstance(version, bool):
        raise Refused(f"GET {url} answered a release without a version number")
    published = value.get("publishedAt")
    if published is not None and not (isinstance(published, str) and published.isprintable()):
        raise Refused(f"GET {url} answered a release with a malformed publishedAt")
    translations = value.get("translations")
    if not isinstance(translations, dict):
        raise Refused(f"GET {url} answered a release without translations")
    texts = {}
    for lang in LANGUAGES:
        if not isinstance(translations.get(lang), dict):
            raise Refused(f"GET {url} answered a release without the language {lang}")
        texts[lang] = flatten(translations[lang], (), {})
    return {"version": version, "publishedAt": published, "texts": texts}


def place(project, key):
    found = [
        (len(prefix), directory)
        for directory, prefixes in project["directories"].items()
        for prefix in prefixes
        if covers(prefix, key)
    ]
    return max(found)[1] if found else None


def split(project, texts):
    dictionaries = {(directory, lang): {} for directory in project["directories"] for lang in LANGUAGES}
    for lang in LANGUAGES:
        for key, text in texts[lang].items():
            if any(covers(prefix, key) for prefix in project.get("retired", [])):
                continue
            directory = place(project, key)
            if directory is None:
                raise Refused(f"the key {key!r} of {project['name']} lands in no directory of {PROJECTS_FILE}")
            dictionaries[directory, lang][key] = text
    return dictionaries


def insert(node, key, text):
    head, dot, tail = key.partition(".")
    if dot:
        child = node.setdefault(head, {})
        if isinstance(child, dict):
            insert(child, tail, text)
            return
    node[key] = text


def pretty(value):
    return (json.dumps(value, indent=2, ensure_ascii=False) + "\n").encode("utf-8")


def dictionary(keys):
    root = {}
    for key in sorted(keys):
        insert(root, key, keys[key])
    try:
        return pretty(root)
    except (UnicodeEncodeError, RecursionError) as error:
        raise Refused(f"the texts of the keys from {min(keys)!r} on cannot be written: {error}") from None


def wanted_version(versions, name):
    try:
        version = versions[name]["version"]
    except (KeyError, TypeError):
        version = None
    if not isinstance(version, int) or isinstance(version, bool):
        raise Refused(f"the versions file names no version of {name}")
    return version


def download(projects, url, versions, get):
    def one(project):
        address = f"{url}{BUNDLES_PATH}/{project['distribution']}/bundles"
        wanted = None
        if versions is not None:
            wanted = wanted_version(versions, project["name"])
            address += f"?version={wanted}"
        release = release_of(address, get(address))
        if wanted is not None and release["version"] != wanted:
            raise Refused(f"GET {address} answered the version {release['version']}, not {wanted}")
        return release

    with ThreadPoolExecutor(max_workers=max(len(projects), 1)) as pool:
        futures = [(project, pool.submit(one, project)) for project in projects]
    releases = []
    failures = []
    for project, future in futures:
        error = future.exception()
        if error is None:
            releases.append((project, future.result()))
        elif isinstance(error, Refused):
            failures.append(error)
        else:
            raise error
    if failures:
        kind = Unavailable if all(isinstance(error, Unavailable) for error in failures) else Refused
        raise kind("\n".join(str(error) for error in failures))
    return releases


def store(root, files):
    staged = []
    try:
        for path, content in files.items():
            target = root / path
            if target.is_file() and target.read_bytes() == content:
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            handle, temporary = tempfile.mkstemp(dir=target.parent, prefix=".words-")
            staged.append((temporary, target))
            with os.fdopen(handle, "wb") as stream:
                stream.write(content)
            os.chmod(temporary, 0o644)
        for temporary, target in staged:
            os.replace(temporary, target)
    finally:
        for temporary, _ in staged:
            if os.path.exists(temporary):
                os.unlink(temporary)
    return [target for _, target in staged]


def pull(root, url, versions=None, get=fetch):
    releases = download(load_projects(root)["projects"], url, versions, get)
    files = {}
    for project, release in releases:
        for (directory, lang), keys in split(project, release["texts"]).items():
            files[f"{directory}/{lang}.json"] = dictionary(keys)
    files[VERSIONS_FILE] = pretty(
        {
            project["name"]: {"version": release["version"], "publishedAt": release["publishedAt"]}
            for project, release in releases
        }
    )
    store(root, files)
    return releases


def local_texts(root, project):
    texts = {lang: {} for lang in LANGUAGES}
    for directory in project["directories"]:
        for lang in LANGUAGES:
            path = root / directory / f"{lang}.json"
            if not path.is_file():
                raise Refused(f"{path} is not here yet: run python3 hack/words.py")
            content = read_json(path)
            if not isinstance(content, dict):
                raise Refused(f"{path}: expected a dictionary object")
            flatten(content, (), texts[lang])
    return texts


def merged(dictionaries, lang):
    return {key: text for (_, of), keys in dictionaries.items() if of == lang for key, text in keys.items()}


def changed(root, url, versions=None, get=fetch):
    differences = {}
    for project, release in download(load_projects(root)["projects"], url, versions, get):
        published = split(project, release["texts"])
        local = split(project, local_texts(root, project))
        held = {key for lang in LANGUAGES for key in merged(local, lang)}
        gone = set()
        report = {}
        for lang in LANGUAGES:
            before, after = merged(published, lang), merged(local, lang)
            gone.update(before.keys() - held)
            report[lang] = [
                {"key": key, "text": after.get(key, "")}
                for key in sorted((before.keys() | after.keys()) & held)
                if before.get(key) != after.get(key)
            ]
        report["gone"] = sorted(gone)
        if any(report.values()):
            differences[project["name"]] = report
    return differences


def self_test():
    projects = {
        "url": "https://words.test",
        "projects": [
            {
                "name": "keel-core",
                "distribution": "core",
                "directories": {"kernel/i18n": ["keel", "menu.system"], "auth/i18n": ["auth"]},
                "retired": ["license"],
            },
            {
                "name": "keel-demo",
                "distribution": "demo",
                "directories": {"demo/i18n": ["product.demo", "menu.demo"], "demo/i18n/note": ["note"]},
            },
        ],
    }
    core = {"keel.name": "Name", "menu.system": "System", "auth.login": "Login", "auth.login.title": "Sign in"}
    demo = {"menu.demo": "Demo", "note.title": "Notes"}

    def release(texts, version=7, languages=LANGUAGES):
        return json.dumps(
            {"version": version, "publishedAt": "2026-01-01", "translations": {lang: texts for lang in languages}}
        ).encode("utf-8")

    def serving(core_release, demo_release):
        answers = {"core": core_release, "demo": demo_release}
        return lambda url: answers[url.split("/")[-2]]

    failed = []

    def expect(rule, holds):
        if not holds:
            failed.append(rule)

    def refusal(action, *arguments):
        try:
            action(*arguments)
        except Refused as error:
            return error
        return None

    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        (root / "contracts").mkdir()
        (root / PROJECTS_FILE).write_text(json.dumps(projects), encoding="utf-8")

        def texts(path):
            return json.loads((root / path).read_text(encoding="utf-8"))

        def tree():
            return {path: path.read_bytes() for path in root.rglob("*") if path.is_file()}

        good = serving(release({**core, "license.name": "Old"}), release(demo))
        pull(root, "u", None, good)
        expect(
            "a key lands in the directory of its longest prefix",
            texts("demo/i18n/en.json") == {"menu": {"demo": "Demo"}}
            and texts("demo/i18n/note/ru.json") == {"note": {"title": "Notes"}},
        )
        expect("a retired key is skipped", "license" not in texts("kernel/i18n/en.json"))
        expect(
            "a leaf beside its children stays a dotted key",
            texts("auth/i18n/en.json") == {"auth": {"login": "Login", "login.title": "Sign in"}},
        )
        ordered = {"hosting.file.title": "Files", "hosting.file-manager.title": "Manager"}
        expect(
            "keys are written in the order of their flat spelling",
            list(json.loads(dictionary(ordered))["hosting"]) == ["file-manager", "file"],
        )
        expect("the versions are kept", texts(VERSIONS_FILE)["keel-demo"]["version"] == 7)

        before = tree()
        renamed = release({**core, "keel.name": "Other"})
        refusals = {
            "a key with no place is refused": serving(renamed, release({**demo, "dns.zone": "Zone"})),
            "a release without a language is refused": serving(renamed, release(demo, languages=("en",))),
        }
        for rule, get in refusals.items():
            expect(rule, refusal(pull, root, "u", None, get) is not None and tree() == before)

        versions = {"keel-core": {"version": 6}, "keel-demo": {"version": 6}}
        error = refusal(pull, root, "u", versions, lambda url: serving(renamed, release(demo))(url.split("?")[0]))
        expect("another version than the wanted one is refused", "not 6" in str(error) and tree() == before)

        (root / "demo/i18n/note/en.json").write_text('{"note": {"body": "Body"}}', encoding="utf-8")
        (root / "demo/i18n/note/ru.json").write_text("{}", encoding="utf-8")
        (root / "demo/i18n/en.json").write_text('{"menu": {"demo": "Demo!"}}', encoding="utf-8")
        expect(
            "the changed texts and the gone keys are named",
            changed(root, "u", None, good)
            == {
                "keel-demo": {
                    "en": [{"key": "menu.demo", "text": "Demo!"}, {"key": "note.body", "text": "Body"}],
                    "ru": [],
                    "gone": ["note.title"],
                }
            },
        )

    for status, attempts, kind in ((503, 3, Unavailable), (429, 3, Refused), (404, 1, Refused)):
        asked = []

        def answer(url):
            asked.append(url)
            return status, b""

        error = refusal(fetch, "u", answer, (0, 0))
        expect(f"the answer {status} is asked {attempts} times", len(asked) == attempts and type(error) is kind)

    if failed:
        print("\n".join(f"self-test failed: {rule}" for rule in failed), file=sys.stderr)
        return 1
    print("self-test passed")
    return 0


def main(arguments):
    parser = argparse.ArgumentParser(prog="hack/words.py")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--versions", type=Path, help="fetch exactly the releases this file names")
    mode.add_argument("--changed", action="store_true", help="print what differs from the latest releases")
    mode.add_argument("--self-test", action="store_true")
    options = parser.parse_args(arguments)
    if options.self_test:
        return self_test()
    try:
        url = (os.environ.get(URL_ENV) or load_projects(ROOT)["url"]).rstrip("/")
        if options.changed:
            print(json.dumps(changed(ROOT, url), indent=2, ensure_ascii=False))
            return 0
        versions = read_json(options.versions) if options.versions else None
        for project, release in pull(ROOT, url, versions):
            print(f"{project['name']}: release {release['version']} published {release['publishedAt']}")
    except Unavailable as error:
        print(f"words: {error}", file=sys.stderr)
        return UNAVAILABLE
    except (Refused, OSError) as error:
        print(f"words: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
