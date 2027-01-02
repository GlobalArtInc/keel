#!/usr/bin/env python3
import json
import re
import subprocess
import sys
import tomllib
from fnmatch import fnmatchcase
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

OUTPUTS = (
    "rust",
    "lint",
    "panel",
    "system",
    "dns",
    "import",
    "products",
    "kernel",
    "rest",
    "build",
    "binary",
    "browser",
    "bundles",
    "import_reader",
    "age",
    "storage",
    "containers_engine",
    "containers_agent",
    "kube_client",
    "guard_rules",
    "schedule_stand",
    "access_stand",
    "frontend",
)

CRATE_JOBS = {
    "panel": ("keel-panel",),
    "system": ("keel-system",),
    "dns": ("keel-dns",),
    "import": ("keel-import",),
    "products": ("keel-kube*", "keel-containers*", "keel-vm*"),
    "kernel": ("keel-kernel", "keel-types", "keel-sdk", "keel-client", "keel-host", "keel-host-agent"),
    "bundles": ("keel-bin",),
    "age": ("keel-age",),
    "storage": ("keel-storage",),
    "containers_engine": ("keel-containers-engine",),
    "containers_agent": ("keel-containers-agent",),
    "kube_client": ("keel-kube-client", "keel-kube"),
    "guard_rules": ("keel-guard-agent",),
}

NOT_IN_REST = ("panel", "system", "dns", "import", "products", "kernel")

TEST_PARTS = {
    "panel": "panel",
    "system-auth": "system",
    "system-rest": "system",
    "dns": "dns",
    "import": "import",
    "products": "products",
    "kernel": "kernel",
    "rest": "rest",
}

DEPLOYED = ("keel-host-agent", "keel-containers", "keel-guard", "keel", "keel-release", "keel-kernel")

PATH_RULES = (
    (r"docs/.*|[^/]+\.md|LICENSE|integrations/.*", (), ()),
    (r"frontend/.*", (), ("frontend", "browser")),
    (r"contracts/(?:fixtures|schema)/.*", ("keel-types",), ("frontend", "lint", "binary", "browser")),
    (r"contracts/icons\.json", ("keel-kernel",), ("frontend", "binary", "browser")),
    (r"contracts/.*", ("keel-dev",), ("frontend", "lint", "binary", "browser")),
    (r"(?:deploy|hack)/iso/.*|hack/check-iso\.sh", (), ()),
    (r"deploy/(?:agent\.yaml|systemd/keel-privileged\.service)", DEPLOYED, ("binary", "schedule_stand")),
    (r"deploy/uninstall\.sh", DEPLOYED, ("binary", "access_stand")),
    (r"deploy/.*", DEPLOYED, ("binary",)),
    (r"deny\.toml", (), ("lint",)),
    (r"\.github/workflows/(?:release|refresh-channel)\.yml", (), ("rest", "binary")),
    (r"\.github/workflows/(?!ci\.yml$)[^/]+", (), ()),
    (r"hack/access-stand/run\.sh", (), ("schedule_stand", "access_stand")),
    (r"hack/access-stand/schedule\.sh", (), ("schedule_stand",)),
    (r"hack/access-stand/(?:ssh|keys)\.sh", (), ("access_stand",)),
    (r"hack/(?:[^/]+-stand/.*|size-cap|check-size\.sh|check-size-test\.sh)", (), ()),
)

WORDS_RULE = r"contracts/i18n\.json|hack/words\.py"

CRATE_FILE_RULES = (
    (
        r".*/tests/snapshots/.*|crates/kernel/src/export/message-cases\.json|products/demo/brand/.*",
        ("frontend",),
    ),
    (r"products/import/(?:reader|tests/fixtures)/.*", ("import_reader",)),
    (
        r"products/panel/crates/hosting-schedule/src/.*"
        r"|crates/host-agent/src/(?:duty\.rs|ops/(?:(?:extension|leaving|user)\.rs|jobs/.*))",
        ("schedule_stand",),
    ),
    (
        r"crates/keel/src/setup\.rs|products/panel/src/setup/(?:mod\.rs|ssh(?:\.rs|/.*))"
        r"|products/panel/crates/hosting-access/src/(?:agent/.*|rules\.rs|keel-panel-access\.conf)"
        r"|crates/host-agent/src/(?:duty\.rs|ops/(?:leaving|user)\.rs)",
        ("access_stand",),
    ),
)


def members(crates, patterns):
    return {name for name in crates if any(fnmatchcase(name, pattern) for pattern in patterns)}


def closure(crates, names):
    seen = set()
    todo = list(names)
    while todo:
        name = todo.pop()
        if name not in seen:
            seen.add(name)
            todo.extend(crates[name]["deps"])
    return seen


def changed_by_path(path, crates, flags):
    owners = [name for name in crates if path.startswith(crates[name]["dir"])]
    if owners:
        for pattern, extra in CRATE_FILE_RULES:
            if re.fullmatch(pattern, path):
                flags.update(extra)
        return {max(owners, key=lambda name: len(crates[name]["dir"]))}
    if re.fullmatch(WORDS_RULE, path):
        return None
    for pattern, names, extra in PATH_RULES:
        if re.fullmatch(pattern, path):
            flags.update(extra)
            return set(names)
    return None


def packages(lock):
    return {(entry["name"], entry["version"], entry.get("source")): entry for entry in lock.get("package", [])}


def resolve(reference, named):
    name, _, rest = reference.partition(" ")
    version, _, source = rest.partition(" ")
    source = source.strip("()").split("#")[0]
    candidates = named.get(name, [])
    exact = [
        key
        for key in candidates
        if version in ("", key[1]) and source in ("", (key[2] or "").split("#")[0])
    ]
    return exact or candidates


def changed_by_lock(base, head, crates):
    if base is None or head is None:
        return None
    if {**base, "package": None} != {**head, "package": None}:
        return None
    before, after = packages(base), packages(head)
    users = {}
    for graph in (before, after):
        named = {}
        for key in graph:
            named.setdefault(key[0], []).append(key)
        for key, entry in graph.items():
            for reference in entry.get("dependencies", []):
                for target in resolve(reference, named):
                    users.setdefault(target, set()).add(key)
    todo = [key for key in before.keys() | after.keys() if before.get(key) != after.get(key)]
    reached = set()
    while todo:
        key = todo.pop()
        if key not in reached:
            reached.add(key)
            todo.extend(users.get(key, ()))
    return {name for name, _, source in reached if source is None and name in crates}


def beside_members_and_dependencies(manifest):
    workspace = manifest.get("workspace", {})
    kept = {key: value for key, value in workspace.items() if key not in ("members", "dependencies")}
    return {**manifest, "workspace": kept}


def changed_by_manifest(base, head, crates):
    if base is None or head is None:
        return None
    if beside_members_and_dependencies(base) != beside_members_and_dependencies(head):
        return None
    before = base.get("workspace", {}).get("dependencies", {})
    after = head.get("workspace", {}).get("dependencies", {})
    touched = {name for name in before.keys() | after.keys() if before.get(name) != after.get(name)}
    return {name for name, crate in crates.items() if crate["inherits"] & touched}


def needed_by(changed, flags, crates):
    def hit(names):
        return bool(changed & closure(crates, names))

    needed = dict.fromkeys(OUTPUTS, False)
    needed.update({job: hit(members(crates, patterns)) for job, patterns in CRATE_JOBS.items()})
    apart = {name for job in NOT_IN_REST for name in members(crates, CRATE_JOBS[job])}
    needed["rest"] = hit(set(crates) - apart)
    needed["rust"] = needed["lint"] = bool(changed)
    needed["binary"] = needed["browser"] = needed["bundles"]
    needed.update(dict.fromkeys(flags, True))
    needed["build"] = needed["binary"] or needed["browser"]
    return needed


def decide(files, crates, locks, manifests):
    changed = set()
    flags = set()
    for path in files:
        if path == "Cargo.lock":
            found = changed_by_lock(*locks, crates)
        elif path == "Cargo.toml":
            found = changed_by_manifest(*manifests, crates)
        else:
            found = changed_by_path(path, crates, flags)
        if found is None:
            return dict.fromkeys(OUTPUTS, True), changed, path
        changed |= found
    return needed_by(changed, flags, crates), changed, None


def lines_of(needed):
    parts = [part for part, output in TEST_PARTS.items() if needed[output]]
    lines = [f"{name}={'true' if needed[name] else 'false'}" for name in OUTPUTS]
    return [*lines, "tests=" + json.dumps(parts, separators=(",", ":"))]


def run(*command):
    return subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout


def toml_at(revision, path):
    shown = subprocess.run(
        ["git", "show", f"{revision}:{path}"], cwd=ROOT, check=False, stdout=subprocess.PIPE, encoding="utf-8"
    )
    return tomllib.loads(shown.stdout) if shown.returncode == 0 else None


def inherited(manifest):
    holders = [manifest, *manifest.get("target", {}).values()]
    return {
        name
        for holder in holders
        for table in ("dependencies", "dev-dependencies", "build-dependencies")
        for name, spec in holder.get(table, {}).items()
        if isinstance(spec, dict) and spec.get("workspace") is True
    }


def load_crates():
    metadata = json.loads(run("cargo", "metadata", "--no-deps", "--format-version", "1"))
    root = Path(metadata["workspace_root"])
    names = {package["name"] for package in metadata["packages"]}
    crates = {}
    for package in metadata["packages"]:
        manifest = Path(package["manifest_path"])
        crates[package["name"]] = {
            "dir": manifest.parent.relative_to(root).as_posix() + "/",
            "deps": {dependency["name"] for dependency in package["dependencies"] if dependency["name"] in names},
            "inherits": inherited(tomllib.loads(manifest.read_text(encoding="utf-8"))),
        }
    return crates


def decide_since(base):
    fork = run("git", "merge-base", base, "HEAD").strip()
    files = run("git", "-c", "core.quotePath=false", "diff", "--name-only", "--no-renames", f"{base}...HEAD")
    needed, changed, unknown = decide(
        files.splitlines(),
        load_crates(),
        (toml_at(fork, "Cargo.lock"), toml_at("HEAD", "Cargo.lock")),
        (toml_at(fork, "Cargo.toml"), toml_at("HEAD", "Cargo.toml")),
    )
    if unknown is None:
        print("changed crates:", " ".join(sorted(changed)) or "none", file=sys.stderr)
    else:
        print(f"every job: the change of {unknown} cannot be narrowed", file=sys.stderr)
    return needed


def sample_crates():
    graph = {
        "keel-types": ("crates/types/", ()),
        "keel-dev": ("crates/dev/", ("keel-types",)),
        "keel-release": ("crates/release/", ()),
        "keel-sdk": ("crates/sdk/", ("keel-types",)),
        "keel-kernel": ("crates/kernel/", ("keel-sdk", "keel-release")),
        "keel-client": ("crates/client/", ("keel-kernel",)),
        "keel-host": ("crates/host/", ("keel-kernel",)),
        "keel-host-agent": ("crates/host-agent/", ("keel-kernel",)),
        "keel-system": ("crates/system/", ("keel-kernel",)),
        "keel-storage": ("crates/storage/", ("keel-types",)),
        "keel-age": ("crates/age/", ()),
        "keel": ("crates/keel/", ("keel-system", "keel-host-agent")),
        "keel-panel": ("products/panel/", ("keel",)),
        "keel-dns": ("products/dns/", ("keel",)),
        "keel-import": ("products/import/", ("keel",)),
        "keel-containers-engine": ("products/containers/crates/containers-engine/", ()),
        "keel-containers-agent": ("products/containers/crates/containers-agent/", ("keel-containers-engine",)),
        "keel-containers": ("products/containers/", ("keel", "keel-containers-agent")),
        "keel-kube-client": ("products/kube/crates/kube-client/", ("keel-sdk",)),
        "keel-kube": ("products/kube/", ("keel", "keel-kube-client")),
        "keel-guard-rules": ("products/guard/crates/guard-rules/", ()),
        "keel-guard-agent": ("products/guard/crates/guard-agent/", ("keel-guard-rules",)),
        "keel-guard-firewall": (
            "products/guard/crates/guard-firewall/",
            ("keel", "keel-guard-agent", "keel-guard-rules"),
        ),
        "keel-guard": ("products/guard/", ("keel", "keel-guard-agent", "keel-guard-firewall")),
        "keel-vm-libvirt": ("products/vm/crates/vm-libvirt/", ()),
        "keel-vm": ("products/vm/", ("keel", "keel-vm-libvirt")),
        "keel-bin": (
            "bin/keel/",
            (
                "keel-panel",
                "keel-dns",
                "keel-import",
                "keel-containers",
                "keel-guard",
                "keel-kube",
                "keel-vm",
                "keel-storage",
                "keel-age",
            ),
        ),
    }
    return {
        name: {"dir": folder, "deps": set(deps), "inherits": {"serde"} if name == "keel-age" else set()}
        for name, (folder, deps) in graph.items()
    }


def sample_lock(version):
    registry = "registry+https://example.test/index"
    return {
        "version": 4,
        "package": [
            {"name": "keel-storage", "version": "1.0.0", "dependencies": ["client"]},
            {"name": "client", "version": "1.0.0", "source": registry, "dependencies": [f"leaf {version}"]},
            {"name": "leaf", "version": version, "source": registry},
            {"name": "leaf", "version": "9.0.0", "source": registry},
            {"name": "keel-system", "version": "1.0.0", "dependencies": ["leaf 9.0.0"]},
        ],
    }


def sample_manifest(serde="1", opt_level=0):
    return {
        "workspace": {"members": ["crates/*"], "dependencies": {"serde": serde}},
        "profile": {"dev": {"opt-level": opt_level}},
    }


def self_test():
    crates = sample_crates()
    same_locks = (sample_lock("1.0.0"), sample_lock("1.0.0"))
    same_manifests = (sample_manifest(), sample_manifest())

    def on(*files, locks=same_locks, manifests=same_manifests):
        needed = decide(list(files), crates, locks, manifests)[0]
        return {name for name in OUTPUTS if needed[name]}

    everything = set(OUTPUTS)
    binaries = {"build", "binary", "browser", "bundles"}
    every_crate = {"rust", "lint", "rest", *binaries}
    over_kernel = every_crate | {"panel", "system", "dns", "import", "products", "kernel", "kube_client"}
    over_the_agent = every_crate | {"panel", "dns", "import", "products", "kernel", "kube_client", "schedule_stand"}

    cases = {
        "documents": (on("docs/plan.md", "README.md", "LICENSE"), set()),
        "frontend": (on("frontend/libs/keel/x.ts"), {"frontend", "browser", "build"}),
        "a panel crate": (on("products/panel/src/lib.rs"), every_crate | {"panel"}),
        "a machines crate": (on("products/vm/crates/vm-libvirt/src/lib.rs"), every_crate | {"products"}),
        "the kernel": (on("crates/kernel/src/lib.rs"), over_kernel),
        "the firewall rules": (
            on("products/guard/crates/guard-rules/src/table.rs"),
            every_crate | {"guard_rules"},
        ),
        "the firewall agent": (
            on("products/guard/crates/guard-agent/src/guard.rs"),
            every_crate | {"guard_rules"},
        ),
        "the firewall bundle": (on("products/guard/src/setup.rs"), every_crate),
        "an unknown path": (on("something/new"), everything),
        "the CI workflow": (on(".github/workflows/ci.yml"), everything),
        "the CI actions": (on(".github/actions/rust-setup/action.yml"), everything),
        "a script of hack": (on("hack/e2e.sh"), everything),
        "a stand": (on("hack/containers-stand/checks/40-ports.sh"), set()),
        "the stand of the tasks": (on("hack/access-stand/schedule.sh"), {"schedule_stand"}),
        "the jobs of the agent": (on("crates/host-agent/src/ops/jobs/mod.rs"), over_the_agent),
        "the accounts of the agent": (on("crates/host-agent/src/ops/user.rs"), over_the_agent | {"access_stand"}),
        "another part of the agent": (on("crates/host-agent/src/ops/quota.rs"), over_the_agent - {"schedule_stand"}),
        "the stand of the access": (on("hack/access-stand/ssh.sh", "hack/access-stand/keys.sh"), {"access_stand"}),
        "the keys of the accounts": (
            on("products/panel/crates/hosting-access/src/agent/ops.rs"),
            every_crate | {"panel", "access_stand"},
        ),
        "the setup of the access": (
            on("products/panel/src/setup/ssh/config.rs"),
            every_crate | {"panel", "access_stand"},
        ),
        "the uninstaller": (on("deploy/uninstall.sh"), over_kernel | {"access_stand"}),
        "the installation ISO": (
            on("deploy/iso/target/usr/local/sbin/keel-setup", "hack/iso/vm.py", "hack/check-iso.sh"),
            set(),
        ),
        "the size cap": (on("hack/size-cap"), set()),
        "the size check": (on("hack/check-size.sh"), set()),
        "the test of the size check": (on("hack/check-size-test.sh"), set()),
        "the toolchain": (on("rust-toolchain.toml"), everything),
        "the cargo settings": (on(".cargo/config.toml"), everything),
        "another workflow": (on(".github/workflows/task.yml"), set()),
        "the release workflow": (on(".github/workflows/release.yml"), {"rest", "build", "binary"}),
        "the licence rules": (on("deny.toml"), {"lint"}),
        "a deployed file": (on("deploy/install.sh"), over_kernel),
        "the policy of the agent": (on("deploy/agent.yaml"), over_kernel | {"schedule_stand"}),
        "the unit of the agent": (on("deploy/systemd/keel-privileged.service"), over_kernel | {"schedule_stand"}),
        "a fixture": (on("contracts/fixtures/boot.json"), over_kernel | {"storage", "frontend"}),
        "the dump": (on("contracts/dump/a.json"), {"rust", "lint", "rest", "frontend", "build", "binary", "browser"}),
        "a removed dictionary": (on("crates/kernel/i18n/en.json"), over_kernel),
        "the translation projects": (on("contracts/i18n.json"), everything),
        "the download of the words": (on("hack/words.py"), everything),
        "the import reader": (
            on("products/import/reader/read-mgr5.py"),
            every_crate | {"import", "import_reader"},
        ),
        "a package of the lock": (
            on("Cargo.lock", locks=(sample_lock("1.0.0"), sample_lock("1.1.0"))),
            every_crate | {"storage"},
        ),
        "a workspace dependency": (
            on("Cargo.toml", manifests=(sample_manifest(), sample_manifest(serde="2"))),
            every_crate | {"age"},
        ),
        "a profile": (
            on("Cargo.toml", manifests=(sample_manifest(), sample_manifest(opt_level=1))),
            everything,
        ),
    }
    failed = [
        f"{rule}: expected {sorted(expected)}, got {sorted(got)}"
        for rule, (got, expected) in cases.items()
        if got != expected
    ]

    real = load_crates()
    patterns = {pattern for job in CRATE_JOBS.values() for pattern in job}
    patterns.update(name for _, names, _ in PATH_RULES for name in names)
    failed.extend(f"no crate is named {pattern}" for pattern in sorted(patterns) if not members(real, [pattern]))
    flags = {flag for _, _, extra in PATH_RULES for flag in extra}
    flags.update(flag for _, extra in CRATE_FILE_RULES for flag in extra)
    failed.extend(f"no output is named {flag}" for flag in sorted(flags - everything))
    failed.extend(f"no output is named {output}" for output in sorted(set(TEST_PARTS.values()) - everything))

    if failed:
        print("\n".join(failed), file=sys.stderr)
        return 1
    print(f"{len(cases)} cases decided as expected, {len(patterns)} crate names of the tables exist")
    return 0


def main(arguments):
    if arguments == ["--self-test"]:
        return self_test()
    if arguments == ["--all"]:
        needed = dict.fromkeys(OUTPUTS, True)
    elif len(arguments) == 1 and arguments[0] and not arguments[0].startswith("-"):
        needed = decide_since(arguments[0])
    else:
        print("usage: hack/ci-scope.py <base> | --all | --self-test", file=sys.stderr)
        return 2
    print("\n".join(lines_of(needed)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
