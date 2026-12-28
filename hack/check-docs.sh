#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

if [ $# -gt 1 ] || { [ $# -eq 1 ] && { [ ! -f "$1" ] || [ ! -x "$1" ]; }; }; then
  echo "usage: hack/check-docs.sh [path/to/keel]" >&2
  exit 2
fi

python3 - "$@" <<'EOF'
import os
import re
import signal
import subprocess
import sys
import tempfile

sys.stdout.reconfigure(line_buffering=True)
problems = []

M1_NAMES = {
    "Authenticator": "Authenticator",
    "Client": "Client",
    "Authenticated": "Authenticated",
    "SessionChange": "SessionChange",
    "SecretCipher": "SecretCipher",
    "SecondFactorSource": "SecondFactorSource",
    "parent_id_hash": "parent_id_hash",
    "su_id_hash": "su_id_hash",
    "SettingDef": "SettingDef",
    "SettingsSource": "SettingsSource",
    "PreferenceSource": "PreferenceSource",
    "Call::tz": "fn tz(",
    "ConfigSection": "ConfigSection",
    "Flush": "Flush",
}

M2_NAMES = {
    "embed_frontend!": "macro_rules! embed_frontend",
    "Frontend": "pub struct Frontend",
    "ViewSpec": "pub struct ViewSpec",
    "PermissionSource": "pub trait PermissionSource",
    "ManifestSource": "pub trait ManifestSource",
    "ManifestPatch": "pub struct ManifestPatch",
    "Asset": "pub struct Asset",
    "grants": "pub grants:",
    "keel-dev": 'name = "keel-dev"',
    "provideKeelViews": "export function provideKeelViews",
    "KeelViewContext": "export interface KeelViewContext",
    "bootstrapKeel": "export function bootstrapKeel",
    "PHX_LABELS": "PHX_LABELS",
    "PhxDataTableFetch": "PhxDataTableFetch",
    "KeelMockClient": "export class KeelMockClient",
}

M3_NAMES = {
    "TaskRunner": "pub trait TaskRunner",
    "TaskHandle": "pub struct TaskHandle",
    "Caller": "pub trait Caller",
    "LiveEvents": "pub trait LiveEvents",
    "AdvisoryLock": "pub trait AdvisoryLock",
    "OutboxSubscriber": "pub trait OutboxSubscriber",
    "ProblemCounter": "pub trait ProblemCounter",
    "CronJob": "pub struct CronJob",
    "ProblemSource": "pub struct ProblemSource",
    "MailTemplate": "pub struct MailTemplate",
    "DashboardWidget": "pub struct DashboardWidget",
    "Download": "pub struct Download {",
    "DownloadOutcome": "pub enum DownloadOutcome",
    "FileAttrs": "pub struct FileAttrs",
    "emit_about": "pub fn emit_about",
    "spawn_self_as_task": "pub async fn spawn_self_as_task",
    "trusted_proxies": "trusted_proxies",
    "KeelEvents": "export class KeelEvents",
    "KeelTasks": "export class KeelTasks",
    "KeelProblems": "export class KeelProblems",
    "KeelMultiFormComponent": "export class KeelMultiFormComponent",
}

M4_NAMES = {
    "HostExecutor": "pub trait HostExecutor",
    "Origin": "pub struct Origin",
    "AgentOp": "pub struct AgentOp",
    "ConfigTemplate": "pub struct ConfigTemplate",
    "BackupSource": "pub struct BackupSource",
    "Backups": "pub trait Backups",
    "AccountLifecycle": "pub struct AccountLifecycle",
    "LimitDef": "pub struct LimitDef",
    "check_limit": "fn check_limit",
    "SSE_MAX_CLIENTS": "SSE_MAX_CLIENTS",
    "checkBy": "checkBy",
    "keel.setup.admin": '"keel.setup.admin"',
    "keel.doctor.run": '"keel.doctor.run"',
    "keel.logs.tail": '"keel.logs.tail"',
    "min_upgrade_from": "min_upgrade_from",
    "uid_range": "uid_range",
    "exec_allow": "exec_allow",
    "drop_in_prefix": "drop_in_prefix",
    "keel-release": 'name = "keel-release"',
    "keel-host-agent": 'name = "keel-host-agent"',
}

M5_NAMES = {
    "StatCollector": "pub struct StatCollector",
    "per_subject": "pub fn per_subject",
    "StatValue": "pub struct StatValue",
    "LogLine": "pub struct LogLine",
    "keel.error.stream_route": '"keel.error.stream_route"',
    "Bridge": "pub struct Bridge",
    "DnsProvider": "pub trait DnsProvider",
    "SiteZone": "pub struct SiteZone",
    "dns_peer.error.unpaired": '"dns_peer.error.unpaired"',
    "keel.product.error.bridged": '"keel.product.error.bridged"',
    "switchRemote": "switchRemote",
    "dns.zone.claim": '"dns.zone.claim"',
    "mariadb.exec": '"mariadb.exec"',
    "account_roots": "account_roots",
    "caller_uid": "caller_uid",
    "hosting.file-manager": '"hosting.file-manager"',
    "hosting.site.config-editor": '"hosting.site.config-editor"',
    "auth.shell_url": '"auth.shell_url"',
    "notify.send_to": '"notify.send_to"',
    "notify_direct": "notify_direct",
    "dashboard.layout": '"dashboard.layout"',
    "stats.series": '"stats.series"',
    "instant-acme": "instant-acme = { workspace = true }",
}

M6_NAMES = {
    "InstanceInfoSource": "pub struct InstanceInfoSource",
    "ProvenInstance": "pub struct ProvenInstance",
    "keel-instance-proof": '"keel-instance-proof"',
    "keel.error.challenge": '"keel.error.challenge"',
    "OnBehalf": "pub trait OnBehalf",
    "X-Keel-On-Behalf-Of": "X-Keel-On-Behalf-Of",
    "PeerReach": "pub trait PeerReach",
    "PeerLinks": "pub trait PeerLinks",
    "EventRelay": "pub trait EventRelay",
    "peer_sees": "pub async fn peer_sees",
    "peer.pair": '"peer.pair"',
    "peer.renew": '"peer.renew"',
    "peer.error.proof": '"peer.error.proof"',
    "peer_identity": "peer_identity",
    "local_only": "local_only",
    "link_principal_id": "link_principal_id",
    "auth.key.handover": '"auth.key.handover"',
    "EXTERNAL_PATTERN": "pub const EXTERNAL_PATTERN",
    "Idempotency": "pub enum Idempotency",
    "keel.idempotency.hours": '"keel.idempotency.hours"',
    "keel.idempotency.prune": '"keel.idempotency.prune"',
    "cron.idempotency.prune": '"cron.idempotency.prune"',
    "keel.error.idempotency_required": '"keel.error.idempotency_required"',
    "ServiceKind": "pub trait ServiceKind",
    "ServiceKindDef": "pub struct ServiceKindDef",
    "ServiceAccount": "pub struct ServiceAccount",
    "svc.kinds": '"svc.kinds"',
    "svc.retention_days": '"svc.retention_days"',
    "derive": "pub fn derive",
    "dns.zone.check": '"dns.zone.check"',
    "hosting.site.open_zone": '"hosting.site.open_zone"',
    "dns_peer.zone.failed": '"dns_peer.zone.failed"',
    "dns_peer.error.unpaired_open": '"dns_peer.error.unpaired_open"',
    "KEEL_OPEN_EXTERNAL": "export const KEEL_OPEN_EXTERNAL",
    "keel-client": 'name = "keel-client"',
    "Trust::Pinned": "Pinned(",
    "ByteStream": "pub struct ByteStream",
    "PipeTicket": "pub struct PipeTicket",
    "AgentStream": "pub struct AgentStream",
    "KeelPipes": "export class KeelPipes",
    "keel.error.pipe_route": '"keel.error.pipe_route"',
}

CODE_ROOTS = {
    "crates": ["crates"],
    "crates/ or frontend/libs/keel": ["crates", "frontend/libs/keel"],
    "crates/ or products/": ["crates", "products"],
    "crates/, products/ or frontend/libs/keel": ["crates", "products", "frontend/libs/keel"],
}


def found(pattern, roots):
    for root in roots:
        result = subprocess.run(
            ["grep", "-rqF", "--exclude-dir=node_modules", "--", pattern, root],
            check=False,
        )
        if result.returncode == 0:
            return True
    return False


def check_names(milestone, names, roots_label):
    roots = CODE_ROOTS[roots_label]
    for name, code in names.items():
        if not found(name, ["docs/design"]):
            problems.append(f"the {milestone} name {name} is not found under docs/design/")
        if not found(code, roots):
            problems.append(f"the {milestone} name {name} is not found under {roots_label} as {code!r}")
    print(f"{len(names)} {milestone} names looked up under docs/design/ and {roots_label}")


check_names("M1", M1_NAMES, "crates")
check_names("M2", M2_NAMES, "crates/ or frontend/libs/keel")
check_names("M3", M3_NAMES, "crates/ or frontend/libs/keel")
check_names("M4", M4_NAMES, "crates")
check_names("M5", M5_NAMES, "crates/ or products/")
check_names("M6", M6_NAMES, "crates/, products/ or frontend/libs/keel")


def section(text, heading):
    start = text.find(f"\n{heading}\n")
    if start < 0:
        problems.append(f"docs/plan.md has no section {heading!r}")
        return ""
    body = text[start + 1 + len(heading) + 1 :]
    following = re.search(r"^## ", body, re.MULTILINE)
    return body[: following.start()] if following else body


def spans(text):
    flat = re.sub(r"\s+", " ", text)
    return re.findall(r"`([^`]+)`", flat)


with open("docs/plan.md") as handle:
    plan = handle.read()


def run_commands(path):
    commands = []
    with open(path) as handle:
        lines = handle.read().splitlines()
    index = 0
    while index < len(lines):
        line = lines[index]
        match = re.match(r"^(\s*)run:\s*(.*)$", line)
        index += 1
        if not match:
            continue
        indent, value = match.groups()
        if value in ("|", ">", "|-", ">-"):
            while index < len(lines) and (not lines[index].strip() or len(lines[index]) - len(lines[index].lstrip()) > len(indent)):
                if lines[index].strip():
                    commands.append(lines[index].strip())
                index += 1
        else:
            commands.append(value.strip())
    return commands


ci = run_commands(".github/workflows/ci.yml")
ci_text = "\n".join(ci)

RETIRED_TESTS = {
    "a_changed_byte_of_a_signed_lease_never_opens_as_another_lease",
    "a_clock_moved_backwards_does_not_revive_an_expired_lease",
    "a_function_of_a_feature_not_in_the_set_answers_license_and_is_cut_from_the_projection_and_the_menu",
    "a_lease_for_another_instance_id_is_refused",
    "a_lease_issued_before_the_installed_one_is_refused",
    "a_lease_signed_with_the_license_key_installs_and_a_changed_byte_does_not",
    "a_lease_that_lists_dns_alone_refuses_keel_product_enable_panel",
    "pull_fetches_the_published_release_of_every_project_without_a_token_and_writes_the_dictionaries",
    "pull_splits_a_release_by_prefix_into_the_dictionaries_and_leaves_a_synced_tree_unchanged",
    "the_pull_takes_its_address_from_the_environment_or_the_projects_file",
    "a_lite_lease_hides_dns_zone_dnssec_get_from_the_menu_and_it_answers_license",
    "an_enabled_product_the_new_lease_drops_turns_read_only_with_a_problem",
    "an_issued_lease_verifies_with_the_matching_key_and_installs",
    "any_text_that_the_issuer_did_not_sign_is_refused_by_its_signature",
    "license_none_keeps_every_feature_of_every_enabled_product",
    "of_two_leases_only_the_older_is_ever_refused_as_a_replacement",
    "read_only_keeps_reads_login_and_license_install",
    "the_m4_feature_set_names_every_feature_of_every_enabled_product",
    "the_feature_set_is_the_union_of_the_listed_editions",
    "the_installation_works_until_expires_then_in_grace_then_read_only",
    "the_state_only_moves_forward_and_grace_never_ends_before_expiry",
}

TEST_NAME = re.compile(r"^[a-z][a-z0-9]*(_[a-z0-9]+){3,}$")
SPEC_NAME = re.compile(r"^frontend/.*\.spec\.ts$")
COMMAND_PREFIXES = ("hack/", "cargo ", "env ", "pnpm ", "node ", "git ")


def check_checklist(milestone, test_roots):
    heading = f"## {milestone} exit checklist"
    checklist = section(plan, heading)
    cited = spans(checklist)

    tests = sorted({span for span in cited if TEST_NAME.match(span)} - RETIRED_TESTS)
    if not tests:
        problems.append(f"the {milestone} exit checklist cites no test name")
    for test in tests:
        result = subprocess.run(
            ["grep", "-rlE", "--include=*.rs", f"fn {test}\\b", *test_roots],
            check=False,
            capture_output=True,
        )
        if result.returncode != 0:
            problems.append(f"the {milestone} exit checklist cites the test {test}, which is not defined under {', '.join(test_roots)}")
    print(f"{len(tests)} test names of the {milestone} exit checklist looked up")

    specs = sorted({span for span in cited if SPEC_NAME.match(span)})
    for spec in specs:
        if not os.path.isfile(spec):
            problems.append(f"the {milestone} exit checklist cites {spec}, which does not exist")
    if specs:
        print(f"{len(specs)} specs of the {milestone} exit checklist looked up")

    commands = [span for span in cited if span.startswith(COMMAND_PREFIXES)]
    for command in commands:
        if command.startswith("hack/"):
            script = command.split()[0]
            if not os.access(script, os.X_OK):
                problems.append(f"the {milestone} exit checklist cites {command}, but {script} is not an executable file under hack/")
        else:
            prefix = command.split("<", 1)[0].rstrip()
            if prefix not in ci_text:
                problems.append(f"the {milestone} exit checklist cites {command}, which is not a run command of .github/workflows/ci.yml")
    print(f"{len(commands)} commands of the {milestone} exit checklist looked up")


check_checklist("M1", ["crates", "products"])
check_checklist("M2", ["crates", "products", "bin"])
check_checklist("M3", ["crates", "products", "bin"])
check_checklist("M4", ["crates", "products", "bin"])
check_checklist("M5", ["crates", "products", "bin"])
check_checklist("M6", ["crates", "products", "bin"])

with open("docs/development/README.md") as handle:
    readme = handle.read()
marker = "The checks below are the ones CI runs"
start = readme.find(marker)
if start < 0:
    problems.append("docs/development/README.md has no check list introduced by 'The checks below are the ones CI runs'")
    listed = []
else:
    body = readme[start:]
    following = re.search(r"^##+ ", body, re.MULTILINE)
    if following:
        body = body[: following.start()]
    listed = []
    for block in re.findall(r"```\n(.*?)```", body, re.DOTALL):
        listed.extend(line.strip() for line in block.splitlines() if line.strip() and not line.startswith("export "))
    if not listed:
        problems.append("the README's check list is empty")

how = spans(section(plan, "## How we work"))
for command in listed:
    if command not in ci:
        problems.append(f"the README lists {command}, which is not a run command of .github/workflows/ci.yml")
    if command not in how:
        problems.append(f"the README lists {command}, which the section 'How we work' of docs/plan.md does not name")
print(f"{len(listed)} commands of the README's check lists compared with ci.yml and 'How we work'")

OPERATOR_FENCE = "```sh check"
FENCE = "```"
BLOCK_TIMEOUT = 60
TAIL_LINES = 10
TRAP = r'''trap 'printf "%s\n" "$BASH_COMMAND" > "$CHECK_DOCS_MARK"' ERR'''


def operator_blocks():
    blocks = []
    for root, dirs, files in os.walk("docs/operator"):
        dirs.sort()
        for name in sorted(files):
            if not name.endswith(".md"):
                continue
            path = os.path.join(root, name)
            with open(path) as handle:
                lines = handle.read().splitlines()
            number = 0
            index = 0
            while index < len(lines):
                if lines[index] != OPERATOR_FENCE:
                    index += 1
                    continue
                number += 1
                end = index + 1
                while end < len(lines) and lines[end] != FENCE:
                    end += 1
                if end == len(lines):
                    problems.append(f"{path}: block {number} is not closed")
                    break
                blocks.append((path, number, lines[index + 1 : end]))
                index = end + 1
    return blocks


def run_block(binary, lines):
    if not any(line.strip() for line in lines):
        return "empty block", ""
    with tempfile.TemporaryDirectory() as home:
        bin_dir = os.path.join(home, "bin")
        os.mkdir(bin_dir)
        os.symlink(os.path.abspath(binary), os.path.join(bin_dir, "keel"))
        script = os.path.join(home, "block.sh")
        mark = os.path.join(home, "failed")
        with open(script, "w") as handle:
            handle.write(TRAP + "\n" + "\n".join(lines) + "\n")
        env = {key: value for key, value in os.environ.items() if key != "KEEL_CONFIG"}
        env.update(PATH=bin_dir + os.pathsep + os.environ["PATH"], HOME=home, CHECK_DOCS_MARK=mark)
        process = subprocess.Popen(
            ["bash", "-e", script],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            start_new_session=True,
            text=True,
        )
        try:
            output, _ = process.communicate(timeout=BLOCK_TIMEOUT)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            output, _ = process.communicate()
            return f"timed out after {BLOCK_TIMEOUT} seconds", output
        if process.returncode == 0:
            return None
        reason = ""
        if os.path.exists(mark):
            with open(mark) as handle:
                reason = handle.read().strip()
        return reason or f"exit status {process.returncode}", output


binary = sys.argv[1] if len(sys.argv) > 1 else ""
blocks = operator_blocks()
if binary:
    before = len(problems)
    for path, number, lines in blocks:
        failure = run_block(binary, lines)
        if failure:
            reason, output = failure
            tail = "".join(f"\n    {line}" for line in output.splitlines()[-TAIL_LINES:])
            problems.append(f"{path}: block {number} failed: {reason}{tail}")
    if len(problems) == before:
        print(f"{len(blocks)} command blocks of docs/operator/ executed")
else:
    print(f"{len(blocks)} command blocks of docs/operator/ found, run only with a binary")

for problem in problems:
    print(problem, file=sys.stderr)
if problems:
    sys.exit(1)
print("docs checked")
EOF
