#!/usr/bin/env python3
import argparse
import contextlib
import http.client
import io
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
RELEASES_DIR = "target/words"
DUMP_DIR = "contracts/dump"
URL_ENV = "KEEL_OWNLATE_URL"
FROM_ENV = "KEEL_WORDS_FROM"
BUNDLES_PATH = "/public/v1/ota"
LANGUAGES = ("en", "ru")
TIMEOUT = 20
PAUSES = (2, 5)
BODY_EXCERPT = 300
UNAVAILABLE = 3
NAMED_SKIPS = 10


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
            reason = str(error) or type(error).__name__
        except ValueError as error:
            raise Refused(f"GET {url} failed: {error}") from None
        else:
            if status == 200:
                return body
            reason = f"the answer was {status}: {body.decode('utf-8', 'replace')[:BODY_EXCERPT]!r}"
            if status != 429 and not 500 <= status <= 599:
                raise Refused(f"GET {url} failed: {reason}")
        if pause is None:
            raise Unavailable(f"GET {url} failed: {reason}")
        print(f"words: GET {url} failed: {reason}; trying again in {pause} s", file=sys.stderr)
        time.sleep(pause)


def flatten(messages, path, into):
    for key, value in sorted(messages.items()):
        if isinstance(value, dict):
            flatten(value, (*path, key), into)
        elif isinstance(value, str) and value:
            into[".".join((*path, key))] = value
    return into


def release_of(origin, body):
    try:
        value = json.loads(body)
    except (ValueError, RecursionError):
        raise Refused(f"{origin}: the release is not JSON") from None
    if not isinstance(value, dict):
        raise Refused(f"{origin}: not a release object")
    version = value.get("version")
    if not isinstance(version, int) or isinstance(version, bool):
        raise Refused(f"{origin}: a release without a version number")
    published = value.get("publishedAt")
    if published is not None and not (isinstance(published, str) and published.isprintable()):
        raise Refused(f"{origin}: a release with a malformed publishedAt")
    translations = value.get("translations")
    if not isinstance(translations, dict):
        raise Refused(f"{origin}: a release without translations")
    texts = {}
    for lang in LANGUAGES:
        if not isinstance(translations.get(lang), dict):
            raise Refused(f"{origin}: a release without the language {lang}")
        texts[lang] = flatten(translations[lang], (), {})
    return {"version": version, "publishedAt": published, "texts": texts, "body": body}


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
    unclaimed = set()
    for lang in LANGUAGES:
        for key, text in texts[lang].items():
            if any(covers(prefix, key) for prefix in project.get("retired", [])):
                continue
            directory = place(project, key)
            if directory is None:
                unclaimed.add(key)
            else:
                dictionaries[directory, lang][key] = text
    return dictionaries, unclaimed


def warn_unclaimed(keys):
    if not keys:
        return
    named = ", ".join(repr(key) for key in sorted(keys)[:NAMED_SKIPS])
    if len(keys) > NAMED_SKIPS:
        named += ", and others"
    print(f"words: skipped {len(keys)} keys no directory claims: {named}", file=sys.stderr)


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


def release_file(directory, name):
    return directory / f"{name}.json"


def wanted_version(directory, name):
    path = release_file(directory, name)
    content = read_json(path)
    version = content.get("version") if isinstance(content, dict) else None
    if not isinstance(version, int) or isinstance(version, bool):
        raise Refused(f"{path} names no version of {name}")
    return version


def download(projects, url, versions, get):
    def one(project):
        address = f"{url}{BUNDLES_PATH}/{project['distribution']}/bundles"
        wanted = None
        if versions is not None:
            wanted = wanted_version(versions, project["name"])
            address += f"?version={wanted}"
        release = release_of(f"GET {address}", get(address))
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


def stored(projects, directory):
    releases = []
    for project in projects:
        path = release_file(directory, project["name"])
        try:
            body = path.read_bytes()
        except OSError as error:
            raise Refused(f"{path}: {error}") from None
        releases.append((project, release_of(str(path), body)))
    return releases


def dictionary_paths(projects):
    return [
        f"{directory}/{lang}.json"
        for project in projects
        for directory in project["directories"]
        for lang in LANGUAGES
    ]


def catalogue_paths(root):
    dump = root / DUMP_DIR
    levels = sorted(level.name for level in dump.iterdir() if level.is_dir()) if dump.is_dir() else []
    return {f"{DUMP_DIR}/{level}/i18n/{lang}.json": lang for level in levels for lang in LANGUAGES}


def catalogues(root, projects):
    keys = {lang: {} for lang in LANGUAGES}
    for project in projects:
        for lang, texts in local_texts(root, project).items():
            keys[lang].update(texts)
    built = {}
    for lang in LANGUAGES:
        messages = {}
        for key in sorted(keys[lang]):
            insert(messages, key, keys[lang][key])
        built[lang] = pretty({"lang": lang, "messages": messages})
    return {path: built[lang] for path, lang in catalogue_paths(root).items()}


def rendered(releases):
    files = {}
    unclaimed = set()
    extra = Path(__file__).with_name("check-words.json")
    for project, release in releases:
        if extra.is_file() and project["name"] == "keel-panel":
            for entry in json.loads(extra.read_text(encoding="utf-8"))["keys"]:
                for lang in LANGUAGES:
                    release["texts"][lang][entry["key"]] = entry[lang]
        dictionaries, skipped = split(project, release["texts"])
        unclaimed.update(skipped)
        for (directory, lang), keys in dictionaries.items():
            if not keys:
                raise Refused(
                    f"the release {release['version']} of {project['name']} has no {lang} text for {directory}"
                )
            files[f"{directory}/{lang}.json"] = dictionary(keys)
    return files, unclaimed


def answers(releases):
    return {f"{RELEASES_DIR}/{project['name']}.json": release["body"] for project, release in releases}


def placed_keys(releases):
    keys = {lang: set() for lang in LANGUAGES}
    for project, release in releases:
        dictionaries, _ = split(project, release["texts"])
        for (_, lang), texts in dictionaries.items():
            keys[lang].update(texts)
    return keys


def require_kept(projects, directory, releases):
    held = [project for project in projects if release_file(directory, project["name"]).is_file()]
    if not held:
        raise Refused(f"{directory} holds no release to compare with")
    before, after = placed_keys(stored(held, directory)), placed_keys(releases)
    lost = sorted({key for lang in LANGUAGES for key in before[lang] - after[lang]})
    if lost:
        named = ", ".join(repr(key) for key in lost[:NAMED_SKIPS])
        raise Refused(f"the releases lost {len(lost)} keys the releases of {directory} hold: {named}")


def pull(root, url, versions=None, get=fetch, source=None, keeps=None):
    projects = load_projects(root)["projects"]
    releases = download(projects, url, versions, get) if source is None else stored(projects, source)
    files, unclaimed = rendered(releases)
    if keeps is not None:
        require_kept(projects, keeps, releases)
    store(root, {**files, **answers(releases)})
    store(root, catalogues(root, projects))
    warn_unclaimed(unclaimed)
    return releases


def fill_missing(root, url, get=fetch, source=None):
    projects = load_projects(root)["projects"]
    wanted = dictionary_paths(projects)
    missing = {path for path in wanted if not (root / path).is_file()}
    if missing:
        needed = [project for project in projects if missing.intersection(dictionary_paths([project]))]
        fresh = [project for project in needed if missing.issuperset(dictionary_paths([project]))]
        if source is not None:
            releases = stored(needed, source)
            pinned = []
        else:
            base = root / RELEASES_DIR
            pinned = [
                project
                for project in needed
                if len(missing) < len(wanted) and release_file(base, project["name"]).is_file()
            ]
            latest = [project for project in needed if project not in pinned]
            releases = download(pinned, url, base, get) + download(latest, url, None, get)
        files, unclaimed = rendered(releases)
        started = [(project, release) for project, release in releases if project in fresh and project not in pinned]
        store(root, {**{path: files[path] for path in missing}, **answers(started)})
        warn_unclaimed(unclaimed)
    if missing or any(not (root / path).is_file() for path in catalogue_paths(root)):
        store(root, catalogues(root, projects))
    return wanted + sorted({os.path.dirname(path) for path in catalogue_paths(root)})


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


def base_releases(root, projects):
    directory = root / RELEASES_DIR
    for project in projects:
        path = release_file(directory, project["name"])
        if not path.is_file():
            raise Refused(
                f"{path} is not here, so nothing says what the local dictionaries started from: put your edits"
                " aside, run python3 hack/words.py, which overwrites them, and make them again"
            )
    return {project["name"]: release for project, release in stored(projects, directory)}


def changed(root, url, get=fetch):
    projects = load_projects(root)["projects"]
    base = base_releases(root, projects)
    differences = {}
    skipped = set()
    for project, release in download(projects, url, None, get):
        published, unclaimed = split(project, release["texts"])
        skipped.update(unclaimed)
        started, _ = split(project, base[project["name"]]["texts"])
        local, misplaced = split(project, local_texts(root, project))
        if misplaced:
            raise Refused(
                f"the local keys of {project['name']} land in no directory of {PROJECTS_FILE}: "
                + ", ".join(repr(key) for key in sorted(misplaced)[:NAMED_SKIPS])
            )
        held = {key for lang in LANGUAGES for key in merged(local, lang)}
        gone = set()
        conflicts = []
        report = {lang: [] for lang in LANGUAGES}
        for lang in LANGUAGES:
            before, mine, theirs = merged(started, lang), merged(local, lang), merged(published, lang)
            for key in sorted(before.keys() | mine.keys()):
                old, new, now = before.get(key), mine.get(key), theirs.get(key)
                if old == new or new == now:
                    continue
                if now != old:
                    conflicts.append(
                        {"lang": lang, "key": key, "base": old or "", "local": new or "", "published": now or ""}
                    )
                elif key in held:
                    report[lang].append({"key": key, "text": new or ""})
                else:
                    gone.add(key)
        report["gone"] = sorted(gone)
        report["conflicts"] = conflicts
        if any(report.values()):
            differences[project["name"]] = report
    warn_unclaimed(skipped)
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
    grown = {**demo, "menu.demo.more": "More"}

    def release(texts, version=7, languages=LANGUAGES):
        return json.dumps(
            {"version": version, "publishedAt": "2026-01-01", "translations": {lang: texts for lang in languages}}
        ).encode("utf-8")

    def serving(core_release, demo_release):
        answered = {"core": core_release, "demo": demo_release}
        return lambda url: answered[url.split("/")[-2]]

    def offline(url):
        raise AssertionError(f"the network was asked for {url}")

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

    def said(action, *arguments):
        with io.StringIO() as heard, contextlib.redirect_stderr(heard):
            action(*arguments)
            return heard.getvalue()

    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary) / "tree"
        (root / "contracts/dump/admin").mkdir(parents=True)
        (root / PROJECTS_FILE).write_text(json.dumps(projects), encoding="utf-8")

        def texts(path):
            return json.loads((root / path).read_text(encoding="utf-8"))

        def tree():
            return {path: path.read_bytes() for path in root.rglob("*") if path.is_file()}

        good = serving(release({**core, "license.name": "Old"}), release(demo))
        expect("nothing is said of placed and retired keys", said(pull, root, "u", None, good) == "")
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
        catalogue = texts("contracts/dump/admin/i18n/ru.json")
        expect(
            "the catalogue of the dump holds every dictionary",
            catalogue["lang"] == "ru"
            and catalogue["messages"]["note"] == {"title": "Notes"}
            and catalogue["messages"]["menu"] == {"demo": "Demo", "system": "System"},
        )
        expect("the answers are kept", (root / RELEASES_DIR / "keel-demo.json").read_bytes() == release(demo))

        warned = said(pull, root, "u", None, serving(release(core), release({**demo, "dns.zone": "Zone"})))
        expect(
            "a key with no place is skipped and named",
            warned == "words: skipped 1 keys no directory claims: 'dns.zone'\n"
            and "dns" not in texts("contracts/dump/admin/i18n/en.json")["messages"],
        )

        before = tree()
        renamed = release({**core, "keel.name": "Other"})
        broken = serving(renamed, release(demo, languages=("en",)))
        error = refusal(pull, root, "u", None, broken)
        expect("a release without a language is refused", error is not None and tree() == before)

        other = Path(temporary) / "other"
        other.mkdir()
        for name, body in (("keel-core", release(core, version=6)), ("keel-demo", release(demo, version=6))):
            release_file(other, name).write_bytes(body)
        error = refusal(pull, root, "u", other, lambda url: serving(renamed, release(demo))(url.split("?")[0]))
        expect("another version than the wanted one is refused", "not 6" in str(error) and tree() == before)

        def recording(core_release, demo_release, asked):
            answer = serving(core_release, demo_release)

            def get(url):
                asked.append(url)
                return answer(url.split("?")[0])

            return get

        before = tree()
        error = refusal(pull, root, "u", None, serving(release(core), release({"menu.demo": "Demo"})))
        expect("a directory without a text is refused", "note" in str(error) and tree() == before)

        def kept(core_texts, demo_texts, directory=other):
            get = serving(release(core_texts), release(demo_texts))
            return refusal(pull, root, "u", None, get, None, directory)

        before = tree()
        error = kept({**core, "keel.name": "Other"}, {**demo, "note.body": "Body", "menu.demo": "Demo"})
        expect("releases that keep every key pass", error is None)
        before = tree()
        error = kept({key: value for key, value in core.items() if key != "menu.system"}, demo)
        expect("a lost key is refused", "'menu.system'" in str(error) and tree() == before)
        release_file(other, "keel-core").write_bytes(release({**core, "license.name": "Old", "dns.zone": "Zone"}))
        expect("a retired or unclaimed key may go", kept(core, demo) is None)

        pull(root, "u", None, good)
        based = tree()[root / RELEASES_DIR / "keel-demo.json"]
        edited = '{"menu": {"demo": "Demo!"}}'
        (root / "demo/i18n/en.json").write_text(edited, encoding="utf-8")
        fill_missing(root, "u", offline)
        expect("nothing missing asks nobody", (root / "demo/i18n/en.json").read_text(encoding="utf-8") == edited)

        asked = []
        (root / "auth/i18n/en.json").unlink()
        fill_missing(root, "u", recording(release(core), release(grown), asked))
        expect(
            "only the missing dictionary is written, from the version of the base",
            asked == ["u/public/v1/ota/core/bundles?version=7"]
            and texts("auth/i18n/en.json")["auth"]["login"] == "Login"
            and (root / "demo/i18n/en.json").read_text(encoding="utf-8") == edited,
        )

        (root / "demo/i18n/note/en.json").write_text('{"note": {"body": "Body"}}', encoding="utf-8")
        (root / "demo/i18n/note/ru.json").write_text("{}", encoding="utf-8")
        mine = [{"key": "menu.demo", "text": "Demo!"}, {"key": "note.body", "text": "Body"}]
        expect(
            "the edits and the removed keys are named against the base",
            changed(root, "u", serving(release({**core, "keel.name": "Theirs"}), release(grown)))
            == {"keel-demo": {"en": mine, "ru": [], "gone": ["note.title"], "conflicts": []}},
        )
        report = changed(root, "u", serving(release(core), release({**demo, "menu.demo": "Theirs"})))["keel-demo"]
        expect(
            "a key published since the base is a conflict and nothing to import",
            report["en"] == mine[1:]
            and report["conflicts"]
            == [{"lang": "en", "key": "menu.demo", "base": "Demo", "local": "Demo!", "published": "Theirs"}],
        )
        expect("the base is left as it was", tree()[root / RELEASES_DIR / "keel-demo.json"] == based)

        (root / RELEASES_DIR / "keel-demo.json").unlink()
        error = refusal(changed, root, "u", good)
        expect("without a base nothing is compared", "keel-demo.json" in str(error))
        asked = []
        (root / "demo/i18n/en.json").unlink()
        fill_missing(root, "u", recording(release(core), release(demo), asked))
        expect(
            "a partial project without a base gets the latest and no base",
            asked == ["u/public/v1/ota/demo/bundles"] and not (root / RELEASES_DIR / "keel-demo.json").exists(),
        )
        for name in dictionary_paths(projects["projects"]):
            (root / name).unlink()
        asked = []
        fill_missing(root, "u", recording(release(core, version=9), release(demo, version=9), asked))
        expect(
            "with no dictionary at all the latest releases become the base",
            all("?" not in url for url in asked) and texts(f"{RELEASES_DIR}/keel-demo.json")["version"] == 9,
        )

        for name, body in (("keel-core", release(core, version=6)), ("keel-demo", release(demo, version=6))):
            release_file(other, name).write_bytes(body)
        pull(root, "u", None, offline, other)
        expect(
            "releases are taken from a directory",
            texts("demo/i18n/en.json") == {"menu": {"demo": "Demo"}}
            and texts(f"{RELEASES_DIR}/keel-core.json")["version"] == 6,
        )
        release_file(other, "keel-demo").unlink()
        before = tree()
        error = refusal(pull, root, "u", None, offline, other)
        expect("a directory without a release is refused", "keel-demo" in str(error) and tree() == before)

    for status, attempts, kind in ((503, 3, Unavailable), (429, 3, Unavailable), (404, 1, Refused)):
        asked = []

        def answer(url):
            asked.append(url)
            return status, b""

        with contextlib.redirect_stderr(io.StringIO()):
            error = refusal(fetch, "u", answer, (0, 0))
        expect(f"the answer {status} is asked {attempts} times", len(asked) == attempts and type(error) is kind)

    if failed:
        print("\n".join(f"self-test failed: {rule}" for rule in failed), file=sys.stderr)
        return 1
    print("self-test passed")
    return 0


def source_of(option):
    if option is not None:
        return option.resolve()
    named = os.environ.get(FROM_ENV)
    if not named:
        return None
    if not os.path.isabs(named):
        raise Refused(f"{FROM_ENV} has to be an absolute path, not {named!r}")
    return Path(named)


def main(arguments):
    parser = argparse.ArgumentParser(prog="hack/words.py")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--from", dest="source", type=Path, help=f"take the releases from this directory, as {FROM_ENV}")
    mode.add_argument("--versions", type=Path, help="fetch exactly the releases this directory names")
    mode.add_argument("--changed", action="store_true", help="print what differs from the latest releases")
    mode.add_argument("--self-test", action="store_true")
    parser.add_argument("--missing-only", action="store_true", help="write what is not here and name what was looked for")
    parser.add_argument("--keeps", type=Path, help="refuse releases that lost a key the releases in this directory hold")
    options = parser.parse_args(arguments)
    if options.missing_only and (options.versions or options.changed or options.self_test):
        parser.error("--missing-only goes only with --from")
    if options.keeps and (options.missing_only or options.changed or options.self_test):
        parser.error("--keeps goes only with a download")
    if options.self_test:
        return self_test()
    try:
        url = (os.environ.get(URL_ENV) or load_projects(ROOT)["url"]).rstrip("/")
        if options.changed:
            print(json.dumps(changed(ROOT, url), indent=2, ensure_ascii=False))
        elif options.missing_only:
            print("\n".join(fill_missing(ROOT, url, source=source_of(options.source))))
        else:
            source = None if options.versions else source_of(options.source)
            for project, release in pull(ROOT, url, options.versions, source=source, keeps=options.keeps):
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
