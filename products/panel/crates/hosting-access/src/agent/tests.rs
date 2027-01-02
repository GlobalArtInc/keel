use std::cell::RefCell;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use tempfile::TempDir;

use super::key::tests::ed25519;
use super::ops::Server;
use super::*;
use crate::PRODUCT;
use crate::rules::{CLIENTS, DROP_IN, SHELL, TEXT};

const LAPTOP: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z1";
const OFFICE: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z2";
const ALICE: u32 = 100_001;
const BOB: u32 = 100_002;
const NEWS: u32 = 100_003;
const KEYS: &str = "var/lib/keel-access/keys";
const ROOTS: &str = "var/lib/keel-access/roots";
const MOUNTS: &str = "proc/1/mountinfo";
const AT_LOGIND: &str = "run/systemd/users";
const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\n";
const GPASSWD: &str = r#"echo "gpasswd $*" >>"$here/log"
grep -q "^$3:" "$here/etc/group" || exit 1
awk -F: -v OFS=: -v how="$1" -v name="$2" -v group="$3" '
  $1 == group {
    count = split($4, members, ","); list = ""
    for (i = 1; i <= count; i++) if (members[i] != name) list = list (list == "" ? "" : ",") members[i]
    if (how == "-a") list = list (list == "" ? "" : ",") name
    $4 = list
  } { print }' "$here/etc/group" >"$here/etc/group.new"
mv "$here/etc/group.new" "$here/etc/group"
"#;
const NSENTER: &str = r#"[ "$1 $2" = "--mount=/proc/1/ns/mnt --" ] || exit 1
shift 2
echo "$1 with $(cat "$here"/var/lib/keel-access/keys/* 2>/dev/null | grep -c restrict) keys" >>"$here/log"
[ ! -e "$here/held" ] || exit 32
if [ "$1" = mount ]; then
  [ "$2 $3 $4 $5" = "--bind -o nosuid,nodev --" ] || exit 1
  rmdir "$7" && ln -s "$6" "$7"
  echo "36 25 8:1 /www $7 rw,nosuid,nodev,relatime shared:1 - ext4 /dev/sda1 rw" >>"$here/proc/1/mountinfo"
else
  [ "$1 $2 $3" = "umount --lazy --" ] || exit 1
  rm "$4" && mkdir -m 0755 "$4"
  grep -vF " $4 " "$here/proc/1/mountinfo" >"$here/mounts.new"
  mv "$here/mounts.new" "$here/proc/1/mountinfo"
fi
"#;
const SYSTEMCTL: &str = r#"case "$*" in
  *NeedDaemonReload*) cat "$here/reload" 2>/dev/null || echo yes ;;
  daemon-reload) echo daemon-reload >>"$here/log" ;;
  *ssh.socket*) echo ActiveState=inactive ;;
esac
"#;
const SSHD: &str = r#"[ ! -e "$here/broken" ] || { echo "Bad configuration option" >&2; exit 255; }
user=${3#user=} user=${user%%,*}
holds() { grep -Eq "^$1:.*[:,]$user(,|\$)" "$here/etc/group" && echo 1 || echo 0; }
cat "$here/before" 2>/dev/null
awk -v shell="$(holds keel-panel-shell)" -v client="$(holds keel-panel-clients)" '
  $1 == "Match" { met = $2 == "all" || ($3 == "keel-panel-shell" && shell) || ($3 == "keel-panel-clients" && client); next }
  met && !seen[$1]++ { key = tolower($1); sub(/^ *[^ ]+ /, ""); print key " " $0 }
' "$here/etc/ssh/sshd_config.d/keel-panel-access.conf" | {
  if [ -e "$here/before" ]; then grep -v "^$(cut -d" " -f1 "$here/before") "; else cat; fi
}
echo "hostkey /etc/ssh/ssh_host_ed25519_key"
"#;
const SUDO: &str = r#"[ "$4" = ivan ] && { printf 'User ivan may run the following commands on here:\n    (ALL) ALL\n'; exit; }
echo "User $4 is not allowed to run sudo on here."
"#;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Room {
    base: TempDir,
    server: Server,
    policy: RefCell<Value>,
    group: u32,
    _alone: MutexGuard<'static, ()>,
}

impl AgentScope for Room {
    fn product(&self) -> &str {
        PRODUCT
    }

    fn policy(&self) -> &Value {
        Box::leak(Box::new(self.policy.borrow().clone()))
    }

    fn resolve(&self, _: &str, _: &str) -> Result<PathBuf, AgentOpError> {
        Err(AgentOpError::new(ERROR_POLICY, "there are no roots"))
    }

    fn caller_uid(&self) -> u32 {
        990
    }

    fn system_root(&self) -> &Path {
        self.base.path()
    }

    fn account(&self, name: &str) -> Result<AgentAccount, AgentOpError> {
        let users = self.read("etc/passwd");
        let mut users = users
            .lines()
            .map(|line| line.split(':').collect::<Vec<_>>());
        let Some(user) = users.find(|user| user[0] == name) else {
            return Err(AgentOpError::new(ERROR_NOT_FOUND, "it is not there"));
        };
        let (uid, home) = (user[2].parse().unwrap(), PathBuf::from(user[5]));
        match home.starts_with(self.path("var/www")) {
            true => Ok(AgentAccount::new(name, uid, home)),
            false => Err(AgentOpError::new(
                ERROR_POLICY,
                format!("{name} lives elsewhere"),
            )),
        }
    }

    fn has_account(&self, name: &str) -> Result<bool, AgentOpError> {
        Ok(name == "astray")
    }
}

impl AgentSelf for Room {
    fn scope(&self) -> &dyn AgentScope {
        self
    }

    fn call(&self, _: &str, _: Value) -> Result<Value, AgentOpError> {
        Err(AgentOpError::new(ERROR_POLICY, "the duty calls nothing"))
    }

    fn uptime(&self) -> Duration {
        Duration::ZERO
    }

    fn stopping(&self) -> bool {
        false
    }
}

impl Room {
    fn new() -> Self {
        let alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let base = tempfile::tempdir().unwrap();
        let root = base.path().to_owned();
        let killed = move |process: &Path, number: i32| -> io::Result<()> {
            let keys = fs::read_dir(root.join(KEYS))?.map(|file| fs::read_to_string(file?.path()));
            let keys: io::Result<Vec<String>> = keys.collect();
            let keys = keys?.concat().matches("restrict").count();
            let log = fs::read_to_string(root.join("log")).unwrap_or_default();
            fs::write(
                root.join("log"),
                format!("{log}kill {number} with {keys} keys\n"),
            )?;
            if root.join("slow").exists() {
                thread::sleep(Duration::from_millis(100));
            }
            match root.join("stubborn").exists() {
                true => Ok(()),
                false => fs::remove_dir_all(process),
            }
        };
        let own = fs::metadata(base.path()).unwrap().gid();
        let room = Self {
            server: Server::at(base.path(), killed),
            policy: RefCell::new(json!({ "shell": "allow" })),
            group: if own == 0 { ALICE } else { own },
            base,
            _alone: alone,
        };
        for folder in [
            KEYS,
            ROOTS,
            "proc/1",
            "proc/self",
            "run/sshd",
            AT_LOGIND,
            "etc/systemd/system",
            "var/lib/systemd/linger",
        ] {
            fs::create_dir_all(room.path(folder)).unwrap();
        }
        symlink("/", room.path("proc/1/root")).unwrap();
        symlink("../1/mountinfo", room.path("proc/self/mountinfo")).unwrap();
        for (name, script) in [
            ("gpasswd", GPASSWD),
            ("nsenter", NSENTER),
            ("umount", "exit 1"),
            ("systemctl", SYSTEMCTL),
            ("loginctl", "echo \"loginctl $*\" >>\"$here/log\""),
            ("sshd", SSHD),
            ("ss", "cat \"$here/listens\""),
            ("sudo", SUDO),
        ] {
            let path = format!("usr/bin/{name}");
            room.put(&path, &(HERE.to_owned() + script));
            fs::set_permissions(room.path(&path), Permissions::from_mode(0o755)).unwrap();
        }
        room.put(DROP_IN, TEXT);
        room.put(
            MOUNTS,
            "25 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n",
        );
        room.put("etc/passwd", "root:x:0:0::/root:/bin/bash\n");
        room.put(
            "etc/group",
            &format!("root:x:0:\nsudo:x:27:anna\n{CLIENTS}:x:990:alice,bob\n{SHELL}:x:991:\n"),
        );
        room.put(
            "listens",
            "LISTEN 0 128 0.0.0.0:2222 0.0.0.0:* users:((\"sshd\",pid=77,fd=3))\nLISTEN 0 128 0.0.0.0:80 0.0.0.0:* users:((\"nginx\",pid=78,fd=3))\n",
        );
        room.put("etc/ssh/ssh_host_ed25519_key.pub", &ed25519(9));
        room.live("alice", ALICE);
        room.live("bob", BOB);
        room
    }

    fn path(&self, path: &str) -> PathBuf {
        self.base.path().join(path.trim_start_matches('/'))
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap_or_default()
    }

    fn has(&self, path: &str) -> bool {
        self.path(path).symlink_metadata().is_ok()
    }

    fn live(&self, name: &str, uid: u32) {
        let home = self.path("var/www").join(name);
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("index.html"), name).unwrap();
        let line = format!(
            "{name}:x:{uid}:{}::{}:/bin/bash\n",
            self.group,
            home.display()
        );
        self.put("etc/passwd", &(self.read("etc/passwd") + &line));
    }

    fn goes(&self, name: &str) {
        let users = self.read("etc/passwd");
        let users = users
            .lines()
            .filter(|line| !line.starts_with(&format!("{name}:")));
        let users: String = users.map(|line| format!("{line}\n")).collect();
        self.put("etc/passwd", &users);
    }

    fn runs(&self, number: u32, program: &str, uid: u32, group: &str, title: &str) {
        let folder = format!("proc/{number}");
        let status = format!(
            "Name:\t{program}\nState:\tS (sleeping)\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nThreads:\t1\n"
        );
        self.put(&format!("{folder}/status"), &status);
        let stat = format!("{number} ({program}) S 1{} 4242 0\n", " 0".repeat(17));
        self.put(&format!("{folder}/stat"), &stat);
        self.put(&format!("{folder}/cgroup"), &format!("0::{group}\n"));
        self.put(&format!("{folder}/cmdline"), &format!("{title}\0\0"));
    }

    fn has_sessions_of_alice(&self) {
        let service = "/system.slice/ssh.service";
        self.runs(10, "sshd", 0, service, "sshd: /usr/sbin/sshd -D [listener]");
        self.runs(11, "sshd", 0, service, "sshd: alice [priv]");
        self.runs(12, "sshd", ALICE, service, "sshd: alice@internal-sftp");
        self.runs(13, "sshd-session", 0, service, "sshd-session: alice [priv]");
        self.runs(14, "sleep", ALICE, service, "sleep\x001000");
        self.runs(
            15,
            "sleep",
            ALICE,
            "/user.slice/user-100001.slice/session-3.scope",
            "",
        );
        self.runs(
            20,
            "php-fpm8.4",
            ALICE,
            "/system.slice/php8.4-fpm.service",
            "",
        );
        self.runs(
            21,
            "sh",
            ALICE,
            "/keel.slice/keel-panel-100001.slice/a.service",
            "",
        );
        self.runs(22, "sshd", BOB, service, "sshd: bob@internal-sftp");
        self.runs(23, "sshd", 0, service, "sshd: bob [priv]");
        self.runs(24, "sshd", 0, service, "sshd: root@pts/0");
    }

    fn left(&self) -> Vec<u32> {
        let left = fs::read_dir(self.path("proc")).unwrap();
        let left = left.filter_map(|entry| entry.unwrap().file_name().to_str()?.parse().ok());
        let mut left: Vec<u32> = left.filter(|number| *number > 1).collect();
        left.sort_unstable();
        left
    }

    fn log(&self) -> Vec<String> {
        let log = self.read("log");
        self.put("log", "");
        log.lines().map(str::to_owned).collect()
    }

    fn call(&self, name: &str, args: Value) -> Result<Value, AgentOpError> {
        let ops = self.server.ops();
        let op = ops.iter().find(|op| op.name() == name).unwrap();
        op.run(self, args)
    }

    fn give(
        &self,
        name: &str,
        over: Option<&str>,
        shell: bool,
        keys: &[(&str, &str)],
    ) -> Result<String, AgentOpError> {
        let keys = keys.iter().map(|(id, key)| json!({ "id": id, "key": key }));
        let keys: Vec<Value> = keys.collect();
        let args =
            json!({ "account": name, "over": over, "closed": false, "shell": shell, "keys": keys });
        let put = self.call("hosting.access.put", args)?;
        Ok(put["fingerprint"].as_str().unwrap_or_default().to_owned())
    }

    fn close(&self, name: &str, shell: bool) -> Result<Value, AgentOpError> {
        let args = json!({ "account": name, "over": "any", "closed": true, "shell": shell, "keys": [{ "id": LAPTOP, "key": "no key" }] });
        self.call("hosting.access.put", args)
    }

    fn seen(&self, name: &str) -> Value {
        let page = self.call("hosting.access.look", json!({})).unwrap();
        let accounts = page["accounts"].as_array().unwrap();
        let seen = accounts.iter().find(|seen| seen["account"] == name);
        seen.cloned().unwrap_or_default()
    }

    fn tend(&self) -> Vec<String> {
        self.server.tend(self);
        let page = self.call("hosting.access.look", json!({})).unwrap();
        let problems = page["round"]["problems"].as_array().unwrap().iter();
        problems
            .map(|problem| problem.as_str().unwrap().to_owned())
            .collect()
    }

    fn is_tended(&self) {
        assert_eq!(self.tend(), Vec::<String>::new());
    }

    fn keys_of(&self, name: &str) -> String {
        self.read(&format!("{KEYS}/{name}"))
    }

    fn root_of(&self, name: &str) -> PathBuf {
        let home = self.path("var/www").join(name);
        let root = self.path(ROOTS).join(name);
        root.join(home.strip_prefix("/").unwrap())
    }

    fn members(&self, group: &str) -> String {
        let groups = self.read("etc/group");
        let mut lines = groups.lines();
        let line = lines.find(|line| line.starts_with(&format!("{group}:")));
        line.unwrap().rsplit(':').next().unwrap().to_owned()
    }

    fn limit(&self) -> String {
        self.read(&format!(
            "etc/systemd/system/user-{ALICE}.slice.d/keel.conf"
        ))
    }

    fn is_closed(&self, name: &str) -> bool {
        !self.has(&format!("{KEYS}/{name}"))
            && !self.has(&format!("{ROOTS}/{name}"))
            && !self.read(MOUNTS).contains(&format!("/roots/{name}/"))
            && !self.members(SHELL).contains(name)
            && self.limit().is_empty()
    }

    fn reboots(&self) {
        let home = self.root_of("alice");
        fs::remove_file(&home).unwrap();
        fs::create_dir(&home).unwrap();
        self.put(MOUNTS, "");
    }
}

fn line(options: &str, key: u8, id: &str) -> String {
    format!("{options} {} keel:{id}\n", ed25519(key))
}

fn head(uid: u32, opens: &str, sessions: &str) -> String {
    format!("# keel access 1 uid={uid} opens={opens} sessions={sessions}\n")
}

#[test]
fn a_key_goes_in_last_and_one_more_ends_no_session() {
    let room = Room::new();
    room.has_sessions_of_alice();
    let before = room.left();
    let (laptop, office) = (ed25519(1) + " alice at home", ed25519(2));
    let first = room
        .give("alice", None, false, &[(LAPTOP, &laptop)])
        .unwrap();
    assert_eq!(room.log(), ["mount with 0 keys"]);
    let kept = head(ALICE, "files", "kept") + &line("restrict", 1, LAPTOP);
    assert_eq!(room.keys_of("alice"), kept);
    let meta = fs::metadata(room.path(KEYS).join("alice")).unwrap();
    assert_eq!((meta.mode() & 0o7777, meta.gid()), (0o640, room.group));
    assert_eq!(
        fs::read_to_string(room.root_of("alice").join("index.html")).unwrap(),
        "alice"
    );
    let above = room.root_of("alice").parent().unwrap().to_owned();
    assert_eq!(fs::metadata(above).unwrap().mode() & 0o7777, 0o755);

    let both = [(LAPTOP, laptop.as_str()), (OFFICE, office.as_str())];
    let second = room.give("alice", Some(&first), false, &both).unwrap();
    assert_ne!(second, first);
    assert_eq!(room.keys_of("alice"), kept + &line("restrict", 2, OFFICE));
    assert!(room.log().is_empty());
    assert_eq!(room.left(), before);
    let seen = room.seen("alice");
    assert_eq!(seen["fingerprint"], second.as_str());
    assert_eq!(
        (&seen["mounted"], &seen["ending"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(seen["keys"][1]["id"], OFFICE);
    assert!(
        seen["keys"][1]["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("SHA256:")
    );
}

#[test]
fn a_key_that_goes_is_out_of_the_file_before_every_session_ends() {
    let room = Room::new();
    let (laptop, office) = (ed25519(1), ed25519(2));
    let both = [(LAPTOP, laptop.as_str()), (OFFICE, office.as_str())];
    let first = room.give("alice", None, false, &both).unwrap();
    room.log();
    room.has_sessions_of_alice();
    room.put("broken", "");
    let second = room.give("alice", Some(&first), false, &both[1..]).unwrap();
    let mut log = room.log();
    log.sort();
    let ended = [11, 12, 13, 14, 15].map(|number| format!("kill {number} with 1 keys"));
    assert_eq!(log, ended);
    assert_eq!(room.left(), [10, 20, 21, 22, 23, 24]);
    let kept = head(ALICE, "files", "kept") + &line("restrict", 2, OFFICE);
    assert_eq!(room.keys_of("alice"), kept);

    room.has_sessions_of_alice();
    room.put("stubborn", "");
    fs::remove_file(room.path("broken")).unwrap();
    let refused = room
        .give("alice", Some(&second), false, &both[..1])
        .unwrap_err();
    assert!(refused.detail().contains("do not end"), "{refused:?}");
    assert_eq!(room.keys_of("alice"), head(ALICE, "files", "ending"));
    assert_eq!(room.seen("alice")["ending"], true);
    assert_eq!(room.seen("alice")["fingerprint"], json!(null));
    fs::remove_file(room.path("stubborn")).unwrap();
    room.is_tended();
    assert!(room.is_closed("alice"));
    assert_eq!(room.left(), [10, 20, 21, 22, 23, 24]);
    room.give("alice", None, false, &both[..1]).unwrap();
    assert_eq!(room.seen("alice")["mounted"], true);
}

#[test]
fn a_closed_account_keeps_nothing_whatever_lay_there() {
    let laptop = ed25519(1);
    for shell in [false, true] {
        let room = Room::new();
        room.give("alice", None, shell, &[(LAPTOP, &laptop)])
            .unwrap();
        room.give("bob", None, false, &[(LAPTOP, &laptop)]).unwrap();
        room.log();
        room.has_sessions_of_alice();
        room.put("var/lib/systemd/linger/alice", "");
        room.put(&format!("{AT_LOGIND}/{ALICE}"), "");
        room.put("broken", "");
        room.put("slow", "");
        let closed = room.close("alice", false).unwrap();
        assert_eq!(closed["fingerprint"], json!(null));
        assert!(room.is_closed("alice"));
        assert!(!room.has("var/lib/systemd/linger/alice"));
        assert_eq!(room.left(), [10, 20, 21, 22, 23, 24]);
        let log = room.log();
        assert_eq!(log[0], format!("loginctl terminate-user {ALICE}"));
        let first = log.iter().position(|line| line.starts_with("umount"));
        let last = log.iter().rposition(|line| line.starts_with("kill"));
        assert!(shell || last < first, "{log:?}");
        assert!(room.seen("bob")["mounted"] == true);
        room.close("alice", false).unwrap();
        assert_eq!(room.read("var/www/alice/index.html"), "alice");
    }
    let room = Room::new();
    let foreign = room.path(KEYS).join("alice");
    fs::write(&foreign, &laptop).unwrap();
    room.close("alice", false).unwrap();
    assert!(!foreign.exists());
    room.close("news", false).unwrap_err();
}

#[test]
fn a_shell_has_limits_and_no_root_and_goes_with_its_sessions() {
    let room = Room::new();
    let laptop = ed25519(1);
    let keys = [(LAPTOP, laptop.as_str())];
    let files = room.give("alice", None, false, &keys).unwrap();
    room.log();
    room.has_sessions_of_alice();
    let shell = room.give("alice", Some(&files), true, &keys).unwrap();
    let kept = head(ALICE, "shell", "kept") + &line("restrict,pty", 1, LAPTOP);
    assert_eq!(room.keys_of("alice"), kept);
    assert_eq!(room.limit(), "[Slice]\nMemoryMax=1024M\nTasksMax=100\n");
    assert_eq!(room.members(SHELL), "alice");
    assert!(!room.has(&format!("{ROOTS}/alice")));
    let log = room.log();
    assert_eq!(
        log[5..],
        [
            "umount with 0 keys",
            "daemon-reload",
            "gpasswd -a alice keel-panel-shell"
        ]
    );
    assert_eq!(room.seen("alice")["inShellGroup"], true);

    room.has_sessions_of_alice();
    room.give("alice", Some(&shell), false, &keys).unwrap();
    assert!(room.limit().is_empty() && room.members(SHELL).is_empty());
    assert_eq!(room.left(), [10, 20, 21, 22, 23, 24]);
    assert_eq!(room.seen("alice")["mounted"], true);

    room.put(
        "etc/group",
        &room.read("etc/group").replace("991:", "991:bob"),
    );
    room.close("bob", true).unwrap();
    assert_eq!(room.members(SHELL), "bob");
    assert_eq!(room.seen("bob")["inShellGroup"], true);
    *room.policy.borrow_mut() = json!({ "shell": "refuse" });
    let refused = room.give("bob", None, true, &keys).unwrap_err();
    assert_eq!(refused.key(), ERROR_POLICY);
    room.close("bob", true).unwrap();
    assert_eq!(room.members(SHELL), "");
}

#[test]
fn what_the_agent_is_not_sure_about_lets_nobody_in() {
    type Case = (&'static str, &'static str, &'static str, fn(&Room));
    let cases: [Case; 14] = [
        ("root", ERROR_POLICY, "elsewhere", |_| {}),
        ("gone", ERROR_NOT_FOUND, "not there", |_| {}),
        ("alice", ERROR_IO, "has written", |room| {
            fs::write(room.path(KEYS).join("alice"), ed25519(3)).unwrap();
        }),
        ("alice", ERROR_IO, "somebody has changed it", |room| {
            let path = room.path(KEYS).join("alice");
            fs::write(&path, head(ALICE, "files", "kept") + &ed25519(3)).unwrap();
            fs::set_permissions(path, Permissions::from_mode(0o640)).unwrap();
        }),
        ("alice", ERROR_IO, "has written", |room| {
            fs::create_dir(room.path(KEYS).join("alice")).unwrap();
        }),
        ("alice", ERROR_IO, "root alone may change", |room| {
            let path = room.path(ROOTS).join("alice");
            fs::create_dir(&path).unwrap();
            fs::set_permissions(path, Permissions::from_mode(0o777)).unwrap();
        }),
        ("alice", ERROR_UNAVAILABLE, "not as the setup", |room| {
            room.put(DROP_IN, "Match all\n");
        }),
        ("alice", ERROR_UNAVAILABLE, "is not there", |room| {
            fs::remove_file(room.path(DROP_IN)).unwrap();
        }),
        ("alice", ERROR_UNAVAILABLE, "Bad configuration", |room| {
            room.put("broken", "");
        }),
        (
            "alice",
            ERROR_UNAVAILABLE,
            "say chrootdirectory none for",
            |room| {
                room.put("before", "chrootdirectory none\n");
            },
        ),
        ("alice", ERROR_IO, "nsenter ended with", |room| {
            room.put("held", "");
        }),
        ("news", ERROR_UNAVAILABLE, "the group", |room| {
            room.live("news", NEWS);
            room.put("etc/group", "root:x:0:\n");
        }),
        ("news", ERROR_POLICY, "of administrators", |room| {
            room.live("news", NEWS);
            room.put(
                "etc/group",
                &room.read("etc/group").replace("anna", "anna,news"),
            );
        }),
        ("ivan", ERROR_POLICY, "by sudo", |room| {
            room.live("ivan", NEWS)
        }),
    ];
    for (name, key, named, prepare) in cases {
        let room = Room::new();
        prepare(&room);
        let refused = room
            .give(name, None, false, &[(LAPTOP, &ed25519(1))])
            .unwrap_err();
        assert_eq!(refused.key(), key, "{refused:?}");
        assert!(refused.detail().contains(named), "{refused:?}");
        assert!(!room.keys_of(name).contains("restrict"), "{named}");
        assert_eq!(room.read("var/www/alice/index.html"), "alice");
    }
}

#[test]
fn keys_are_replaced_over_the_ones_the_panel_has_seen_and_nothing_of_a_secret_is_told() {
    let room = Room::new();
    let (laptop, office) = (ed25519(1), ed25519(2));
    let first = room
        .give("alice", None, false, &[(LAPTOP, &laptop)])
        .unwrap();
    for over in [None, Some("other")] {
        let refused = room
            .give("alice", over, false, &[(OFFICE, &office)])
            .unwrap_err();
        assert_eq!(refused.key(), ERROR_CONFLICT);
        assert!(!refused.detail().contains(&first), "{refused:?}");
    }
    let refused = room
        .give("bob", Some(&first), false, &[(LAPTOP, &laptop)])
        .unwrap_err();
    assert_eq!(refused.key(), ERROR_CONFLICT);
    let private = "-----BEGIN OPENSSH PRIVATE KEY-----\nhunter2";
    let twice = [(LAPTOP, laptop.as_str()), (OFFICE, laptop.as_str())];
    for (keys, why) in [(&[(OFFICE, private)][..], "private"), (&twice, "twice")] {
        let refused = room.give("alice", Some(&first), false, keys).unwrap_err();
        assert_eq!(refused.key(), ERROR_ARGS);
        assert!(refused.detail().contains(why), "{refused:?}");
        assert!(!refused.detail().contains("hunter2"), "{refused:?}");
    }
    assert_eq!(room.seen("alice")["fingerprint"], first.as_str());
}

#[test]
fn an_account_that_leaves_takes_its_access_along_with_and_without_the_class() {
    let room = Room::new();
    let leaving = room.server.leaving();
    assert_eq!((leaving.product(), leaving.class()), (PRODUCT, CLASS));
    let bare = leaving.left_without_section().unwrap();
    let laptop = ed25519(1);
    for is_bare in [false, true] {
        let leave = |account: &AgentAccount| match is_bare {
            true => bare(account),
            false => leaving.leave(&room, account),
        };
        for account in [
            AgentAccount::new("alice", ALICE, room.path("var/www/alice")),
            AgentAccount::upcoming("alice", NEWS),
            AgentAccount::absent("alice"),
        ] {
            for shell in [false, true] {
                room.give("alice", None, shell, &[(LAPTOP, &laptop)])
                    .unwrap();
                room.has_sessions_of_alice();
                room.put("var/lib/systemd/linger/alice", "");
                let (uids, groups) = (room.read("etc/passwd"), room.read("etc/group"));
                if account.home().is_none() {
                    room.goes("alice");
                }
                leave(&account).unwrap();
                leave(&account).unwrap();
                assert!(room.is_closed("alice"), "{account:?}");
                assert!(!room.has("var/lib/systemd/linger/alice"));
                assert_eq!(room.left(), [10, 20, 21, 22, 23, 24], "{account:?}");
                room.put("etc/passwd", &uids);
                room.put("etc/group", &groups.replace("991:alice", "991:"));
            }
        }
        room.give("alice", None, false, &[(LAPTOP, &laptop)])
            .unwrap();
        room.put("held", "");
        let account = AgentAccount::new("alice", ALICE, room.path("var/www/alice"));
        leave(&account).unwrap_err();
        assert!(!room.keys_of("alice").contains("restrict"));
        assert_eq!(room.read("var/www/alice/index.html"), "alice");
        fs::remove_file(room.path("held")).unwrap();
        leave(&account).unwrap();
    }
    assert_eq!(room.read("var/www/bob/index.html"), "bob");
    fs::remove_dir_all(room.path("var/lib/keel-access")).unwrap();
    fs::remove_dir_all(room.path("proc")).unwrap();
    bare(&AgentAccount::upcoming("alice", ALICE)).unwrap();
}

#[test]
fn the_duty_brings_back_what_a_restart_took_and_takes_what_is_left_over() {
    let room = Room::new();
    let laptop = ed25519(1);
    let keys = [(LAPTOP, laptop.as_str())];
    room.give("alice", None, false, &keys).unwrap();
    room.reboots();
    assert_eq!(room.seen("alice")["mounted"], false);
    room.is_tended();
    assert_eq!(room.seen("alice")["mounted"], true);
    room.log();
    room.is_tended();
    assert!(room.log().is_empty());

    for (uid, is_known) in [(ALICE, false), (NEWS, true)] {
        let users = room.read("etc/passwd");
        room.goes("alice");
        if is_known {
            room.live("alice", uid);
        }
        room.has_sessions_of_alice();
        room.is_tended();
        assert!(room.is_closed("alice"), "{uid}");
        assert_eq!(room.left(), [10, 20, 21, 22, 23, 24]);
        room.put("etc/passwd", &users);
        room.give("alice", None, false, &keys).unwrap();
    }

    let keys_of_alice = room.seen("alice")["fingerprint"].clone();
    room.give("alice", keys_of_alice.as_str(), true, &keys)
        .unwrap();
    room.put(
        &format!("etc/systemd/system/user-{BOB}.slice.d/keel.conf"),
        "",
    );
    fs::create_dir_all(room.root_of("gone")).unwrap();
    room.is_tended();
    assert!(!room.has(&format!("etc/systemd/system/user-{BOB}.slice.d")));
    assert!(!room.has(&format!("{ROOTS}/gone")));
    assert!(!room.limit().is_empty());
    *room.policy.borrow_mut() = json!({ "shell": "refuse" });
    room.is_tended();
    assert!(room.is_closed("alice"));
}

#[test]
fn the_duty_takes_new_accounts_in_and_leaves_administrators_alone() {
    let room = Room::new();
    room.live("news", NEWS);
    let service = "/system.slice/ssh.service";
    room.runs(30, "sshd", NEWS, service, "sshd: news@pts/0");
    room.is_tended();
    assert_eq!(room.members(CLIENTS), "alice,bob,news");
    assert!(room.left().is_empty());
    assert!(!room.has(&format!("{KEYS}/news")));
    room.log();
    room.is_tended();
    assert!(room.log().is_empty());

    room.live("ivan", NEWS + 1);
    let astray = format!("astray:x:{}:1::/home/astray:/bin/bash\n", NEWS + 2);
    room.put("etc/passwd", &(room.read("etc/passwd") + &astray));
    room.put(&format!("{KEYS}/No One"), "");
    fs::write(room.path(KEYS).join("bob"), ed25519(4)).unwrap();
    let problems = room.tend();
    for named in ["ivan may run", "astray lives", "No One", "keys/bob"] {
        assert!(
            problems.iter().any(|problem| problem.contains(named)),
            "{named} {problems:?}"
        );
    }
    assert_eq!(problems.len(), 4);
    assert_eq!(room.members(CLIENTS), "alice,bob,news");

    room.live("late", NEWS + 3);
    room.put(DROP_IN, "Match all\n");
    let problems = room.tend();
    assert!(problems.iter().any(|problem| problem.contains(DROP_IN)));
    assert_eq!(room.members(CLIENTS), "alice,bob,news");
}

#[test]
fn a_look_says_what_sshd_does_with_an_account() {
    let room = Room::new();
    let look = |args| room.call("hosting.access.look", args).unwrap();
    let page = look(json!({ "account": "alice" }));
    let server = &page["server"];
    assert_eq!(server["rules"], "ours");
    assert_eq!(server["listens"], json!(["0.0.0.0:2222"]));
    assert_eq!(server["hostKeys"][0]["kind"], "ssh-ed25519");
    assert_eq!(page["login"]["open"], true);
    for (before, closed_by) in [
        (
            "allowgroups sudo\nallowgroups adm\n",
            json!(["allowgroups sudo", "allowgroups adm"]),
        ),
        ("denyusers ali*\n", json!(["denyusers ali*"])),
        ("forcecommand none\n", json!(["forcecommand none"])),
    ] {
        room.put("before", before);
        let login = &look(json!({ "account": "alice" }))["login"];
        assert_eq!(
            (&login["open"], &login["closedBy"]),
            (&json!(false), &closed_by)
        );
    }
    room.put("broken", "");
    fs::remove_file(room.path("listens")).unwrap();
    let page = look(json!({ "account": "alice" }));
    assert_eq!(page["login"]["open"], json!(null));
    assert!(page["login"]["unknown"].as_str().unwrap().contains("Bad"));
    assert!(page["server"]["hostKeys"].is_null() && page["server"]["listens"].is_null());
    room.live("news", NEWS);
    let login = &look(json!({ "account": "news" }))["login"];
    assert!(login["open"].is_null());
    assert!(
        room.call("hosting.access.look", json!({ "account": "root" }))
            .is_err()
    );

    fs::remove_file(room.path("broken")).unwrap();
    for number in 0..201 {
        room.put(&format!("{KEYS}/a{number:03}"), "");
    }
    let page = look(json!({}));
    assert_eq!(page["accounts"].as_array().unwrap().len(), 200);
    assert_eq!(page["next"], "a199");
    let page = look(json!({ "after": "a199" }));
    assert_eq!(page["accounts"].as_array().unwrap().len(), 1);
    assert!(page["server"].is_null() && page["next"].is_null());
    assert!(page["accounts"][0]["unknown"].is_string());
}
