use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use keel_host_agent::{Agent, Policy};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tracing_subscriber::fmt::MakeWriter;

const ZONE_TEMPLATE: &str = "$ORIGIN {{ origin }}.\n$TTL 3600\n@ IN SOA ns1.{{ origin }}. hostmaster.{{ origin }}. ( {{ serial }} 3600 900 604800 300 )\n@ IN NS ns1.{{ origin }}.\n{% for record in records %}{{ record.name }} IN {{ record.type }} {{ record.value }}\n{% endfor %}";
const ZONE_FILE: &str = "keel-dns-a.org.zone";
const CHECK_MESSAGE: &str = "zone a.org/IN: NS ns1.a.org has no address records (A or AAAA)\nzone a.org/IN: not loaded due to errors.";
const ASKED: &str = "systemctl show --property=ActiveState,UnitFileState named";
const SYSTEMCTL_MESSAGE: &str =
    "Job for named.service failed because the control process exited with error code.";

static JOURNAL: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static INIT: Once = Once::new();

struct Capture;

struct CaptureWriter;

impl Write for CaptureWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        JOURNAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = CaptureWriter;

    fn make_writer(&'a self) -> Self::Writer {
        CaptureWriter
    }
}

fn capture_journal() {
    INIT.call_once(|| {
        tracing_subscriber::fmt()
            .with_writer(Capture)
            .with_ansi(false)
            .without_time()
            .with_max_level(tracing::Level::DEBUG)
            .init();
    });
}

fn journal() -> String {
    String::from_utf8_lossy(
        &JOURNAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    )
    .into_owned()
}

struct Site {
    dir: tempfile::TempDir,
    socket: PathBuf,
    _runtime: tokio::runtime::Runtime,
    stop: Option<oneshot::Sender<()>>,
    next_id: u64,
    prefix: String,
}

impl Site {
    fn start(prefix: &str) -> Self {
        Self::start_for(prefix, own_uid())
    }

    fn start_for(prefix: &str, admitted: u32) -> Self {
        let dir = Self::tree();
        let root = dir.path();
        let uid = own_uid();
        let gid = fs::metadata(root).expect("metadata").gid();
        fs::write(
            root.join("passwd"),
            format!(
                "root:x:0:0:root:/root:/bin/sh\nbind:x:104:110::/var/cache/bind:/usr/sbin/nologin\ntester:x:{uid}:{gid}::/home/tester:/bin/sh\n"
            ),
        )
        .expect("passwd");
        fs::write(
            root.join("group"),
            format!("root:x:0:\nbind:x:110:\ntester:x:{gid}:\n"),
        )
        .expect("group");
        let policy = format!(
            "policy:\n  uid_range: {{ from: 4000000000, to: 4000000003 }}\n  file_roots: {{ zones: {root}/zones, www: {root}/www, accounts: {root}/accounts, transfer: {root}/transfer }}\n  downloads: {{ file_mb: 1 }}\n  services: [named, php*-fpm]\n  checks: {{ named.check: [\"{root}/bin/named-checkconf\", \"-z\"] }}\n  exec_allow: [certbot]\n  products:\n    dns: {{ drop_in_prefix: keel-dns- }}\n    panel: {{ user_prefix: hp_, drop_in_prefix: keel-panel-, account_roots: [accounts] }}\n  tools:\n    systemctl: {root}/bin/systemctl\n    getent: {root}/bin/getent\n    useradd: {root}/bin/useradd\n    userdel: {root}/bin/userdel\n    usermod: {root}/bin/usermod\n    groupadd: {root}/bin/groupadd\n    groupdel: {root}/bin/groupdel\n    shells: {root}/shells\n    cron_spool: {root}/spool\n    keel: {root}/bin/keel\n",
            root = root.display()
        );
        Self::launch(dir, &policy, prefix, admitted)
    }

    fn start_bare(prefix: &str, ids: &Ids) -> Self {
        Self::start_bare_with(prefix, ids, "")
    }

    fn start_bare_with(prefix: &str, ids: &Ids, panel: &str) -> Self {
        let dir = Self::tree();
        let root = dir.path();
        fs::create_dir(root.join("cron")).expect("the cron directory");
        fs::write(
            root.join("passwd"),
            "root:x:0:0:root:/root:/bin/sh\nwww-data:x:33:33:www-data:/var/www:/usr/sbin/nologin\nkeel:x:990:990::/var/lib/keel:/usr/sbin/nologin\n",
        )
        .expect("passwd");
        fs::write(root.join("group"), "root:x:0:\nwww-data:x:33:\n").expect("group");
        let policy = format!(
            "policy:\n  uid_range: {{ from: {from}, to: {to} }}\n  reserved: [acme]\n  file_roots: {{ zones: {root}/zones, www: {root}/www, accounts: {root}/accounts, transfer: {root}/transfer }}\n  exec_allow: [certbot]\n  plugins: {{ root: {root}/plugins, user_prefix: kp_ }}\n  products:\n    dns: {{ drop_in_prefix: keel-dns- }}\n    mail: {{ user_prefix: mx_ }}\n    panel: {{ user_prefix: hp_, names: bare, home_roots: [www], drop_in_prefix: keel-panel-, account_roots: [accounts]{panel} }}\n  tools:\n    systemctl: {root}/bin/systemctl\n    getent: {root}/bin/getent\n    useradd: {root}/bin/useradd\n    userdel: {root}/bin/userdel\n    usermod: {root}/bin/usermod\n    groupadd: {root}/bin/groupadd\n    groupdel: {root}/bin/groupdel\n    shells: {root}/shells\n    cron_dir: {root}/cron\n    cron_spool: {root}/spool\n    keel: {root}/bin/keel\n",
            from = ids.from,
            to = ids.to,
            root = root.display()
        );
        Self::launch(dir, &policy, prefix, own_uid())
    }

    fn tree() -> tempfile::TempDir {
        capture_journal();
        let dir = tempfile::tempdir().expect("a temporary directory");
        let root = dir.path();
        for sub in [
            "zones",
            "www",
            "accounts",
            "transfer",
            "bin",
            "spool",
            "templates/bind",
        ] {
            fs::create_dir_all(root.join(sub)).expect("the tree");
        }
        fs::write(root.join("templates/bind/zone.j2"), ZONE_TEMPLATE).expect("the template");
        fs::write(root.join("shells"), "# login shells\n/bin/sh\n/bin/bash\n").expect("shells");
        write_stubs(root);
        dir
    }

    fn launch(dir: tempfile::TempDir, policy: &str, prefix: &str, admitted: u32) -> Self {
        let root = dir.path();
        fs::write(root.join("agent.yaml"), policy).expect("the policy");
        let policy = Policy::load(&root.join("agent.yaml")).expect("the policy parses");
        let socket = root.join("run/agent.sock");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let agent = Agent::new(policy, admitted, root.join("templates"));
        let bound = runtime
            .block_on(agent.bind(&socket))
            .expect("the agent binds");
        let (stop, stopped) = oneshot::channel();
        runtime.spawn(bound.serve(async {
            let _ = stopped.await;
        }));
        Self {
            dir,
            socket,
            _runtime: runtime,
            stop: Some(stop),
            next_id: 1,
            prefix: prefix.to_owned(),
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn zone(&self, name: &str) -> PathBuf {
        self.root().join("zones").join(name)
    }

    fn fail_next(&self, program: &str) {
        fs::write(self.root().join(format!("fail-{program}")), b"").expect("the failure marker");
    }

    fn stands(&self, state: &str, file: &str) {
        let shown = format!("ActiveState={state}\nUnitFileState={file}\n");
        fs::write(self.root().join("show"), shown).expect("the state of the unit");
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.root().join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn seen(&self) -> String {
        fs::read_to_string(self.root().join("seen.zone")).unwrap_or_default()
    }

    fn passwd(&self) -> String {
        fs::read_to_string(self.root().join("passwd")).unwrap_or_default()
    }

    fn group(&self) -> String {
        fs::read_to_string(self.root().join("group")).unwrap_or_default()
    }

    fn request_id(&self, id: u64) -> String {
        format!("{}-{id}", self.prefix)
    }

    fn call(&mut self, op: &str, product: &str, args: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({
            "id": id,
            "op": op,
            "actor": { "login": "alice", "level": "user" },
            "request_id": self.request_id(id),
            "product": product,
            "args": args,
        });
        let answer = self.exchange(&request.to_string()).expect("an answer");
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    fn exchange(&self, line: &str) -> Option<Value> {
        let mut stream = UnixStream::connect(&self.socket).expect("a connection");
        match stream.write_all(format!("{line}\n").as_bytes()) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
                ) =>
            {
                return None;
            }
            Err(error) => panic!("the request is sent: {error}"),
        }
        let mut reader = BufReader::new(stream);
        let mut answer = String::new();
        let read = match reader.read_line(&mut answer) {
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::ConnectionReset => 0,
            Err(error) => panic!("the answer is read: {error}"),
        };
        (read > 0).then(|| serde_json::from_str(answer.trim_end()).expect("the answer is JSON"))
    }

    fn apply(&mut self, serial: u64, records: Value, name: &str) -> Value {
        self.call(
            "host.template.apply",
            "dns",
            json!({
                "template": "bind/zone.j2",
                "vars": { "origin": "a.org", "serial": serial, "records": records },
                "dest": { "root": "zones", "name": name },
                "mode": "0640",
                "owner": "tester",
                "validate": "named.check",
                "reload": "named",
            }),
        )
    }

    fn write(&mut self, root: &str, name: &str) -> Value {
        self.call(
            "host.fs.write",
            "dns",
            json!({ "dest": { "root": root, "name": name }, "content": "x\n" }),
        )
    }

    fn audit_line(&self, id: u64) -> String {
        let request_id = format!("request_id={}", self.request_id(id));
        let text = journal();
        text.lines()
            .find(|line| line.contains(&request_id))
            .unwrap_or_else(|| panic!("no journal line with {request_id} in:\n{text}"))
            .to_owned()
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let started = Instant::now();
        while self.socket.exists() && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn own_uid() -> u32 {
    static UID: OnceLock<u32> = OnceLock::new();
    *UID.get_or_init(|| {
        let dir = tempfile::tempdir().expect("a temporary directory");
        fs::metadata(dir.path()).expect("metadata").uid()
    })
}

struct Ids {
    from: u32,
    to: u32,
    uid: u32,
    gid: u32,
    outside: u32,
}

fn ids() -> Ids {
    Ids {
        from: 4_000_000_000,
        to: 4_000_000_009,
        uid: 4_000_000_000,
        gid: 4_000_000_000,
        outside: 3_999_999_000,
    }
}

impl Site {
    fn set_group(&self, lines: &str) {
        fs::write(
            self.root().join("group"),
            format!("root:x:0:\nwww-data:x:33:\n{lines}"),
        )
        .expect("group");
    }

    fn add_accounts(&self, accounts: &[(&str, u32, u32, &str)]) {
        let mut passwd = self.passwd();
        let mut group = self.group();
        for (name, uid, gid, home) in accounts {
            passwd.push_str(&format!("{name}:x:{uid}:{gid}::{home}:/bin/sh\n"));
            group.push_str(&format!("{name}:x:{gid}:\n"));
        }
        fs::write(self.root().join("passwd"), passwd).expect("passwd");
        fs::write(self.root().join("group"), group).expect("group");
    }

    fn www(&self) -> PathBuf {
        self.root()
            .join("www")
            .canonicalize()
            .expect("the home root")
    }
}

fn stub(root: &Path, name: &str, body: &str) {
    let path = root.join("bin").join(name);
    let body = body
        .replace("LOG", "ROOT/calls.log")
        .replace("ROOT", &root.display().to_string());
    fs::write(&path, format!("#!/bin/sh\n{body}")).expect("the stub is written");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("the stub is executable");
}

fn write_stubs(root: &Path) {
    stub(
        root,
        "getent",
        "db=$1; shift\n[ \"${1:-}\" = -- ] && shift\ncase $db in passwd) file=ROOT/passwd;; group) file=ROOT/group;; *) exit 1;; esac\nif [ $# -eq 0 ]; then cat \"$file\"; exit 0; fi\nline=$(awk -F: -v k=\"$1\" '$1 == k || $3 == k' \"$file\")\n[ -n \"$line\" ] || exit 2\nprintf '%s\\n' \"$line\"\n",
    );
    stub(
        root,
        "useradd",
        "echo \"useradd $*\" >> LOG\nif [ -e ROOT/fail-useradd ]; then rm -f ROOT/fail-useradd; echo 'useradd: cannot lock /etc/passwd; try again later.' >&2; exit 1; fi\nuid=; gid=; shell=; home=\nwhile [ $# -gt 1 ]; do\n  case $1 in\n    --uid) uid=$2; shift 2;;\n    --gid) gid=$2; shift 2;;\n    --shell) shell=$2; shift 2;;\n    --home-dir) home=$2; shift 2;;\n    --create-home) mkdir -p \"$home\"; shift;;\n    --no-create-home) shift;;\n    *) echo \"useradd: unexpected $1\" >&2; exit 3;;\n  esac\ndone\nprintf '%s:x:%s:%s::%s:%s\\n' \"$1\" \"$uid\" \"$gid\" \"$home\" \"$shell\" >> ROOT/passwd\n",
    );
    stub(
        root,
        "userdel",
        "echo \"userdel $*\" >> LOG\nfor last; do :; done\nif [ -e ROOT/busy-userdel ]; then echo \"userdel: user $last is currently used by process 4242\" >&2; exit 8; fi\nif [ -e ROOT/fail-userdel ]; then rm -f ROOT/fail-userdel; echo \"userdel: user $last is currently used by process 4242\" >&2; exit 8; fi\nif [ -e ROOT/fail-userdel-lock ]; then rm -f ROOT/fail-userdel-lock; echo \"userdel: cannot lock /etc/passwd; try again later.\" >&2; exit 1; fi\nawk -F: -v k=\"$last\" '$1 != k' ROOT/passwd > ROOT/passwd.new && mv ROOT/passwd.new ROOT/passwd\n",
    );
    stub(
        root,
        "usermod",
        "echo \"usermod $*\" >> LOG\nif [ -e ROOT/fail-usermod ]; then rm -f ROOT/fail-usermod; echo 'usermod: cannot lock /etc/passwd; try again later.' >&2; exit 1; fi\nshell=\nwhile [ $# -gt 1 ]; do\n  case $1 in\n    --shell) shell=$2; shift 2;;\n    --expiredate) shift 2;;\n    --lock|--unlock) shift;;\n    *) echo \"usermod: unexpected $1\" >&2; exit 3;;\n  esac\ndone\nif [ -n \"$shell\" ]; then awk -F: -v OFS=: -v k=\"$1\" -v s=\"$shell\" '$1 == k { $7 = s } { print }' ROOT/passwd > ROOT/passwd.new && mv ROOT/passwd.new ROOT/passwd; fi\n",
    );
    stub(
        root,
        "groupadd",
        "echo \"groupadd $*\" >> LOG\nif [ -e ROOT/fail-groupadd ]; then rm -f ROOT/fail-groupadd; echo 'groupadd: cannot lock /etc/group; try again later.' >&2; exit 10; fi\nprintf '%s:x:%s:\\n' \"$3\" \"$2\" >> ROOT/group\n",
    );
    stub(
        root,
        "groupdel",
        "echo \"groupdel $*\" >> LOG\nawk -F: -v k=\"$1\" '$1 != k' ROOT/group > ROOT/group.new && mv ROOT/group.new ROOT/group\n",
    );
    stub(
        root,
        "systemctl",
        &format!(
            "echo \"systemctl $*\" >> LOG\nif [ \"$1\" = list-unit-files ]; then if [ -e ROOT/fail-listing ]; then echo '{SYSTEMCTL_MESSAGE}' >&2; exit 1; fi; [ -f ROOT/unit-files ] || exit 1; cat ROOT/unit-files; exit 0; fi\nif [ \"$1\" = is-active ]; then shift; for unit; do if [ -e ROOT/inactive-$unit ]; then echo inactive; else echo active; fi; done; exit 0; fi\nif [ \"$1\" = show ]; then if [ -f ROOT/show ]; then cat ROOT/show; fi; exit 0; fi\nif [ -e ROOT/fail-systemctl ]; then rm -f ROOT/fail-systemctl; echo '{SYSTEMCTL_MESSAGE}' >&2; exit 1; fi\n"
        ),
    );
    stub(
        root,
        "keel",
        "echo \"keel $*\" >> LOG\n[ \"$1\" = agent-exec ] && [ \"$2\" = --uid ] || exit 126\nshift 3\n[ \"$1\" = --policy ] && shift 2\nshift\n[ \"$1\" = agent-home ] && [ \"$2\" = --home ] || exit 2\nshift 3\nop=$1; shift\ncase $op in\n  list) printf '{\"entries\":[],\"truncated\":false}';;\n  write) cat > \"$1\";;\n  read) if ls -l /proc/$$/fd 2>/dev/null | grep -q /transfer/; then exit 9; fi; cat \"$1\"; if [ -f ROOT/then ]; then . ROOT/then; fi;;\n  way) echo '/root/secret' >&2; cat ROOT/told-way;;\n  rename) if [ -e \"$2\" ]; then echo \"$2 already exists\" >&2; exit 4; fi; mv \"$1\" \"$2\";;\n  *) exit 2;;\nesac\n",
    );
    stub(
        root,
        "named-checkconf",
        &format!(
            "echo \"named-checkconf $*\" >> LOG\ncat ROOT/zones/*.zone > ROOT/seen.zone 2>/dev/null || :\nif [ -e ROOT/fail-check ]; then rm -f ROOT/fail-check; echo '{CHECK_MESSAGE}' >&2; exit 1; fi\n"
        ),
    );
}

fn refused(answer: &Value, key: &str) -> String {
    assert_eq!(answer["ok"], false, "{answer}");
    assert_eq!(answer["error"]["key"], key, "{answer}");
    assert!(answer.get("data").is_none(), "{answer}");
    answer["error"]["detail"]
        .as_str()
        .unwrap_or_else(|| panic!("a detail in {answer}"))
        .to_owned()
}

fn records(address: &str) -> Value {
    json!([
        { "name": "ns1", "type": "A", "value": address },
        { "name": "www", "type": "A", "value": address },
    ])
}

fn rendered(serial: u64, address: &str) -> String {
    format!(
        "$ORIGIN a.org.\n$TTL 3600\n@ IN SOA ns1.a.org. hostmaster.a.org. ( {serial} 3600 900 604800 300 )\n@ IN NS ns1.a.org.\nns1 IN A {address}\nwww IN A {address}\n"
    )
}

#[test]
fn a_peer_that_is_not_the_configured_uid_is_refused() {
    if own_uid() == 0 {
        return;
    }
    let other = Site::start_for("peer-other", own_uid() + 1);
    let request = json!({
        "id": 1,
        "op": "host.service.list",
        "actor": { "login": "alice", "level": "user" },
        "request_id": "peer-other-1",
        "product": "dns",
        "args": {},
    })
    .to_string();
    assert_eq!(other.exchange(&request), None);
    let mode = fs::metadata(&other.socket).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o666);
    let text = journal();
    let refusal = text
        .lines()
        .find(|line| {
            line.contains(&format!("peer_uid={}", own_uid()))
                && line.contains(&format!("admitted_uid={}", own_uid() + 1))
        })
        .unwrap_or_else(|| panic!("no refusal in:\n{text}"));
    assert!(refusal.contains("outcome=refused"), "{refusal}");
    assert!(refusal.contains("keel_host_agent::audit"), "{refusal}");
    assert!(!text.contains("request_id=peer-other-1"), "{text}");
    drop(other);

    let mut own = Site::start("peer-own");
    let answer = own.call("host.service.list", "dns", json!({}));
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(
        answer["data"],
        json!({ "services": [{ "name": "named", "state": "active" }] })
    );
    assert_eq!(
        own.calls(),
        [
            "systemctl list-unit-files --no-legend --type=service php*-fpm.service",
            "systemctl is-active named"
        ]
    );
    let line = own.audit_line(1);
    assert!(line.contains("op=host.service.list"), "{line}");
    assert!(line.contains("actor=alice"), "{line}");
    assert!(line.contains("level=user"), "{line}");
    assert!(line.contains("product=dns"), "{line}");
    assert!(line.contains("outcome=ok"), "{line}");
    assert!(line.contains(&format!("peer_uid={}", own_uid())), "{line}");
}

#[test]
fn a_file_operation_outside_file_roots_is_refused_and_audited() {
    let mut site = Site::start("outside");
    let detail = refused(&site.write("etc", "keel-dns-a.conf"), "host.error.policy");
    assert!(detail.contains("etc is not a file root"), "{detail}");
    let detail = refused(
        &site.write("zones", "../keel-dns-a.conf"),
        "host.error.policy",
    );
    assert!(detail.contains("../keel-dns-a.conf"), "{detail}");
    refused(
        &site.write("zones", "keel-dns-../a.conf"),
        "host.error.policy",
    );
    refused(
        &site.write("zones", "keel-dns-a/b.conf"),
        "host.error.policy",
    );
    refused(&site.write("zones", "a.org.zone"), "host.error.policy");
    refused(&site.write("zones", ".keel-dns-a"), "host.error.policy");
    let detail = refused(&site.write("zones", "keel-dns-"), "host.error.policy");
    assert!(detail.contains("keel-dns-"), "{detail}");

    let link = site.zone("keel-dns-link.zone");
    std::os::unix::fs::symlink(site.root().join("passwd"), &link).unwrap();
    let detail = refused(
        &site.write("zones", "keel-dns-link.zone"),
        "host.error.policy",
    );
    assert!(detail.contains("symbolic link"), "{detail}");
    assert!(site.passwd().contains("root:x:0:0"));

    refused(
        &site.call(
            "host.fs.read",
            "dns",
            json!({ "dest": { "root": "www", "name": "keel-panel-x" } }),
        ),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.fs.remove",
            "dns",
            json!({ "dest": { "root": "zones", "name": "keel-dns-../x" } }),
        ),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.fs.mkdir",
            "dns",
            json!({ "dest": { "root": "home", "name": "keel-dns-x" } }),
        ),
        "host.error.policy",
    );
    refused(
        &site.call("host.fs.list", "dns", json!({ "root": "etc" })),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.template.apply",
            "dns",
            json!({ "template": "bind/zone.j2", "dest": { "root": "etc", "name": "keel-dns-a" } }),
        ),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.template.apply",
            "dns",
            json!({ "template": "../passwd", "dest": { "root": "zones", "name": "keel-dns-a" } }),
        ),
        "host.error.policy",
    );

    let names: Vec<String> = fs::read_dir(site.root().join("zones"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["keel-dns-link.zone"]);
    assert!(
        fs::read_dir(site.root().join("www"))
            .unwrap()
            .next()
            .is_none()
    );
    assert!(site.calls().is_empty());

    for id in 1..site.next_id {
        let line = site.audit_line(id);
        assert!(line.contains("outcome=host.error.policy"), "{line}");
        assert!(line.contains("actor=alice"), "{line}");
        assert!(line.contains("level=user"), "{line}");
        assert!(line.contains("product=dns"), "{line}");
        assert!(line.contains("WARN"), "{line}");
    }
    let first = site.audit_line(1);
    assert!(first.contains("op=host.fs.write"), "{first}");
    assert!(
        first.contains("detail=\"etc is not a file root of the policy\""),
        "{first}"
    );
}

#[test]
fn template_apply_renders_swaps_validates_reloads_and_reports_changed() {
    let mut site = Site::start("apply");
    let answer = site.apply(1, records("192.0.2.1"), ZONE_FILE);
    assert_eq!(
        answer,
        json!({ "id": 1, "ok": true, "data": { "changed": true } })
    );
    let target = site.zone(ZONE_FILE);
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        rendered(1, "192.0.2.1")
    );
    let meta = fs::metadata(&target).unwrap();
    assert_eq!(meta.mode() & 0o7777, 0o640);
    assert_eq!(meta.uid(), own_uid());
    assert_eq!(
        site.calls(),
        ["named-checkconf -z", "systemctl reload named"]
    );
    assert_eq!(site.seen(), rendered(1, "192.0.2.1"));
    let names: Vec<String> = fs::read_dir(site.root().join("zones"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [ZONE_FILE]);

    let answer = site.apply(2, records("192.0.2.2"), ZONE_FILE);
    assert_eq!(answer["data"], json!({ "changed": true }));
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        rendered(2, "192.0.2.2")
    );
    assert_eq!(
        site.calls(),
        [
            "named-checkconf -z",
            "systemctl reload named",
            "named-checkconf -z",
            "systemctl reload named"
        ]
    );
    let line = site.audit_line(1);
    assert!(line.contains("op=host.template.apply"), "{line}");
    assert!(line.contains("outcome=ok"), "{line}");
    assert!(line.contains("INFO"), "{line}");
    let line = site.audit_line(2);
    assert!(line.contains("outcome=ok"), "{line}");

    let plain = site.call(
        "host.template.apply",
        "dns",
        json!({
            "template": "bind/zone.j2",
            "vars": { "origin": "a.org", "serial": 3, "records": [] },
            "dest": { "root": "zones", "name": "keel-dns-b.org.zone" },
        }),
    );
    assert_eq!(plain["data"], json!({ "changed": true }));
    let plain_target = site.zone("keel-dns-b.org.zone");
    assert_eq!(fs::metadata(&plain_target).unwrap().mode() & 0o7777, 0o644);
    assert_eq!(site.calls().len(), 4);
}

#[test]
fn a_failing_check_rolls_the_file_back_and_a_failing_reload_reloads_again() {
    let mut site = Site::start("rollback");
    assert_eq!(
        site.apply(1, records("192.0.2.1"), ZONE_FILE)["data"]["changed"],
        true
    );
    let target = site.zone(ZONE_FILE);
    let before = fs::read(&target).unwrap();

    site.fail_next("check");
    let answer = site.apply(2, records("192.0.2.9"), ZONE_FILE);
    let detail = refused(&answer, "host.error.validate_failed");
    assert_eq!(detail, CHECK_MESSAGE);
    assert_eq!(fs::read(&target).unwrap(), before);
    assert_eq!(fs::metadata(&target).unwrap().mode() & 0o7777, 0o640);
    assert!(site.seen().contains("192.0.2.9"), "{}", site.seen());
    assert_eq!(
        site.calls(),
        [
            "named-checkconf -z",
            "systemctl reload named",
            "named-checkconf -z"
        ]
    );
    let line = site.audit_line(2);
    assert!(
        line.contains("outcome=host.error.validate_failed"),
        "{line}"
    );
    assert!(line.contains("detail=\"zone a.org/IN: NS"), "{line}");

    site.fail_next("check");
    let fresh = "keel-dns-fresh.zone";
    refused(
        &site.apply(3, records("192.0.2.9"), fresh),
        "host.error.validate_failed",
    );
    assert!(!site.zone(fresh).exists());
    assert!(!site.zone(".keel-dns-fresh.zone.tmp").exists());

    site.fail_next("systemctl");
    let answer = site.apply(4, records("192.0.2.4"), ZONE_FILE);
    let detail = refused(&answer, "host.error.reload_failed");
    assert_eq!(detail, SYSTEMCTL_MESSAGE);
    assert_eq!(fs::read(&target).unwrap(), before);
    assert_eq!(
        site.calls(),
        [
            "named-checkconf -z",
            "systemctl reload named",
            "named-checkconf -z",
            "named-checkconf -z",
            "named-checkconf -z",
            "systemctl reload named",
            ASKED,
            "systemctl reload named"
        ]
    );
    assert!(site.seen().contains("192.0.2.4"), "{}", site.seen());

    site.fail_next("systemctl");
    refused(
        &site.apply(5, records("192.0.2.4"), fresh),
        "host.error.reload_failed",
    );
    assert!(!site.zone(fresh).exists());
    let line = site.audit_line(4);
    assert!(line.contains("outcome=host.error.reload_failed"), "{line}");

    let names: Vec<String> = fs::read_dir(site.root().join("zones"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [ZONE_FILE]);
}

#[test]
fn an_unchanged_render_answers_changed_false_and_touches_nothing() {
    let mut site = Site::start("unchanged");
    assert_eq!(
        site.apply(1, records("192.0.2.1"), ZONE_FILE)["data"]["changed"],
        true
    );
    let target = site.zone(ZONE_FILE);
    let before = fs::metadata(&target).unwrap();
    std::thread::sleep(Duration::from_millis(20));

    let again = site.apply(1, records("192.0.2.1"), ZONE_FILE);
    assert_eq!(
        again,
        json!({ "id": 2, "ok": true, "data": { "changed": false } })
    );
    let after = fs::metadata(&target).unwrap();
    assert_eq!(after.ino(), before.ino());
    assert_eq!(after.modified().unwrap(), before.modified().unwrap());
    assert_eq!(after.mode(), before.mode());
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        rendered(1, "192.0.2.1")
    );
    assert_eq!(
        site.calls(),
        ["named-checkconf -z", "systemctl reload named"]
    );
    let names: Vec<String> = fs::read_dir(site.root().join("zones"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [ZONE_FILE]);
    let line = site.audit_line(2);
    assert!(line.contains("outcome=ok"), "{line}");

    let mode = site.call(
        "host.template.apply",
        "dns",
        json!({
            "template": "bind/zone.j2",
            "vars": { "origin": "a.org", "serial": 1, "records": records("192.0.2.1") },
            "dest": { "root": "zones", "name": ZONE_FILE },
            "mode": "0600",
            "owner": "tester",
        }),
    );
    assert_eq!(mode["data"], json!({ "changed": true }));
    assert_eq!(fs::metadata(&target).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        rendered(1, "192.0.2.1")
    );

    let written = site.call(
        "host.fs.write",
        "dns",
        json!({ "dest": { "root": "zones", "name": ZONE_FILE }, "content": rendered(1, "192.0.2.1"), "mode": "0600" }),
    );
    assert_eq!(written["data"], json!({ "changed": false }));
}

#[test]
fn a_request_whose_product_has_no_section_is_refused() {
    let mut site = Site::start("product");
    let answer = site.call("host.service.list", "bill", json!({}));
    let detail = refused(&answer, "host.error.policy");
    assert_eq!(detail, "the product bill has no section in the policy");
    let answer = site.call("host.user.create", "dns", json!({ "name": "hp_x" }));
    let detail = refused(&answer, "host.error.policy");
    assert!(detail.contains("user_prefix"), "{detail}");
    let answer = site.call("host.user.create", "other", json!({ "name": "hp_x" }));
    assert_eq!(
        refused(&answer, "host.error.policy"),
        "the product other has no section in the policy"
    );
    let answer = site.call("host.fs.list", "other", json!({ "root": "zones" }));
    refused(&answer, "host.error.policy");
    assert!(site.calls().is_empty());
    let line = site.audit_line(1);
    assert!(line.contains("op=host.service.list"), "{line}");
    assert!(line.contains("product=bill"), "{line}");
    assert!(line.contains("outcome=host.error.policy"), "{line}");
    let line = site.audit_line(3);
    assert!(line.contains("product=other"), "{line}");
    assert!(line.contains("outcome=host.error.policy"), "{line}");

    let answer = site.call("host.vm.create", "dns", json!({ "name": "vm1" }));
    refused(&answer, "host.error.unknown_op");
    let answer = site.call(
        "host.fs.write",
        "dns",
        json!({ "dest": { "root": "zones", "name": "keel-dns-x" } }),
    );
    let detail = refused(&answer, "host.error.args");
    assert!(detail.contains("content"), "{detail}");
    let answer = site.call(
        "host.fs.list",
        "dns",
        json!({ "root": "zones", "extra": 1 }),
    );
    refused(&answer, "host.error.args");

    let broken = site.exchange(r#"{"id":9,"op":"host.fs.list"}"#).unwrap();
    assert_eq!(broken["id"], 9);
    assert_eq!(broken["error"]["key"], "host.error.frame");
    let text = journal();
    assert!(
        text.lines()
            .any(|line| line.contains("id=9") && line.contains("outcome=host.error.frame")),
        "{text}"
    );
}

#[test]
fn users_and_groups_are_created_inside_the_uid_range_under_the_product_prefix() {
    let mut site = Site::start("users");
    let answer = site.call("host.user.create", "panel", json!({ "name": "hp_site" }));
    assert_eq!(
        answer["data"],
        json!({ "name": "hp_site", "uid": 4000000000u32, "gid": 4000000000u32, "home": "/nonexistent", "shell": "/usr/sbin/nologin", "created": true })
    );
    assert_eq!(
        site.calls(),
        [
            "groupadd --gid 4000000000 hp_site",
            "useradd --uid 4000000000 --gid 4000000000 --shell /usr/sbin/nologin --home-dir /nonexistent --no-create-home hp_site"
        ]
    );
    let again = site.call("host.user.create", "panel", json!({ "name": "hp_site" }));
    assert_eq!(again["data"]["created"], false);
    assert_eq!(again["data"]["uid"], 4000000000u32);
    assert_eq!(site.calls().len(), 2);

    let home = site.call(
        "host.user.create",
        "panel",
        json!({ "name": "hp_web", "shell": "/bin/sh", "home": { "root": "www", "name": "keel-panel-web" } }),
    );
    assert_eq!(home["data"]["uid"], 4000000001u32);
    assert_eq!(home["data"]["shell"], "/bin/sh");
    assert_eq!(
        home["data"]["home"],
        site.root()
            .join("www/keel-panel-web")
            .canonicalize()
            .unwrap()
            .display()
            .to_string()
    );
    assert!(site.root().join("www/keel-panel-web").is_dir());

    let group = site.call("host.group.create", "panel", json!({ "name": "hp_shared" }));
    assert_eq!(
        group["data"],
        json!({ "name": "hp_shared", "gid": 4000000002u32, "members": [], "created": true })
    );
    assert_eq!(
        site.calls().last().unwrap(),
        "groupadd --gid 4000000002 hp_shared"
    );
    let full = site.call("host.user.create", "panel", json!({ "name": "hp_last" }));
    assert_eq!(full["data"]["uid"], 4000000003u32);
    let none = site.call("host.user.create", "panel", json!({ "name": "hp_more" }));
    let detail = refused(&none, "host.error.policy");
    assert!(detail.contains("no free id"), "{detail}");

    let listed = site.call("host.user.list", "panel", json!({}));
    let names: Vec<&str> = listed["data"]["users"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| user["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["hp_site", "hp_web", "hp_last"]);
    let got = site.call("host.user.get", "panel", json!({ "name": "hp_web" }));
    assert_eq!(got["data"]["uid"], 4000000001u32);
    refused(
        &site.call("host.user.get", "panel", json!({ "name": "hp_absent" })),
        "host.error.not_found",
    );
    let groups = site.call("host.group.list", "panel", json!({}));
    assert_eq!(groups["data"]["groups"].as_array().unwrap().len(), 4);
    let got = site.call("host.group.get", "panel", json!({ "name": "hp_shared" }));
    assert_eq!(got["data"]["gid"], 4000000002u32);

    refused(
        &site.call("host.user.create", "panel", json!({ "name": "site" })),
        "host.error.policy",
    );
    refused(
        &site.call("host.user.create", "panel", json!({ "name": "hp_Site" })),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.user.create",
            "panel",
            json!({ "name": "hp_x", "shell": "sh" }),
        ),
        "host.error.policy",
    );
    let detail = refused(
        &site.call(
            "host.user.create",
            "panel",
            json!({ "name": "hp_x", "shell": "/tmp/x" }),
        ),
        "host.error.policy",
    );
    assert!(detail.contains("/tmp/x"), "{detail}");
    refused(
        &site.call(
            "host.user.create",
            "panel",
            json!({ "name": "hp_x", "shell": "/bin/sh -c id" }),
        ),
        "host.error.policy",
    );
    refused(
        &site.call("host.user.delete", "panel", json!({ "name": "root" })),
        "host.error.policy",
    );
    fs::write(
        site.root().join("passwd"),
        format!("{}hp_old:x:999:999::/nonexistent:/bin/sh\n", site.passwd()),
    )
    .unwrap();
    let detail = refused(
        &site.call("host.user.delete", "panel", json!({ "name": "hp_old" })),
        "host.error.policy",
    );
    assert!(detail.contains("999"), "{detail}");
    refused(
        &site.call("host.user.get", "panel", json!({ "name": "hp_old" })),
        "host.error.policy",
    );
    let detail = refused(
        &site.call("host.user.create", "panel", json!({ "name": "hp_old" })),
        "host.error.policy",
    );
    assert!(detail.contains("999"), "{detail}");
    let calls_before = site.calls().len();

    let removed = site.call(
        "host.user.delete",
        "panel",
        json!({ "name": "hp_web", "remove_home": true }),
    );
    assert_eq!(removed["data"], json!({ "removed": true }));
    assert_eq!(
        site.calls()[calls_before..],
        [
            "usermod --lock --expiredate 1 hp_web",
            "userdel --remove hp_web",
            "groupdel hp_web"
        ]
    );
    assert!(!site.passwd().contains("hp_web:"));
    assert!(!site.group().contains("hp_web:"));
    let removed = site.call("host.user.delete", "panel", json!({ "name": "hp_web" }));
    assert_eq!(removed["data"], json!({ "removed": false }));
    let removed = site.call("host.group.delete", "panel", json!({ "name": "hp_shared" }));
    assert_eq!(removed["data"], json!({ "removed": true }));
    assert_eq!(site.calls().last().unwrap(), "groupdel hp_shared");

    site.fail_next("useradd");
    let failed = site.call("host.user.create", "panel", json!({ "name": "hp_web" }));
    let detail = refused(&failed, "host.error.exec_failed");
    assert!(detail.contains("cannot lock"), "{detail}");
    assert!(!site.group().contains("hp_web:"));
    assert_eq!(site.calls().last().unwrap(), "groupdel hp_web");
    let line = site.audit_line(site.next_id - 1);
    assert!(line.contains("outcome=host.error.exec_failed"), "{line}");

    let mut group = fs::OpenOptions::new()
        .append(true)
        .open(site.root().join("group"))
        .unwrap();
    writeln!(group, "hp_out:x:1000:").unwrap();
    let outside = site.call("host.group.create", "panel", json!({ "name": "hp_out" }));
    let detail = refused(&outside, "host.error.policy");
    assert!(detail.contains("hp_out"), "{detail}");
}

#[test]
fn a_userdel_that_finds_the_user_busy_is_retried_and_then_succeeds() {
    let mut site = Site::start("busy");
    let created = site.call("host.user.create", "panel", json!({ "name": "hp_busy" }));
    assert_eq!(created["data"]["created"], true, "{created}");
    site.fail_next("userdel");
    let removed = site.call(
        "host.user.delete",
        "panel",
        json!({ "name": "hp_busy", "remove_home": true }),
    );
    assert_eq!(removed["data"], json!({ "removed": true }), "{removed}");
    let deletions: Vec<String> = site
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("userdel"))
        .collect();
    assert_eq!(deletions, ["userdel --remove hp_busy"; 2]);
    assert!(!site.passwd().contains("hp_busy:"));
}

#[test]
fn a_userdel_that_stays_busy_ends_after_five_rounds_and_fails() {
    let mut site = Site::start("stuck");
    site.call("host.user.create", "panel", json!({ "name": "hp_stuck" }));
    fs::write(site.root().join("busy-userdel"), b"").unwrap();
    let failed = site.call("host.user.delete", "panel", json!({ "name": "hp_stuck" }));
    let detail = refused(&failed, "host.error.exec_failed");
    assert!(detail.contains("currently used by process"), "{detail}");
    let deletions = site
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("userdel"))
        .count();
    assert_eq!(deletions, 5);
    assert!(site.passwd().contains("hp_stuck:"));
}

#[test]
fn a_userdel_failure_that_is_not_busy_is_not_retried() {
    let mut site = Site::start("lock");
    site.call("host.user.create", "panel", json!({ "name": "hp_lock" }));
    site.fail_next("userdel-lock");
    let failed = site.call("host.user.delete", "panel", json!({ "name": "hp_lock" }));
    let detail = refused(&failed, "host.error.exec_failed");
    assert!(detail.contains("cannot lock"), "{detail}");
    let deletions = site
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("userdel"))
        .count();
    assert_eq!(deletions, 1);
}

#[test]
fn a_user_outside_the_uid_range_never_has_its_processes_signalled() {
    let mut site = Site::start("range");
    let mut bystander = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("a process of the test's own uid");
    let uid = own_uid();
    assert!(!(4_000_000_000..=4_000_000_003).contains(&uid));
    fs::write(
        site.root().join("passwd"),
        format!(
            "{}hp_mine:x:{uid}:{uid}::/nonexistent:/bin/sh\n",
            site.passwd()
        ),
    )
    .unwrap();
    let detail = refused(
        &site.call("host.user.delete", "panel", json!({ "name": "hp_mine" })),
        "host.error.policy",
    );
    assert!(detail.contains("outside the uid_range"), "{detail}");
    assert!(site.calls().iter().all(|call| !call.starts_with("userdel")));
    let alive = bystander.try_wait().expect("the process state").is_none();
    bystander.kill().expect("the process is ended");
    bystander.wait().expect("the process is reaped");
    assert!(
        alive,
        "the delete signalled a process of a uid outside the range"
    );
}

#[test]
fn files_are_written_through_a_temporary_and_listed_under_the_product_prefix() {
    let mut site = Site::start("files");
    let dest = json!({ "root": "www", "name": "keel-panel-site" });
    let created = site.call(
        "host.fs.mkdir",
        "panel",
        json!({ "dest": dest, "mode": "0750", "owner": "tester" }),
    );
    assert_eq!(created["data"], json!({ "created": true }));
    let dir = site.root().join("www/keel-panel-site");
    assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o7777, 0o750);
    let created = site.call("host.fs.mkdir", "panel", json!({ "dest": dest }));
    assert_eq!(created["data"], json!({ "created": false }));

    let file = json!({ "root": "www", "name": "keel-panel-index.html" });
    let written = site.call(
        "host.fs.write",
        "panel",
        json!({ "dest": file, "content": "<h1>hi</h1>\n", "mode": "0640", "owner": "tester", "group": "tester" }),
    );
    assert_eq!(written["data"], json!({ "changed": true }));
    let path = site.root().join("www/keel-panel-index.html");
    assert_eq!(fs::read_to_string(&path).unwrap(), "<h1>hi</h1>\n");
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o640);
    let read = site.call("host.fs.read", "panel", json!({ "dest": file }));
    assert_eq!(read["data"]["content"], "<h1>hi</h1>\n");
    assert_eq!(read["data"]["mode"], "0640");
    assert_eq!(read["data"]["uid"], own_uid());
    assert_eq!(read["data"]["size"], 12);
    refused(
        &site.call(
            "host.fs.read",
            "panel",
            json!({ "dest": { "root": "www", "name": "keel-panel-absent" } }),
        ),
        "host.error.not_found",
    );
    refused(
        &site.call(
            "host.fs.write",
            "panel",
            json!({ "dest": file, "content": "x", "mode": "0999" }),
        ),
        "host.error.args",
    );
    for mode in ["4755", "2755"] {
        refused(
            &site.call(
                "host.fs.write",
                "panel",
                json!({ "dest": file, "content": "#!/bin/sh\n", "owner": "root", "mode": mode }),
            ),
            "host.error.args",
        );
        let line = site.audit_line(site.next_id - 1);
        assert!(line.contains("op=host.fs.write"), "{line}");
        assert!(line.contains("outcome=host.error.args"), "{line}");
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), "<h1>hi</h1>\n");
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o640);
    refused(
        &site.call(
            "host.fs.mkdir",
            "panel",
            json!({ "dest": { "root": "www", "name": "keel-panel-suid" }, "mode": "4755" }),
        ),
        "host.error.args",
    );
    assert!(!site.root().join("www/keel-panel-suid").exists());
    let shared = site.call(
        "host.fs.mkdir",
        "panel",
        json!({ "dest": { "root": "www", "name": "keel-panel-shared" }, "mode": "2770" }),
    );
    assert_eq!(shared["data"], json!({ "created": true }));
    assert_eq!(
        fs::metadata(site.root().join("www/keel-panel-shared"))
            .unwrap()
            .mode()
            & 0o7777,
        0o2770
    );
    fs::remove_dir(site.root().join("www/keel-panel-shared")).unwrap();
    refused(
        &site.call(
            "host.fs.write",
            "panel",
            json!({ "dest": file, "content": "x", "owner": "nobody-here" }),
        ),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.fs.write",
            "panel",
            json!({ "dest": file, "content": "x", "group": "tester" }),
        ),
        "host.error.args",
    );
    fs::write(site.root().join("www/other.txt"), "not ours").unwrap();
    fs::write(site.root().join("www/keel-dns-x"), "another product").unwrap();
    let listed = site.call("host.fs.list", "panel", json!({ "root": "www" }));
    let entries = listed["data"]["entries"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["keel-panel-index.html", "keel-panel-site"]
    );
    assert_eq!(entries[0]["kind"], "file");
    assert_eq!(entries[0]["mode"], "0640");
    assert_eq!(entries[1]["kind"], "dir");
    let listed = site.call("host.fs.list", "dns", json!({ "root": "www" }));
    assert_eq!(listed["data"]["entries"].as_array().unwrap().len(), 1);

    refused(
        &site.call(
            "host.fs.remove",
            "panel",
            json!({ "dest": { "root": "www", "name": "other.txt" } }),
        ),
        "host.error.policy",
    );
    fs::write(dir.join("inner"), "x").unwrap();
    let failed = site.call("host.fs.remove", "panel", json!({ "dest": dest }));
    refused(&failed, "host.error.io");
    let removed = site.call(
        "host.fs.remove",
        "panel",
        json!({ "dest": dest, "recursive": true }),
    );
    assert_eq!(removed["data"], json!({ "removed": true }));
    assert!(!dir.exists());
    let removed = site.call("host.fs.remove", "panel", json!({ "dest": file }));
    assert_eq!(removed["data"], json!({ "removed": true }));
    let removed = site.call("host.fs.remove", "panel", json!({ "dest": file }));
    assert_eq!(removed["data"], json!({ "removed": false }));
    assert!(site.root().join("www/other.txt").exists());
    assert!(site.calls().is_empty());
}

#[test]
fn an_account_root_names_its_files_by_the_accounts_of_the_product() {
    let mut site = Site::start("accounts");
    let account = json!({ "root": "accounts", "name": "hp_upload" });
    let written = site.call(
        "host.fs.write",
        "panel",
        json!({ "dest": account, "content": "local_root=/srv\n" }),
    );
    assert_eq!(written["data"], json!({ "changed": true }));
    let path = site.root().join("accounts/hp_upload");
    assert_eq!(fs::read_to_string(&path).unwrap(), "local_root=/srv\n");
    for (product, dest) in [
        (
            "panel",
            json!({ "root": "accounts", "name": "keel-panel-upload" }),
        ),
        (
            "panel",
            json!({ "root": "accounts", "name": "hp_../upload" }),
        ),
        ("panel", json!({ "root": "www", "name": "hp_upload" })),
        ("dns", json!({ "root": "accounts", "name": "hp_upload" })),
    ] {
        refused(
            &site.call(
                "host.fs.write",
                product,
                json!({ "dest": dest, "content": "x\n" }),
            ),
            "host.error.policy",
        );
    }
    assert!(!site.root().join("accounts/keel-panel-upload").exists());
    assert!(!site.root().join("www/hp_upload").exists());
    fs::write(site.root().join("accounts/operator"), "kept\n").unwrap();
    let listed = site.call("host.fs.list", "panel", json!({ "root": "accounts" }));
    let names: Vec<&str> = listed["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert_eq!(names, ["hp_upload"]);
    let removed = site.call("host.fs.remove", "panel", json!({ "dest": account }));
    assert!(removed["ok"].as_bool().unwrap(), "{removed}");
    assert!(!path.exists());
    assert_eq!(
        fs::read_to_string(site.root().join("accounts/operator")).unwrap(),
        "kept\n"
    );
}

#[test]
fn service_operations_reach_listed_units_through_systemctl_alone() {
    let mut site = Site::start("service");
    let answer = site.call("host.service.reload", "dns", json!({ "name": "named" }));
    assert_eq!(answer["data"], json!({ "name": "named", "reload": true }));
    let answer = site.call(
        "host.service.restart",
        "dns",
        json!({ "name": "named", "validate": "named.check" }),
    );
    assert_eq!(answer["data"], json!({ "name": "named", "restart": true }));
    assert_eq!(
        site.calls(),
        [
            "systemctl reload named",
            "named-checkconf -z",
            "systemctl restart named"
        ]
    );
    site.fail_next("check");
    let answer = site.call(
        "host.service.reload",
        "dns",
        json!({ "name": "named", "validate": "named.check" }),
    );
    assert_eq!(
        refused(&answer, "host.error.validate_failed"),
        CHECK_MESSAGE
    );
    assert_eq!(site.calls().len(), 4);
    site.fail_next("systemctl");
    let answer = site.call("host.service.reload", "dns", json!({ "name": "named" }));
    assert_eq!(
        refused(&answer, "host.error.reload_failed"),
        SYSTEMCTL_MESSAGE
    );
    refused(
        &site.call("host.service.reload", "dns", json!({ "name": "sshd" })),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.service.reload",
            "dns",
            json!({ "name": "named", "validate": "other" }),
        ),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.service.reload",
            "dns",
            json!({ "name": "named; reboot" }),
        ),
        "host.error.policy",
    );
    assert_eq!(site.calls()[4..], ["systemctl reload named", ASKED]);
    fs::write(site.root().join("inactive-named"), "").unwrap();
    let listed = site.call("host.service.list", "dns", json!({}));
    assert_eq!(
        listed["data"],
        json!({ "services": [{ "name": "named", "state": "inactive" }] })
    );
}

#[test]
fn start_and_stop_reach_listed_units_and_status_reads_their_memory_and_start() {
    let mut site = Site::start("service-status");
    let answer = site.call("host.service.stop", "dns", json!({ "name": "named" }));
    assert_eq!(answer["data"], json!({ "name": "named", "stop": true }));
    let answer = site.call(
        "host.service.start",
        "dns",
        json!({ "name": "named", "validate": "named.check" }),
    );
    assert_eq!(answer["data"], json!({ "name": "named", "start": true }));
    refused(
        &site.call("host.service.stop", "dns", json!({ "name": "sshd" })),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.service.stop",
            "dns",
            json!({ "name": "named", "validate": "named.check" }),
        ),
        "host.error.args",
    );
    fs::write(
        site.root().join("unit-files"),
        "php8.4-fpm.service enabled enabled\n",
    )
    .unwrap();
    fs::write(
        site.root().join("show"),
        "ActiveState=active\nLoadState=loaded\nMemoryCurrent=7340032\nActiveEnterTimestamp=@1790000000\nUnitFileState=enabled\n\nActiveState=failed\nLoadState=loaded\nMemoryCurrent=[not set]\nActiveEnterTimestamp=@1789000000\nUnitFileState=static\n",
    )
    .unwrap();
    let answer = site.call("host.service.status", "dns", json!({}));
    assert_eq!(
        answer["data"],
        json!({ "services": [
            { "name": "named", "state": "active", "installed": true, "memory": 7340032, "since": 1790000000, "enabled": true },
            { "name": "php8.4-fpm", "state": "failed", "installed": true, "memory": null, "since": null, "enabled": null }
        ] }),
        "{answer}"
    );
    fs::write(site.root().join("show"), "ActiveState=active\n").unwrap();
    let answer = site.call("host.service.status", "dns", json!({}));
    assert!(
        refused(&answer, "host.error.exec_failed").contains("1 block(s) for 2 unit(s)"),
        "{answer}"
    );
    assert_eq!(
        site.calls(),
        [
            "systemctl stop named",
            "named-checkconf -z",
            "systemctl start named",
            "systemctl list-unit-files --no-legend --type=service php*-fpm.service",
            "systemctl show --timestamp=unix --property=LoadState,ActiveState,MemoryCurrent,ActiveEnterTimestamp,UnitFileState named php8.4-fpm",
            "systemctl list-unit-files --no-legend --type=service php*-fpm.service",
            "systemctl show --timestamp=unix --property=LoadState,ActiveState,MemoryCurrent,ActiveEnterTimestamp,UnitFileState named php8.4-fpm"
        ]
    );
    let line = site.audit_line(1);
    assert!(line.contains("op=host.service.stop"), "{line}");
}

#[test]
fn boot_disables_a_stopped_unit_and_enables_a_started_one_under_the_same_policy() {
    let mut site = Site::start("service-boot");
    let boot = json!({ "name": "named", "boot": true });
    let stopped = site.call("host.service.stop", "dns", boot);
    assert_eq!(stopped["data"], json!({ "name": "named", "stop": true }));
    let checked = json!({ "name": "named", "validate": "named.check", "boot": true });
    let started = site.call("host.service.start", "dns", checked.clone());
    assert_eq!(started["data"], json!({ "name": "named", "start": true }));
    for op in ["host.service.stop", "host.service.start"] {
        let answer = site.call(op, "dns", json!({ "name": "named", "boot": false }));
        assert_eq!(answer["ok"], true, "{answer}");
        let foreign = site.call(op, "dns", json!({ "name": "sshd", "boot": true }));
        refused(&foreign, "host.error.policy");
    }
    for op in ["host.service.reload", "host.service.restart"] {
        refused(&site.call(op, "dns", checked.clone()), "host.error.args");
    }
    site.fail_next("systemctl");
    let failed = site.call(
        "host.service.stop",
        "dns",
        json!({ "name": "named", "boot": true }),
    );
    assert_eq!(
        refused(&failed, "host.error.reload_failed"),
        SYSTEMCTL_MESSAGE
    );
    assert_eq!(
        site.calls(),
        [
            "systemctl disable --now named",
            ASKED,
            "named-checkconf -z",
            "systemctl enable --now named",
            "systemctl stop named",
            "systemctl start named",
            "systemctl disable --now named",
        ]
    );
    site.stands("failed", "disabled");
    let boot = json!({ "name": "named", "boot": true });
    let stopped = site.call("host.service.stop", "dns", boot);
    assert_eq!(stopped["ok"], true, "{stopped}");
    assert_eq!(
        site.calls()[7..],
        [
            "systemctl disable --now named",
            ASKED,
            "systemctl reset-failed named"
        ]
    );
}

#[test]
fn a_reload_is_left_out_only_for_a_unit_that_is_stopped_and_disabled() {
    let mut site = Site::start("service-rest");
    let target = site.zone(ZONE_FILE);
    let reload = json!({ "name": "named", "validate": "named.check" });

    site.stands("inactive", "disabled");
    site.fail_next("systemctl");
    let answer = site.apply(1, records("192.0.2.1"), ZONE_FILE);
    assert_eq!(answer["data"], json!({ "changed": true, "reload": false }));
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        rendered(1, "192.0.2.1")
    );
    site.fail_next("systemctl");
    let answer = site.call("host.service.reload", "dns", reload.clone());
    assert_eq!(answer["data"], json!({ "name": "named", "reload": false }));

    site.fail_next("check");
    refused(
        &site.apply(2, records("192.0.2.2"), ZONE_FILE),
        "host.error.validate_failed",
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        rendered(1, "192.0.2.1")
    );

    for (state, file) in [
        ("inactive", "enabled"),
        ("failed", "disabled"),
        ("active", "disabled"),
        ("inactive", "static"),
    ] {
        site.stands(state, file);
        site.fail_next("systemctl");
        refused(
            &site.apply(3, records("192.0.2.3"), ZONE_FILE),
            "host.error.reload_failed",
        );
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            rendered(1, "192.0.2.1")
        );
        site.fail_next("systemctl");
        let answer = site.call("host.service.reload", "dns", reload.clone());
        refused(&answer, "host.error.reload_failed");
    }
}

#[test]
fn the_socket_is_bound_again_when_it_disappears() {
    let mut site = Site::start("rebind");
    assert_eq!(site.call("host.service.list", "dns", json!({}))["ok"], true);
    fs::remove_file(&site.socket).unwrap();
    let started = Instant::now();
    while !site.socket.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the socket was not bound again"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(site.call("host.service.list", "dns", json!({}))["ok"], true);
    let text = journal();
    assert!(text.contains("bound again"), "{text}");
}

#[test]
fn a_starting_agent_removes_only_the_dumps_and_downloads_an_agent_left_unfinished() {
    let dir = Site::tree();
    let root = dir.path().to_owned();
    let policy = format!(
        "policy:\n  file_roots: {{ dumps: {root}/dumps, transfer: {root}/transfer, zones: {root}/zones }}\n  products:\n    panel: {{ drop_in_prefix: keel-panel- }}\n",
        root = root.display()
    );
    let plant = |name: &str, mode: u32| {
        let path = root.join(name);
        fs::write(&path, "-- half").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    };
    fs::create_dir(root.join("dumps")).unwrap();
    let cut = [
        "dumps/.keel-panel-1-0.sql.tmp",
        "dumps/.keel-panel-1-pg0.dump.tmp",
        "transfer/.keel-panel-download-1.tmp",
    ];
    let gone = cut.map(|name| plant(name, 0o600));
    let mut kept = [
        "dumps/keel-panel-1-0.sql",
        "dumps/.keel-panel-1-0.sql.sha256",
        "dumps/.keel-other-1.sql.tmp",
        "dumps/.keel-panel-.tmp",
        "zones/.keel-panel-1-0.sql.tmp",
        "transfer/keel-panel-download-1",
        "transfer/keel-panel-upload-1",
    ]
    .map(|name| plant(name, 0o600))
    .to_vec();
    kept.push(plant("dumps/.keel-panel-2-0.sql.tmp", 0o644));
    let link = root.join("dumps/.keel-panel-3-0.sql.tmp");
    std::os::unix::fs::symlink(&kept[0], &link).unwrap();
    let folder = root.join("dumps/.keel-panel-4-0.sql.tmp");
    fs::create_dir(&folder).unwrap();
    kept.extend([link, folder]);

    let site = Site::launch(dir, &policy, "unfinished", own_uid());
    for path in &gone {
        assert!(!path.exists(), "{}", path.display());
    }
    for path in &kept {
        assert!(fs::symlink_metadata(path).is_ok(), "{}", path.display());
    }

    let written = plant(cut[0], 0o600);
    let policy = Policy::load(&root.join("agent.yaml")).unwrap();
    let second = Agent::new(policy, own_uid(), root.join("templates"));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert!(runtime.block_on(second.bind(&site.socket)).is_err());
    assert!(written.exists());
}

#[test]
fn a_starting_agent_removes_what_an_interrupted_restore_of_postgresql_left() {
    let dir = Site::tree();
    let root = dir.path().to_owned();
    let left = "00112233445566778899aabbccddeeff.0011223344556677";
    stub(
        &root,
        "setpriv",
        "while [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
    );
    stub(
        &root,
        "psql",
        &format!(
            "input=$(cat)\ncase $input in\n  *server_version_num*) echo 170006;;\n  *'UNION SELECT'*) echo keel.restore.{left};;\n  *) printf '%s\\n' \"$input\" > ROOT/swept.part; mv ROOT/swept.part ROOT/swept;;\nesac\n"
        ),
    );
    fs::create_dir(root.join("cluster")).unwrap();
    fs::write(root.join("cluster/.s.PGSQL.5433"), "").unwrap();
    let policy = format!(
        "policy:\n  software: {{ allow: [postgresql] }}\n  tools: {{ setpriv: {root}/bin/setpriv, postgresql_bin: {root}/bin, postgresql_socket: {root}/cluster }}\n",
        root = root.display()
    );
    let _site = Site::launch(dir, &policy, "restores", own_uid());
    let started = Instant::now();
    while !root.join("swept").exists() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "nothing was swept"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let script = fs::read_to_string(root.join("swept")).unwrap();
    assert!(script.contains(&left.replace('.', "[.]")), "{script}");
}

#[test]
fn a_symlink_planted_at_the_socket_path_leaves_its_target_alone_on_the_rebind() {
    let mut site = Site::start("socket-link");
    let target = site.root().join("sentinel");
    fs::write(&target, "sentinel").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    let planted = site.root().join("run/planted");
    std::os::unix::fs::symlink(&target, &planted).unwrap();
    fs::rename(&planted, &site.socket).unwrap();
    let started = Instant::now();
    while !fs::symlink_metadata(&site.socket)
        .unwrap()
        .file_type()
        .is_socket()
    {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the socket was not bound again"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(fs::metadata(&target).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(fs::read_to_string(&target).unwrap(), "sentinel");
    assert_eq!(
        fs::symlink_metadata(&site.socket).unwrap().mode() & 0o777,
        0o666
    );
    assert_eq!(site.call("host.service.list", "dns", json!({}))["ok"], true);
}

#[test]
fn a_planted_symlink_is_never_followed_by_a_file_write() {
    let mut site = Site::start("file-link");
    let sentinel = site.root().join("sentinel");
    fs::write(&sentinel, "sentinel").unwrap();
    fs::set_permissions(&sentinel, fs::Permissions::from_mode(0o600)).unwrap();
    let temporary = site.zone(".keel-dns-x.tmp");
    std::os::unix::fs::symlink(&sentinel, &temporary).unwrap();
    let dest = json!({ "root": "zones", "name": "keel-dns-x" });
    let written = site.call(
        "host.fs.write",
        "dns",
        json!({ "dest": dest, "content": "zone\n", "mode": "0644" }),
    );
    assert_eq!(written["data"], json!({ "changed": true }), "{written}");
    assert_eq!(
        fs::read_to_string(site.zone("keel-dns-x")).unwrap(),
        "zone\n"
    );
    assert!(fs::symlink_metadata(&temporary).is_err());
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "sentinel");
    assert_eq!(fs::metadata(&sentinel).unwrap().mode() & 0o7777, 0o600);

    std::os::unix::fs::symlink(&sentinel, site.zone("keel-dns-y")).unwrap();
    let linked = json!({ "root": "zones", "name": "keel-dns-y" });
    refused(
        &site.call("host.fs.read", "dns", json!({ "dest": linked })),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.fs.write",
            "dns",
            json!({ "dest": linked, "content": "zone\n", "mode": "0644" }),
        ),
        "host.error.policy",
    );
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "sentinel");
    assert_eq!(fs::metadata(&sentinel).unwrap().mode() & 0o7777, 0o600);
}

#[test]
fn every_catalogue_operation_refuses_an_argument_it_does_not_know() {
    let mut site = Site::start("unknown-argument");
    for op in [
        "host.user.create",
        "host.user.delete",
        "host.user.get",
        "host.user.list",
        "host.group.create",
        "host.group.delete",
        "host.group.get",
        "host.group.list",
        "host.fs.write",
        "host.fs.read",
        "host.fs.remove",
        "host.fs.mkdir",
        "host.fs.list",
        "host.service.reload",
        "host.service.restart",
        "host.service.list",
        "host.service.start",
        "host.service.stop",
        "host.service.status",
        "host.template.apply",
        "host.pkg.install",
        "host.pkg.remove",
        "host.pkg.get",
        "host.pkg.refresh",
        "host.cron.write",
        "host.cron.remove",
        "host.cron.list",
        "host.quota.set",
        "host.quota.list",
        "host.exec",
        "host.home.list",
        "host.home.mkdir",
        "host.home.rename",
        "host.home.remove",
        "host.home.chmod",
        "host.home.read",
        "host.home.write",
        "host.home.way",
        "host.postgres.cluster",
        "host.postgres.login",
    ] {
        let answer = site.call(op, "panel", json!({ "argv": ["/bin/sh", "-c", "id"] }));
        let detail = refused(&answer, "host.error.args");
        assert!(detail.contains("unknown field `argv`"), "{op}: {detail}");
    }
    assert!(site.calls().is_empty(), "{:?}", site.calls());
}

#[test]
fn a_file_the_agent_places_is_never_writable_by_every_account() {
    let mut site = Site::start("world-write");
    let file = json!({ "root": "zones", "name": "keel-dns-open" });
    let written = site.call(
        "host.fs.write",
        "dns",
        json!({ "dest": file, "content": "x\n", "mode": "0666" }),
    );
    let detail = refused(&written, "host.error.policy");
    assert!(detail.contains("lets every account"), "{detail}");
    let applied = site.call(
        "host.template.apply",
        "dns",
        json!({
            "template": "bind/zone.j2",
            "vars": { "origin": "a.org", "serial": 1, "records": [] },
            "dest": file,
            "mode": "0646",
        }),
    );
    refused(&applied, "host.error.policy");
    assert!(!site.zone("keel-dns-open").exists());
    let dir = json!({ "root": "www", "name": "keel-panel-open" });
    refused(
        &site.call(
            "host.fs.mkdir",
            "panel",
            json!({ "dest": dir, "mode": "0777" }),
        ),
        "host.error.policy",
    );
    assert!(!site.root().join("www/keel-panel-open").exists());
    let sticky = site.call(
        "host.fs.mkdir",
        "panel",
        json!({ "dest": dir, "mode": "1777" }),
    );
    assert_eq!(sticky["data"], json!({ "created": true }), "{sticky}");
    assert_eq!(
        fs::metadata(site.root().join("www/keel-panel-open"))
            .unwrap()
            .mode()
            & 0o7777,
        0o1777
    );
}

#[test]
fn no_setfsuid_and_no_credential_change_on_a_worker_thread() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect(&src, &mut files);
    assert!(files.len() > 5, "{files:?}");
    let mut credential_files = Vec::new();
    for file in &files {
        let text = fs::read_to_string(file).unwrap();
        assert!(
            !text.contains("setfsuid"),
            "{} names setfsuid",
            file.display()
        );
        assert!(
            !text.contains("setfsgid"),
            "{} names setfsgid",
            file.display()
        );
        let changes_credentials = [
            "setresuid",
            "setresgid",
            "setuid(",
            "seteuid",
            "setreuid",
            "setgroups",
        ]
        .iter()
        .any(|call| text.contains(call));
        if changes_credentials {
            credential_files.push(file.clone());
            assert!(
                !text.contains("spawn_blocking"),
                "{} changes credentials and names spawn_blocking",
                file.display()
            );
            assert!(
                !text.contains("std::thread") && !text.contains("thread::spawn"),
                "{} changes credentials and spawns a thread",
                file.display()
            );
            assert!(
                text.contains("pre_exec"),
                "{} changes credentials outside pre_exec",
                file.display()
            );
            assert!(
                text.contains("cfg(target_os = \"linux\")"),
                "{} changes credentials without the Linux gate",
                file.display()
            );
        }
    }
    assert_eq!(credential_files, [src.join("exec.rs")]);
    let worker_files: Vec<&PathBuf> = files
        .iter()
        .filter(|file| fs::read_to_string(file).unwrap().contains("spawn_blocking"))
        .collect();
    assert_eq!(worker_files, [&src.join("agent.rs")]);
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files.sort();
}

#[test]
fn a_service_pattern_lists_and_reloads_the_installed_versions_alone() {
    let mut site = Site::start("pattern");
    fs::write(
        site.root().join("unit-files"),
        "php8.2-fpm.service enabled enabled\nphp8.4-fpm.service disabled enabled\nphp-fpm-evil.service enabled enabled\nnginx.service enabled enabled\n",
    )
    .unwrap();
    fs::write(site.root().join("inactive-php8.4-fpm"), "").unwrap();
    let listed = site.call("host.service.list", "panel", json!({}));
    assert_eq!(
        listed["data"],
        json!({ "services": [
            { "name": "named", "state": "active" },
            { "name": "php8.2-fpm", "state": "active" },
            { "name": "php8.4-fpm", "state": "inactive" }
        ] }),
        "{listed}"
    );
    assert_eq!(
        site.call(
            "host.service.reload",
            "panel",
            json!({ "name": "php8.4-fpm" })
        )["ok"],
        true
    );
    for name in ["php-fpm-evil", "php*-fpm", "nginx"] {
        refused(
            &site.call("host.service.reload", "panel", json!({ "name": name })),
            "host.error.policy",
        );
    }
    assert_eq!(
        site.calls(),
        [
            "systemctl list-unit-files --no-legend --type=service php*-fpm.service",
            "systemctl is-active named php8.2-fpm php8.4-fpm",
            "systemctl reload php8.4-fpm"
        ]
    );
}

#[test]
fn a_pattern_without_a_unit_hides_no_other_service_and_a_listing_that_fails_is_an_error() {
    let mut site = Site::start("pattern-empty");
    fs::write(
        site.root().join("show"),
        "ActiveState=active\nLoadState=loaded\nMemoryCurrent=7340032\nActiveEnterTimestamp=@1790000000\nUnitFileState=enabled\n",
    )
    .unwrap();
    let answer = site.call("host.service.status", "dns", json!({}));
    assert_eq!(
        answer["data"],
        json!({ "services": [
            { "name": "named", "state": "active", "installed": true, "memory": 7340032, "since": 1790000000, "enabled": true }
        ] }),
        "{answer}"
    );
    fs::write(site.root().join("fail-listing"), "").unwrap();
    for op in ["host.service.status", "host.service.list"] {
        let answer = site.call(op, "dns", json!({}));
        assert_eq!(
            refused(&answer, "host.error.exec_failed"),
            SYSTEMCTL_MESSAGE
        );
    }
}

#[test]
fn a_user_inside_the_range_is_locked_unlocked_and_given_a_shell() {
    let mut site = Site::start("modify");
    assert_eq!(
        site.call("host.user.create", "panel", json!({ "name": "hp_site" }))["data"]["created"],
        true
    );
    let locked = site.call(
        "host.user.modify",
        "panel",
        json!({ "name": "hp_site", "locked": true }),
    );
    assert_eq!(locked["data"]["locked"], true, "{locked}");
    assert_eq!(locked["data"]["uid"], 4000000000u32);
    let shell = site.call(
        "host.user.modify",
        "panel",
        json!({ "name": "hp_site", "shell": "/bin/bash" }),
    );
    assert_eq!(shell["data"]["shell"], "/bin/bash", "{shell}");
    assert!(shell["data"].get("locked").is_none(), "{shell}");
    let unlocked = site.call(
        "host.user.modify",
        "panel",
        json!({ "name": "hp_site", "locked": false, "shell": "/usr/sbin/nologin" }),
    );
    assert_eq!(unlocked["data"]["locked"], false, "{unlocked}");
    assert_eq!(unlocked["data"]["shell"], "/usr/sbin/nologin");
    assert_eq!(
        site.calls()[2..],
        [
            "usermod --lock --expiredate 1 hp_site",
            "usermod --shell /bin/bash hp_site",
            "usermod --shell /usr/sbin/nologin --unlock --expiredate  hp_site"
        ]
    );

    refused(
        &site.call("host.user.modify", "panel", json!({ "name": "hp_site" })),
        "host.error.args",
    );
    refused(
        &site.call(
            "host.user.modify",
            "panel",
            json!({ "name": "hp_site", "shell": "/bin/zsh" }),
        ),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.user.modify",
            "panel",
            json!({ "name": "tester", "locked": true }),
        ),
        "host.error.policy",
    );
    refused(
        &site.call(
            "host.user.modify",
            "panel",
            json!({ "name": "hp_absent", "locked": true }),
        ),
        "host.error.not_found",
    );
    fs::write(
        site.root().join("passwd"),
        format!("{}hp_old:x:999:999::/nonexistent:/bin/sh\n", site.passwd()),
    )
    .unwrap();
    refused(
        &site.call(
            "host.user.modify",
            "panel",
            json!({ "name": "hp_old", "locked": true }),
        ),
        "host.error.policy",
    );
    assert_eq!(site.calls().len(), 5);
}

#[test]
fn a_home_operation_runs_the_worker_as_the_account_and_never_leaves_its_home() {
    let mut site = Site::start("home");
    let root = site.root().to_owned();
    let home = root.join("www/keel-panel-files");
    fs::create_dir_all(home.join("site")).expect("the home");
    fs::create_dir(root.join("outside")).expect("a directory beside the home");
    std::os::unix::fs::symlink(root.join("outside"), home.join("escape")).expect("the link");
    let mut passwd = site.passwd();
    passwd.push_str(&format!(
        "hp_files:x:4000000001:4000000001::{}:/usr/sbin/nologin\n",
        home.display()
    ));
    fs::write(root.join("passwd"), passwd).expect("passwd");
    let home = home.canonicalize().expect("the canonical home");
    let listed = site.call(
        "host.home.list",
        "panel",
        json!({ "user": "hp_files", "path": "site" }),
    );
    assert_eq!(
        listed["data"],
        json!({ "entries": [], "truncated": false }),
        "{listed}"
    );
    assert_eq!(
        site.calls().last().map(String::as_str),
        Some(
            format!(
                "keel agent-exec --uid 4000000001 --policy {policy} {keel} agent-home --home {home} list {home}/site",
                policy = root.join("agent.yaml").display(),
                keel = root.join("bin/keel").display(),
                home = home.display(),
            )
            .as_str()
        )
    );
    fs::write(root.join("transfer/keel-panel-upload"), "hello").expect("the staged upload");
    let written = site.call(
        "host.home.write",
        "panel",
        json!({ "user": "hp_files", "path": "site/index.html", "source": { "root": "transfer", "name": "keel-panel-upload" } }),
    );
    assert_eq!(written["data"]["bytes"], 5, "{written}");
    assert_eq!(
        fs::read_to_string(home.join("site/index.html")).expect("the written file"),
        "hello"
    );
    let read = site.call(
        "host.home.read",
        "panel",
        json!({ "user": "hp_files", "path": "site/index.html", "dest": { "root": "transfer", "name": "keel-panel-download" } }),
    );
    assert_eq!(read["data"]["bytes"], 5, "{read}");
    let staged = root.join("transfer/keel-panel-download");
    assert_eq!(fs::read_to_string(&staged).expect("the download"), "hello");
    let meta = fs::metadata(&staged).expect("the download");
    assert_eq!((meta.uid(), meta.mode() & 0o777), (own_uid(), 0o600));
    let calls = site.calls();
    let copied = calls.last().expect("a call");
    assert!(
        copied.ends_with(&format!(" read {}/site/index.html 1048576", home.display())),
        "{copied}"
    );
    let told = "the file takes 2097152 bytes, and 1048576 can be copied now";
    for (then, key, detail) in [
        (
            format!("echo '{told}' >&2; exit 7"),
            "host.error.no_space",
            told,
        ),
        (
            "exec cat /dev/zero".to_owned(),
            "host.error.no_space",
            " bytes, and 1048576 can be copied now",
        ),
        (
            "echo 'the disk went away' >&2; exit 1".to_owned(),
            "host.error.io",
            "the disk went away",
        ),
        ("kill -9 $$".to_owned(), "host.error.exec_failed", "signal"),
    ] {
        fs::write(root.join("then"), &then).expect("what the worker does next");
        let failed = site.call(
            "host.home.read",
            "panel",
            json!({ "user": "hp_files", "path": "site/index.html", "dest": { "root": "transfer", "name": "keel-panel-broken" } }),
        );
        let said = refused(&failed, key);
        assert!(said.contains(detail), "{then}: {said}");
        let mut left: Vec<_> = fs::read_dir(root.join("transfer"))
            .expect("the transfer directory")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["keel-panel-download", "keel-panel-upload"], "{then}");
    }
    let taken = site.call(
        "host.home.rename",
        "panel",
        json!({ "user": "hp_files", "from": "site/index.html", "to": "site/index.html" }),
    );
    assert!(refused(&taken, "host.error.exists").contains("already exists"));
    let before = site.calls().len();
    for (op, args) in [
        (
            "host.home.list",
            json!({ "user": "hp_files", "path": "escape" }),
        ),
        (
            "host.home.list",
            json!({ "user": "hp_files", "path": "escape/missing" }),
        ),
        (
            "host.home.read",
            json!({ "user": "hp_files", "path": "escape/missing", "dest": { "root": "transfer", "name": "keel-panel-download" } }),
        ),
        (
            "host.home.mkdir",
            json!({ "user": "hp_files", "path": "../outside/made" }),
        ),
        (
            "host.home.write",
            json!({ "user": "hp_files", "path": "escape/planted", "source": { "root": "transfer", "name": "keel-panel-download" } }),
        ),
        (
            "host.home.remove",
            json!({ "user": "hp_files", "path": "/etc/passwd" }),
        ),
        ("host.home.list", json!({ "user": "root", "path": "" })),
    ] {
        let answer = site.call(op, "panel", args);
        refused(&answer, "host.error.policy");
    }
    let ghost = site.call(
        "host.home.list",
        "panel",
        json!({ "user": "hp_ghost", "path": "" }),
    );
    refused(&ghost, "host.error.not_found");
    for mode in ["4755", "-x", "+644"] {
        let answer = site.call(
            "host.home.chmod",
            "panel",
            json!({ "user": "hp_files", "path": "site/index.html", "mode": mode }),
        );
        assert!(
            refused(&answer, "host.error.args").contains(mode),
            "{answer}"
        );
    }
    assert_eq!(site.calls().len(), before, "{:?}", site.calls());
    assert!(
        fs::read_dir(root.join("outside"))
            .expect("outside")
            .next()
            .is_none()
    );
}

#[test]
fn the_way_to_a_root_is_looked_at_as_an_account_whose_home_is_in_a_home_root_of_the_product() {
    let ids = ids();
    let mut site = Site::start_bare("way", &ids);
    let home = site.www().join("alice").display().to_string();
    site.add_accounts(&[
        ("alice", ids.uid, ids.gid, home.as_str()),
        ("dora", ids.uid + 1, ids.gid + 1, "/home/dora"),
        ("mx_bob", ids.uid + 2, ids.gid + 2, home.as_str()),
        ("sam", ids.outside, ids.outside, home.as_str()),
    ]);
    let asked = |user: &str, root: &str| json!({ "user": user, "root": root });
    for user in ["root", "dora", "mx_bob", "sam"] {
        let answer = site.call("host.home.way", "panel", asked(user, "site"));
        refused(&answer, "host.error.policy");
    }
    let answer = site.call("host.home.way", "dns", asked("alice", "site"));
    refused(&answer, "host.error.policy");
    let answer = site.call("host.home.way", "panel", asked("ghost", "site"));
    refused(&answer, "host.error.not_found");
    for (root, key) in [
        ("/etc", "host.error.policy"),
        ("site/../../bob", "host.error.policy"),
        ("", "host.error.args"),
        ("./site", "host.error.args"),
        ("site//public", "host.error.args"),
        ("site/", "host.error.args"),
    ] {
        let answer = site.call("host.home.way", "panel", asked("alice", root));
        refused(&answer, key);
    }
    assert!(site.calls().is_empty(), "{:?}", site.calls());

    let failed = site.call("host.home.way", "panel", asked("alice", "site/public"));
    let detail = refused(&failed, "host.error.exec_failed");
    assert!(!detail.contains("secret"), "{detail}");
    let told = json!({ "way": "refused", "path": "site", "target": "foreign" });
    fs::write(site.root().join("told-way"), told.to_string()).expect("the answer of the look");
    let answer = site.call("host.home.way", "panel", asked("alice", "site/public"));
    assert_eq!(answer["data"], told, "{answer}");
    let calls = site.calls();
    let look = calls.last().expect("a call");
    assert!(
        look.starts_with(&format!("keel agent-exec --uid {} ", ids.uid))
            && look.ends_with(&format!(" agent-home --home {home} way site/public")),
        "{look}"
    );
}

fn account_operations(name: &str) -> Vec<(&'static str, Value)> {
    let limits = json!({ "soft": 0, "hard": 0 });
    vec![
        (
            "host.user.create",
            json!({ "name": name, "home": { "root": "www", "name": name } }),
        ),
        ("host.user.create", json!({ "name": name })),
        ("host.user.modify", json!({ "name": name, "locked": true })),
        (
            "host.user.delete",
            json!({ "name": name, "remove_home": true }),
        ),
        ("host.user.get", json!({ "name": name })),
        ("host.home.list", json!({ "user": name, "path": "" })),
        ("host.home.way", json!({ "user": name, "root": "site" })),
        (
            "host.quota.set",
            json!({ "user": name, "root": "www", "blocks": limits, "inodes": limits }),
        ),
        (
            "host.cron.write",
            json!({ "name": "keel-panel-job", "jobs": [{ "schedule": "@daily", "user": name, "exec": "certbot" }] }),
        ),
    ]
}

#[test]
fn bare_names_refuse_reserved_names_and_foreign_accounts_on_every_account_operation() {
    let ids = ids();
    let mut site = Site::start_bare("bare-refused", &ids);
    site.add_accounts(&[
        ("kp_acme", ids.to, ids.to, "/nonexistent"),
        ("sam", ids.outside, ids.outside, "/home/sam"),
    ]);
    for name in ["root", "www-data", "keel", "kp_acme", "../x", "sam"] {
        for (op, args) in account_operations(name) {
            let answer = site.call(op, "panel", args);
            let detail = refused(&answer, "host.error.policy");
            assert!(!detail.is_empty(), "{op} {name}");
        }
        for op in ["host.group.create", "host.group.delete"] {
            refused(
                &site.call(op, "panel", json!({ "name": name })),
                "host.error.policy",
            );
        }
    }
    let detail = refused(
        &site.call("host.user.get", "panel", json!({ "name": "kp_acme" })),
        "host.error.policy",
    );
    assert!(detail.contains("plugin"), "{detail}");
    assert!(site.calls().is_empty(), "{:?}", site.calls());
    assert!(
        fs::read_dir(site.root().join("cron"))
            .unwrap()
            .next()
            .is_none()
    );
    assert!(
        fs::read_dir(site.root().join("www"))
            .unwrap()
            .next()
            .is_none()
    );
    let listed = site.call("host.user.list", "panel", json!({}));
    assert_eq!(listed["data"]["users"], json!([]), "{listed}");
}

#[test]
fn a_bare_account_needs_both_its_uid_and_its_gid_inside_the_range() {
    let ids = ids();
    let mut site = Site::start_bare("bare-ids", &ids);
    let www = site.www();
    site.add_accounts(&[
        (
            "mixa",
            ids.to,
            ids.outside,
            &www.join("mixa").display().to_string(),
        ),
        (
            "mixb",
            ids.outside,
            ids.to - 1,
            &www.join("mixb").display().to_string(),
        ),
    ]);
    for name in ["mixa", "mixb"] {
        for (op, args) in account_operations(name) {
            let detail = refused(&site.call(op, "panel", args), "host.error.policy");
            assert!(
                detail.contains("outside the uid_range"),
                "{op} {name}: {detail}"
            );
        }
        let checked = site.call("host.user.check", "panel", json!({ "name": name }));
        assert_eq!(checked["data"]["account"], "foreign", "{checked}");
        assert_eq!(checked["data"]["available"], false, "{checked}");
    }
    assert!(site.calls().is_empty(), "{:?}", site.calls());
    let listed = site.call("host.user.list", "panel", json!({}));
    assert_eq!(listed["data"]["users"], json!([]), "{listed}");
}

#[test]
fn a_bare_home_is_refused_wherever_something_already_is_and_that_thing_stays_as_it_was() {
    let ids = ids();
    let mut site = Site::start_bare("bare-taken", &ids);
    let root = site.root().to_owned();
    let www = site.www();
    fs::create_dir(root.join("other")).unwrap();
    fs::write(root.join("other/secret"), "theirs").unwrap();
    for dir in ["html", "sites"] {
        fs::create_dir(www.join(dir)).unwrap();
        fs::write(www.join(dir).join("index.html"), "site").unwrap();
    }
    fs::write(www.join("file"), "data").unwrap();
    std::os::unix::fs::symlink(root.join("other"), www.join("link")).unwrap();
    std::os::unix::fs::symlink(root.join("missing"), www.join("dangling")).unwrap();
    let state = |name: &str| {
        let meta = fs::symlink_metadata(www.join(name)).unwrap();
        (meta.uid(), meta.gid(), meta.mode(), meta.len())
    };
    let names = ["html", "sites", "file", "link", "dangling"];
    let before: Vec<_> = names.iter().map(|name| state(name)).collect();
    let html = site.call(
        "host.user.create",
        "panel",
        json!({ "name": "html", "home": { "root": "www", "name": "html" } }),
    );
    let detail = refused(&html, "host.error.policy");
    assert!(detail.contains("reserved"), "{detail}");
    for name in &names[1..] {
        let answer = site.call(
            "host.user.create",
            "panel",
            json!({ "name": name, "home": { "root": "www", "name": name } }),
        );
        let detail = refused(&answer, "host.error.policy");
        assert!(detail.contains("exists"), "{name}: {detail}");
        let checked = site.call("host.user.check", "panel", json!({ "name": name }));
        assert_eq!(checked["data"]["homes"][0]["free"], false, "{checked}");
        assert_eq!(checked["data"]["available"], false, "{checked}");
    }
    let renamed = site.call(
        "host.user.create",
        "panel",
        json!({ "name": "alice", "home": { "root": "www", "name": "keel-panel-alice" } }),
    );
    refused(&renamed, "host.error.policy");
    assert!(site.calls().is_empty(), "{:?}", site.calls());
    let after: Vec<_> = names.iter().map(|name| state(name)).collect();
    assert_eq!(before, after);
    for dir in ["html", "sites"] {
        assert_eq!(
            fs::read_to_string(www.join(dir).join("index.html")).unwrap(),
            "site"
        );
    }
    assert_eq!(fs::read_to_string(www.join("file")).unwrap(), "data");
    assert_eq!(fs::read_link(www.join("link")).unwrap(), root.join("other"));
    assert_eq!(
        fs::read_to_string(root.join("other/secret")).unwrap(),
        "theirs"
    );
    assert!(!root.join("missing").exists());
    assert!(!www.join("keel-panel-alice").exists());
}

#[test]
fn a_bare_create_rolls_back_a_failed_groupadd_and_answers_an_account_that_is_already_there() {
    let ids = ids();
    let mut site = Site::start_bare("bare-create", &ids);
    let www = site.www();
    let request =
        json!({ "name": "alice", "shell": "/bin/sh", "home": { "root": "www", "name": "alice" } });
    site.fail_next("groupadd");
    let failed = site.call("host.user.create", "panel", request.clone());
    assert!(refused(&failed, "host.error.exec_failed").contains("cannot lock"));
    assert!(!www.join("alice").exists());
    assert!(!site.passwd().contains("alice:"));
    assert!(!site.group().contains("alice:"));
    assert_eq!(site.calls(), [format!("groupadd --gid {} alice", ids.gid)]);
    fs::create_dir(www.join("alice")).unwrap();
    let home = www.join("alice").display().to_string();
    site.add_accounts(&[("alice", ids.uid, ids.gid, &home)]);
    let calls = site.calls().len();
    let again = site.call("host.user.create", "panel", request);
    assert_eq!(
        again["data"],
        json!({ "name": "alice", "uid": ids.uid, "gid": ids.gid, "home": home, "shell": "/bin/sh", "created": false }),
        "{again}"
    );
    assert_eq!(site.calls().len(), calls);

    let ours = site.call("host.user.check", "panel", json!({ "name": "alice" }));
    assert_eq!(
        ours["data"],
        json!({ "name": "alice", "valid": true, "reserved": false, "account": "ours", "homes": [{ "root": "www", "path": home, "free": false }], "available": true })
    );
    let free = site.call("host.user.check", "panel", json!({ "name": "bob" }));
    assert_eq!(free["data"]["account"], "free", "{free}");
    assert_eq!(free["data"]["homes"][0]["free"], true, "{free}");
    assert_eq!(free["data"]["available"], true, "{free}");
    let reserved = site.call("host.user.check", "panel", json!({ "name": "root" }));
    assert_eq!(
        reserved["data"],
        json!({ "name": "root", "valid": true, "reserved": true, "account": null, "homes": [], "available": false })
    );
    let invalid = site.call("host.user.check", "panel", json!({ "name": "../x" }));
    assert_eq!(invalid["data"]["valid"], false, "{invalid}");
    assert_eq!(site.calls().len(), calls);

    let policy = site.call("host.policy.get", "panel", json!({}));
    assert_eq!(
        policy["data"],
        json!({ "names": "bare", "user_prefix": "hp_", "uid_range": { "from": ids.from, "to": ids.to }, "home_roots": ["www"] })
    );
    let dns = site.call("host.policy.get", "dns", json!({}));
    assert_eq!(dns["data"]["names"], "strict", "{dns}");
    assert_eq!(dns["data"]["user_prefix"], Value::Null, "{dns}");
}

#[test]
fn a_home_group_is_refused_unknown_inside_the_range_or_listing_the_account_before_anything_is_made()
{
    let ids = ids();
    let mut site = Site::start_bare_with("bare-group-refused", &ids, ", home_group: web");
    let www = site.www();
    let request = json!({ "name": "alice", "home": { "root": "www", "name": "alice" } });
    let cases = [
        (String::new(), "is not a group of this host"),
        (format!("web:x:{}:\n", ids.to), "inside the uid_range"),
        (format!("web:x:{}:sam,alice\n", ids.outside), "lists alice"),
    ];
    for (lines, reason) in cases {
        site.set_group(&lines);
        let answer = site.call("host.user.create", "panel", request.clone());
        let detail = refused(&answer, "host.error.policy");
        assert!(detail.contains(reason), "{reason}: {detail}");
        assert!(!www.join("alice").exists(), "{reason}");
        assert!(!site.passwd().contains("alice:"), "{reason}");
        assert!(site.calls().is_empty(), "{reason}: {:?}", site.calls());
    }
}

const WEB_GID: u32 = 3_999_999_500;

#[test]
fn a_bare_home_is_given_to_its_account_and_the_home_group_or_removed_with_the_group_made_for_it() {
    let ids = ids();
    let mut site = Site::start_bare_with("bare-settle", &ids, ", home_group: web");
    site.set_group(&format!("web:x:{WEB_GID}:\n"));
    let home = site.www().join("alice");
    let answer = site.call(
        "host.user.create",
        "panel",
        json!({ "name": "alice", "home": { "root": "www", "name": "alice" } }),
    );
    let groupadd = format!("groupadd --gid {} alice", ids.gid);
    if own_uid() == 0 {
        assert_eq!(answer["data"]["created"], true, "{answer}");
        let meta = fs::symlink_metadata(&home).unwrap();
        assert_eq!(
            (meta.uid(), meta.gid(), meta.mode() & 0o7777),
            (ids.uid, WEB_GID, 0o710)
        );
        assert_eq!(
            site.calls(),
            [
                groupadd,
                format!(
                    "useradd --uid {} --gid {} --shell /usr/sbin/nologin --home-dir {} --no-create-home alice",
                    ids.uid,
                    ids.gid,
                    home.display()
                )
            ]
        );
    } else {
        refused(&answer, "host.error.io");
        assert!(!home.exists());
        assert!(!site.passwd().contains("alice:"));
        assert!(!site.group().contains("alice:"));
        assert_eq!(site.calls(), [groupadd, "groupdel alice".to_owned()]);
    }
    assert!(site.group().contains(&format!("\nweb:x:{WEB_GID}:\n")));
}

#[test]
fn a_reserved_name_stops_a_new_account_while_an_account_of_the_range_stays_managed() {
    let ids = ids();
    let mut site = Site::start_bare("bare-reserved", &ids);
    site.add_accounts(&[
        ("nginx", ids.to, ids.to, "/nonexistent"),
        ("keel-x", ids.to - 1, ids.to - 1, "/nonexistent"),
        ("mx_box", ids.to - 2, ids.to - 2, "/nonexistent"),
    ]);
    for (name, reason) in [
        ("html", "an account of the system"),
        ("memcached", "an account of the system"),
        ("acme", "reserved by the policy"),
    ] {
        let detail = refused(
            &site.call(
                "host.user.create",
                "panel",
                json!({ "name": name, "home": { "root": "www", "name": name } }),
            ),
            "host.error.policy",
        );
        assert!(detail.contains(reason), "{name}: {detail}");
        let checked = site.call("host.user.check", "panel", json!({ "name": name }));
        assert_eq!(checked["data"]["reserved"], true, "{checked}");
    }
    assert!(site.calls().is_empty(), "{:?}", site.calls());
    let listed = site.call("host.user.list", "panel", json!({}));
    let names: Vec<&str> = listed["data"]["users"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| user["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["nginx"], "{listed}");
    let checked = site.call("host.user.check", "panel", json!({ "name": "nginx" }));
    assert_eq!(checked["data"]["reserved"], true, "{checked}");
    assert_eq!(checked["data"]["available"], false, "{checked}");
    for name in ["keel-x", "mx_box"] {
        for op in ["host.user.get", "host.user.delete"] {
            let detail = refused(
                &site.call(op, "panel", json!({ "name": name })),
                "host.error.policy",
            );
            assert!(detail.contains("reserved"), "{op} {name}: {detail}");
        }
    }
    let got = site.call("host.user.get", "panel", json!({ "name": "nginx" }));
    assert_eq!(got["data"]["uid"], ids.to, "{got}");
    let locked = site.call(
        "host.user.modify",
        "panel",
        json!({ "name": "nginx", "locked": true }),
    );
    assert_eq!(locked["data"]["locked"], true, "{locked}");
    let removed = site.call("host.user.delete", "panel", json!({ "name": "nginx" }));
    assert_eq!(removed["data"], json!({ "removed": true }), "{removed}");
    assert_eq!(
        site.calls(),
        [
            "usermod --lock --expiredate 1 nginx",
            "usermod --lock --expiredate 1 nginx",
            "userdel nginx",
            "groupdel nginx"
        ]
    );
}

#[test]
fn a_delete_locks_the_account_and_drops_its_crontab_first_and_stops_when_the_lock_fails() {
    let ids = ids();
    let mut site = Site::start_bare("bare-lock", &ids);
    let spool = site.root().join("spool");
    for name in ["hana", "ivan"] {
        fs::write(spool.join(name), "* * * * * true\n").unwrap();
    }
    site.add_accounts(&[("hana", ids.to, ids.to, "/nonexistent")]);
    site.fail_next("usermod");
    let failed = site.call("host.user.delete", "panel", json!({ "name": "hana" }));
    assert!(refused(&failed, "host.error.exec_failed").contains("cannot lock"));
    assert!(site.passwd().contains("hana:"));
    assert!(spool.join("hana").exists());
    assert_eq!(site.calls(), ["usermod --lock --expiredate 1 hana"]);
    let removed = site.call("host.user.delete", "panel", json!({ "name": "hana" }));
    assert_eq!(removed["data"], json!({ "removed": true }), "{removed}");
    assert!(!spool.join("hana").exists());
    assert!(spool.join("ivan").exists());
    assert_eq!(
        site.calls()[1..],
        [
            "usermod --lock --expiredate 1 hana",
            "userdel hana",
            "groupdel hana"
        ]
    );
}

#[test]
fn a_live_home_is_never_removed_by_a_file_operation_and_its_account_runs_cron_jobs() {
    let ids = ids();
    let mut site = Site::start_bare("bare-live", &ids);
    let www = site.www();
    for dir in ["jack/site", "keel-panel-old/site", "keel-panel-gone/site"] {
        fs::create_dir_all(www.join(dir)).unwrap();
    }
    site.add_accounts(&[
        (
            "jack",
            ids.to,
            ids.to,
            &www.join("jack").display().to_string(),
        ),
        (
            "hp_old",
            ids.to - 1,
            ids.to - 1,
            &www.join("keel-panel-old").display().to_string(),
        ),
    ]);
    for name in ["jack", "keel-panel-old"] {
        let detail = refused(
            &site.call(
                "host.fs.remove",
                "panel",
                json!({ "dest": { "root": "www", "name": name }, "recursive": true }),
            ),
            "host.error.policy",
        );
        assert!(detail.contains("host.user.delete"), "{name}: {detail}");
        assert!(www.join(name).join("site").is_dir(), "{name}");
    }
    let removed = site.call(
        "host.fs.remove",
        "panel",
        json!({ "dest": { "root": "www", "name": "keel-panel-gone" }, "recursive": true }),
    );
    assert_eq!(removed["data"], json!({ "removed": true }), "{removed}");
    assert!(!www.join("keel-panel-gone").exists());
    let written = site.call(
        "host.cron.write",
        "panel",
        json!({ "name": "keel-panel-jack", "jobs": [{ "schedule": "@daily", "user": "jack", "exec": "certbot" }] }),
    );
    assert_eq!(written["data"]["changed"], true, "{written}");
    let drop_in = fs::read_to_string(site.root().join("cron/keel-panel-jack")).unwrap();
    assert!(drop_in.starts_with("@daily jack "), "{drop_in}");
}

#[test]
fn a_bare_delete_leaves_a_home_its_account_does_not_own_or_that_lies_in_a_root_others_write() {
    let ids = ids();
    let mut site = Site::start_bare("bare-delete", &ids);
    let www = site.www();
    fs::create_dir(www.join("dave")).unwrap();
    fs::write(www.join("dave/kept"), "x").unwrap();
    site.add_accounts(&[
        (
            "dave",
            ids.to,
            ids.to,
            &www.join("dave").display().to_string(),
        ),
        ("erin", ids.to - 1, ids.to - 1, "/nonexistent"),
        (
            "fred",
            ids.to - 2,
            ids.to - 2,
            &www.join("fred").display().to_string(),
        ),
    ]);
    fs::create_dir(www.join("fred")).unwrap();
    for name in ["dave", "erin"] {
        let removed = site.call(
            "host.user.delete",
            "panel",
            json!({ "name": name, "remove_home": true }),
        );
        assert_eq!(
            removed["data"],
            json!({ "removed": true, "home_removed": false }),
            "{removed}"
        );
        assert!(!site.passwd().contains(&format!("{name}:")));
    }
    assert_eq!(
        site.calls(),
        [
            "usermod --lock --expiredate 1 dave",
            "userdel dave",
            "groupdel dave",
            "usermod --lock --expiredate 1 erin",
            "userdel erin",
            "groupdel erin"
        ]
    );
    assert_eq!(fs::read_to_string(www.join("dave/kept")).unwrap(), "x");

    fs::set_permissions(&www, fs::Permissions::from_mode(0o777)).unwrap();
    let checked = site.call("host.user.check", "panel", json!({ "name": "zed" }));
    assert_eq!(checked["data"]["homes"][0]["free"], false, "{checked}");
    assert_eq!(checked["data"]["available"], false, "{checked}");
    let removed = site.call(
        "host.user.delete",
        "panel",
        json!({ "name": "fred", "remove_home": true }),
    );
    assert_eq!(
        removed["data"],
        json!({ "removed": true, "home_removed": false }),
        "{removed}"
    );
    assert!(!site.passwd().contains("fred:"));
    assert!(www.join("fred").is_dir());
    assert_eq!(site.calls().last().unwrap(), "groupdel fred");
    fs::set_permissions(&www, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn an_old_home_and_the_home_of_a_bare_account_stay_reachable_by_the_file_operations() {
    let ids = ids();
    let mut site = Site::start_bare("bare-files", &ids);
    let www = site.www();
    for dir in ["keel-panel-old/site", "frank", "gina", "html"] {
        fs::create_dir_all(www.join(dir)).unwrap();
    }
    site.add_accounts(&[
        (
            "hp_old",
            ids.to,
            ids.to,
            &www.join("keel-panel-old").display().to_string(),
        ),
        (
            "frank",
            ids.to - 1,
            ids.to - 1,
            &www.join("frank").display().to_string(),
        ),
        ("gina", ids.to - 2, ids.to - 2, "/home/gina"),
    ]);
    let listed = site.call("host.fs.list", "panel", json!({ "root": "www" }));
    let names: Vec<&str> = listed["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["frank", "keel-panel-old"], "{listed}");
    for name in ["frank", "keel-panel-old"] {
        let made = site.call(
            "host.fs.mkdir",
            "panel",
            json!({ "dest": { "root": "www", "name": name } }),
        );
        assert_eq!(made["data"], json!({ "created": false }), "{name}: {made}");
    }
    for name in ["gina", "html", "kp_x", "../x"] {
        refused(
            &site.call(
                "host.fs.mkdir",
                "panel",
                json!({ "dest": { "root": "www", "name": name } }),
            ),
            "host.error.policy",
        );
    }
    let home = site.call(
        "host.home.list",
        "panel",
        json!({ "user": "hp_old", "path": "site" }),
    );
    assert_eq!(home["data"]["entries"], json!([]), "{home}");
    let written = site.call(
        "host.fs.write",
        "panel",
        json!({ "dest": { "root": "accounts", "name": "frank" }, "content": "x\n" }),
    );
    assert_eq!(written["data"]["changed"], true, "{written}");
    refused(
        &site.call(
            "host.fs.write",
            "panel",
            json!({ "dest": { "root": "accounts", "name": "root" }, "content": "x\n" }),
        ),
        "host.error.policy",
    );
}
