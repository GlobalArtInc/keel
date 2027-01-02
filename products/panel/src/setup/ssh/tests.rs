use std::fs::{self, Permissions};
use std::io::Write;
use std::net::{SocketAddr, TcpListener};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{MutexGuard, PoisonError};
use std::thread;

use keel::sdk::serde_json::{self, Value, json};
use keel::setup::Asked;

use super::door::SOCKET;
use super::*;
use crate::setup::tests::ONE_AT_A_TIME;

const SHIPPED: &str = include_str!("../../../../../deploy/agent.yaml");
const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\n";
const MARK: &str = "run/keel-setup/ssh.service.stale";
const OWN: &str = "etc/ssh/sshd_config.d/10-own.conf";
const BLOG: &str = "blog:x:100001:100001::/var/www/blog:/bin/bash\n";
const APT_GET: &str = r#"[ "$1" = install ] || exit 0
echo "apt-get $1" >>"$here/log"
echo installed >"$here/package"
echo active >"$here/ssh.service"
"#;
const DPKG_QUERY: &str = r#"grep -x installed "$here/package" || exit 1"#;
const SYSTEMCTL_SCRIPT: &str = r#"case $1 in
  is-enabled) echo enabled ;;
  is-active) cat "$here/$2" 2>/dev/null || echo inactive ;;
  show) cat "$here/properties/$4.${2#--property=}" 2>/dev/null ;;
  *)
    echo "$1 $2" >>"$here/log"
    case $1 in
      start | restart) echo active >"$here/$2" ;;
      stop) echo inactive >"$here/$2" ;;
      reload)
        [ ! -e "$here/etc/ssh/sshd_config.d/keel-panel-access.conf" ] || {
          [ ! -e "$here/dies" ] || echo failed >"$here/$2"
          [ ! -e "$here/lost" ] || echo inactive >"$here/$2"
        }
        ;;
    esac
    ;;
esac
exit 0
"#;
const SSHD_SCRIPT: &str = r#"fatal() { echo "$1" >&2; exit 255; }
grep -qx active "$here/ssh.service" || fatal "Missing privilege separation directory: /run/sshd"
[ ! -e "$here/broken" ] || fatal "Bad configuration option"
mode=$1 trial= user=
shift
while [ $# -gt 0 ]; do
  case $1 in
    -f) trial=$2 ;;
    -C) user=${2#user=} user=${user%%,*} ;;
  esac
  shift 2
done
rules=$here/etc/ssh/sshd_config.d/keel-panel-access.conf
[ -z "$trial" ] || rules=$(sed -n 's/^Include//p' "$trial" | xargs -r grep -l keel-access/keys)
[ ! -e "$here/breaks" ] || [ ! -e "$rules" ] || fatal "Bad configuration option"
[ "$mode" = -T ] || exit 0
holds() { grep -Eq "^$1:.*[:,]$user(,|\$)" "$here/etc/group" && echo 1 || echo 0; }
if [ -e "$rules" ] && [ ! -e "$here/earlier" ]; then
  awk -v shell="$(holds keel-panel-shell)" -v client="$(holds keel-panel-clients)" '
    $1 == "Match" { met = $2 == "all" || ($3 == "keel-panel-shell" && shell) || ($3 == "keel-panel-clients" && client); next }
    met && !seen[$1]++ { key = tolower($1); sub(/^ *[^ ]+ /, ""); print key " " $0 }' "$rules"
fi
[ ! -e "$rules" ] || [ ! -e "$here/leaks" ] || echo "permittty no"
[ ! -e "$rules" ] || [ ! -e "$here/late" ] || [ -n "$trial" ] || echo "permittty no"
cat "$here/answer"
"#;
const SUDO_SCRIPT: &str = r#"grep -qx "$4" "$here/sudoers" 2>/dev/null || {
  echo "User $4 is not allowed to run sudo on here."
  exit
}
printf 'User %s may run the following commands on here:\n    (ALL) ALL\n' "$4"
"#;
const GROUPADD_SCRIPT: &str = r#"echo "$2:x:990:" >>"$here/etc/group""#;
const GPASSWD_SCRIPT: &str = r#"[ "$1" = -M ] && members=$2 || members=
sed -i "s/^$3:\([^:]*\):\([^:]*\):.*/$3:\1:\2:$members/" "$here/etc/group"
"#;
const CHECK: Asked = Asked {
    check: true,
    json: false,
    turn_on: false,
};
const OF_THE_SERVICE: &str = "/system.slice/ssh.service";
const OF_THE_SOCKET: &str = "/init.scope";
const APPLY: Asked = Asked {
    check: false,
    ..CHECK
};

struct Room {
    temporary: tempfile::TempDir,
    _alone: MutexGuard<'static, ()>,
}

impl Room {
    fn new() -> Self {
        let room = Self {
            _alone: ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner),
            temporary: tempfile::tempdir().unwrap(),
        };
        for folder in ["run", "var/lib", "etc/ssh/sshd_config.d"] {
            fs::create_dir_all(room.path(folder)).unwrap();
        }
        for (name, script) in [
            ("apt-get", APT_GET),
            ("dpkg-query", DPKG_QUERY),
            (SYSTEMCTL, SYSTEMCTL_SCRIPT),
            (SSHD, SSHD_SCRIPT),
            (GROUPADD, GROUPADD_SCRIPT),
            (GPASSWD, GPASSWD_SCRIPT),
            ("getent", "exit 2"),
            ("id", "cat \"$here/groups-of-root\""),
            ("ss", "cat \"$here/listens\""),
            ("sudo", SUDO_SCRIPT),
        ] {
            let path = format!("usr/bin/{name}");
            room.put(&path, &(HERE.to_owned() + script));
            fs::set_permissions(room.path(&path), Permissions::from_mode(0o755)).unwrap();
        }
        let ours = fs::metadata(room.path("run")).unwrap();
        let root = format!("root:x:{}:0::/root:/bin/bash\n", ours.uid());
        let others = "daemon:x:1:1::/:/usr/sbin/nologin\nanna:x:1000:1000::/home/anna:/bin/bash\nshop:x:100000:100000::/var/www/shop:/usr/sbin/nologin\n";
        room.put("etc/passwd", &(root + others));
        let groups = format!("root:x:{}:\nsudo:x:27:anna,gone\n", ours.gid());
        room.put("etc/group", &groups);
        room.put(config::CONFIG, "Include /etc/ssh/sshd_config.d/*.conf\n");
        room.put(POLICY, SHIPPED);
        let address = greeting(room.temporary.path(), "dies");
        room.put(
            "answer",
            &format!("listenaddress {address}\npermitrootlogin without-password\n"),
        );
        room.put("package", "installed\n");
        room.put("groups-of-root", "root\0");
        for (name, value) in [
            (
                "ssh.service.EnvironmentFiles",
                "/etc/default/ssh (ignore_errors=yes)",
            ),
            (
                "ssh.service.ExecStart",
                "{ path=/usr/sbin/sshd ; argv[]=/usr/sbin/sshd -D $SSHD_OPTS ; ignore_errors=no }",
            ),
            ("ssh.service.ControlGroup", OF_THE_SERVICE),
            ("ssh.service.KillMode", "process"),
            ("ssh.service.MainPID", "77"),
        ] {
            room.put(&format!("properties/{name}"), value);
        }
        let listens = format!("{address} (Stream)");
        room.put("properties/ssh.socket.Listen", &listens);
        room.put("listens", &listener(&address.to_string(), OF_THE_SERVICE));
        for unit in [SSH.unit, AGENT.unit] {
            room.put(unit, "active\n");
        }
        room
    }

    fn with_a_shell() -> Self {
        let room = Self::new();
        room.add("etc/passwd", BLOG);
        room
    }

    fn path(&self, path: &str) -> PathBuf {
        self.temporary.path().join(path.trim_start_matches('/'))
    }

    fn has(&self, path: &str) -> bool {
        self.path(path).exists()
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn add(&self, path: &str, text: &str) {
        self.put(path, &(self.read(path) + text));
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap_or_default()
    }

    fn runs(&self, number: u32, program: &str, user: u32) {
        let status = format!("Name:\t{program}\nPid:\t{number}\nUid:\t0\t{user}\t0\t0\n");
        self.put(&format!("proc/{number}/status"), &status);
    }

    fn comes_from(&self, login: &str, connection: &str) {
        self.put("proc/self/loginuid", login);
        let environment = format!("TERM=vt\0SSH_CONNECTION={connection}\0");
        self.put("proc/self/environ", &environment);
    }

    fn members(&self, group: &str) -> Option<String> {
        let groups = self.read("etc/group");
        let line = groups.lines().find(|line| line.starts_with(group))?;
        line.rsplit(':').next().map(str::to_owned)
    }

    fn run(&self, kept: Option<&Kept>) -> Result<Vec<String>, Fault> {
        let mut said = Vec::new();
        let mut say = |line: &str| said.push(line.to_owned());
        Setup::new(self.temporary.path(), APPLY, &mut say).run(|setup| steps(setup, kept))?;
        Ok(said)
    }

    fn json(&self) -> Value {
        let mut say = |_: &str| {};
        let mut setup = Setup::new(self.temporary.path(), CHECK, &mut say);
        let answer = setup.answer(|setup| steps(setup, None)).unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    fn refusal(&self, kept: Option<&Kept>) -> (&'static str, String) {
        match self.run(kept) {
            Err(Fault::Refused { key, detail }) => (key, detail),
            other => panic!("{other:?}"),
        }
    }
}

fn listener(address: &str, made_by: &str) -> String {
    let users = "users:((\"sshd\",pid=77,fd=3),(\"systemd\",pid=1,fd=40))";
    format!("LISTEN 0 128 {address} *:* {users} cgroup:{made_by}\n")
}

fn greeting(room: &Path, dies: &str) -> SocketAddr {
    let path = |path: &str| room.join(path.trim_start_matches('/'));
    let (dies, rules) = (path(dies), path(DROP_IN));
    let (socket, service) = (path(SOCKET), path(SSH.unit));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let is = |unit: &Path, state| fs::read_to_string(unit).is_ok_and(|now| now == state);
            if dies.exists() && rules.exists() || is(&service, "failed\n") {
                continue;
            }
            if is(&socket, "active\n") {
                fs::write(&service, "active\n").unwrap();
            }
            stream.unwrap().write_all(b"SSH-2.0-room\r\n").unwrap();
        }
    });
    address
}

#[test]
fn a_server_gets_the_rules_the_groups_and_the_class_once_and_a_repeat_changes_nothing() {
    let room = Room::new();
    let answer = room.json();
    assert_eq!(answer["refusal"], Value::Null, "{answer}");
    assert!(!room.has(DROP_IN) && !room.has("log"));
    room.run(None).unwrap();
    assert_eq!(room.read(DROP_IN), TEXT);
    assert_eq!(room.members(CLIENTS).as_deref(), Some("shop"));
    assert_eq!(room.members(SHELL).as_deref(), Some(""));
    for folder in FOLDERS {
        let mode = fs::metadata(room.path(folder)).unwrap().mode();
        assert_eq!(mode & 0o7777, 0o711, "{folder}");
    }
    assert!(room.read(POLICY).contains("access: { shell: allow }"));
    assert_eq!(room.read(KEPT_POLICY), SHIPPED);
    let log = "reload ssh.service\nrestart keel-privileged.service\n";
    assert_eq!(room.read("log"), log);
    assert_eq!(room.run(None).unwrap(), ["nothing to change"]);
    assert_eq!(room.read("log"), log);
    let answer = room.json();
    assert_eq!(answer["changes"], json!([]), "{answer}");
}

#[test]
fn a_server_without_sshd_gets_its_package_first() {
    let room = Room::new();
    room.put("package", "");
    room.put(SSH.unit, "inactive\n");
    assert_eq!(room.json()["packages"], json!(["openssh-server"]));
    room.run(None).unwrap();
    let log = room.read("log");
    let begins = "apt-get install\nreload ssh.service\n";
    assert!(log.starts_with(begins), "{log}");
}

#[test]
fn a_server_the_setup_is_not_sure_about_is_left_as_it_is() {
    type Prepare = fn(&Room);
    let cases: [(&str, &str, Prepare); 23] = [
        ("no_include", "Include", |room| {
            room.put(config::CONFIG, "PermitRootLogin yes\n");
        }),
        ("no_include", "Include", |room| {
            let text = "Match User a\nInclude /etc/ssh/sshd_config.d/*.conf\n";
            room.put(config::CONFIG, text);
        }),
        ("sshd_unread", "line 2 of /etc/ssh/sshd_config", |room| {
            room.add(config::CONFIG, "Match RDomain blue\n");
        }),
        ("sshd_check", "Bad configuration option", |room| {
            room.put("broken", "");
        }),
        ("ssh_stopped", "start ssh.service and run", |room| {
            room.put(SSH.unit, "inactive\n");
            room.put("listens", "");
        }),
        ("ssh_stopped", "ssh.service does not know of it", |room| {
            room.put(SSH.unit, "inactive\n");
            let listens = "LISTEN 0 128 *:22 *:* users:((\"sshd\",pid=78,fd=3)) cgroup:/\n";
            room.put("listens", listens);
        }),
        ("ssh_socket", "KillMode=control-group", |room| {
            room.put(SOCKET, "active\n");
            room.put("properties/ssh.service.KillMode", "control-group");
        }),
        ("ssh_silent", "names no address", |room| {
            room.put(SOCKET, "active\n");
            room.put("properties/ssh.socket.Listen", "/run/ssh.sock (Stream)");
        }),
        ("ssh_silent", "does not answer (127.0.0.1:1", |room| {
            room.put("answer", "listenaddress 127.0.0.1:1\n");
            room.put("listens", &listener("127.0.0.1:1", OF_THE_SERVICE));
        }),
        ("sshd_options", "/etc/default/ssh", |room| {
            let text = "#SSHD_OPTS=\nSSHD_OPTS=\"-4 \\\n -f /etc/ssh/other\"\n";
            room.put("etc/default/ssh", text);
        }),
        ("sshd_options", "ssh.service may", |room| {
            let given = "OTHER=1 \"SSHD_OPTS=-4 -oPort=1\"";
            room.put("properties/ssh.service.Environment", given);
        }),
        ("sshd_options", "/etc/default/ssh", |room| {
            room.put("etc/default/ssh", "SSHD_OPTS=\"-4 -p 2222\"\n");
        }),
        ("ssh_closed", "line 2 of /etc/ssh/sshd_config", |room| {
            room.add(config::CONFIG, "AllowGroups staff sudo\n");
            room.add("answer", "allowgroups staff\nallowgroups sudo\n");
        }),
        ("administrator_in_range", "shop", |room| {
            room.add("etc/group", "docker:x:999:shop\n");
        }),
        ("administrator_in_range", "second", |room| {
            room.add("etc/passwd", "second:x:100002:27::/:/bin/bash\n");
        }),
        ("administrator_in_range", "/home/ivan", |room| {
            let ivan = "ivan:x:100002:100002::/home/ivan:/bin/bash\n";
            room.add("etc/passwd", ivan);
        }),
        ("administrator_in_range", "sudo", |room| {
            room.put("sudoers", "shop\n");
        }),
        ("foreign_member", "anna", |room| {
            room.add("etc/group", "keel-panel-clients:x:990:anna\n");
        }),
        ("odd_name", "with", |room| {
            room.add("etc/passwd", "with,comma:x:1001:1001::/:/bin/bash\n");
        }),
        ("shells_undecided", "blog", |room| {
            room.add("etc/passwd", BLOG);
        }),
        ("policy", POLICY, |room| room.put(POLICY, "policy: [\n")),
        ("no_uid_range", "uid_range", |room| {
            let text = "policy:\n  products:\n    panel: { drop_in_prefix: keel-panel- }\n";
            room.put(POLICY, text);
        }),
        ("section", "shell: refuse", |room| {
            let class = "access: { shell: maybe }";
            room.put(POLICY, &SHIPPED.replacen("mail_signing: {}", class, 1));
        }),
    ];
    for (key, named, prepare) in cases {
        let room = Room::new();
        prepare(&room);
        let groups = room.read("etc/group");
        assert_eq!(room.json()["refusal"]["key"], key);
        let (found, detail) = room.refusal(None);
        assert_eq!(found, key, "{detail}");
        assert!(detail.contains(named), "{detail}");
        assert!(!room.has(DROP_IN) && !room.has("log"), "{key}");
        assert_eq!(room.read("etc/group"), groups, "{key}");
    }
}

#[test]
fn a_setup_that_would_close_an_address_of_sshd_or_leave_it_without_one_does_not_begin() {
    let here = "127.0.0.1:2222";
    let other = "LISTEN 0 128 0.0.0.0:2222 0.0.0.0:* users:((\"other\",pid=5,fd=3)) cgroup:/\n";
    let of_sshd = |address| listener(address, OF_THE_SERVICE);
    let (service, socket) = (OF_THE_SERVICE, OF_THE_SOCKET);
    let (own, none) = (of_sshd(here), String::new());
    for (made_by, files, listens, named) in [
        (service, "", own.clone(), "on 127.0.0.1:2222"),
        (socket, "", own.clone(), "on 127.0.0.1:2222"),
        (service, "0.0.0.0:2222", of_sshd("*:2222"), "on *:2222"),
        (service, "[::]:2222", own.clone(), "on 127.0.0.1:2222"),
        (service, "0.0.0.0:2222", own + other, "2222, where"),
        (service, here, of_sshd("[fe80::1]%eth0:2222"), "%eth0"),
        (socket, here, other.to_owned(), "held by \"other\""),
        (socket, "192.0.2.1:22", none.clone(), "22 is not an address"),
        (socket, "0.0.0.0:22 rdomain a", none, "rdomain a is free"),
    ] {
        let room = Room::new();
        let own = room.read("listens").replace(OF_THE_SERVICE, made_by);
        room.put("listens", &(own + &listens));
        if !files.is_empty() {
            room.add("answer", &format!("listenaddress {files}\n"));
        }
        let (key, detail) = room.refusal(None);
        assert_eq!(key, "ssh_ports", "{detail}");
        assert!(detail.contains(named), "{detail}");
        assert!(!room.has(DROP_IN) && !room.has("log"), "{detail}");
        assert_eq!(room.members(CLIENTS), None, "{detail}");
    }
    let room = Room::new();
    room.put("listens", other);
    assert_eq!(room.refusal(None).0, "ssh_ports");
    room.put(SOCKET, "active\n");
    let kept = listener(here, OF_THE_SOCKET);
    room.put(
        "listens",
        &(kept.clone() + &kept.replace("pid=1,", "pid=9,")),
    );
    let (key, detail) = room.refusal(None);
    assert_eq!(key, "ssh_ports", "{detail}");
    assert!(detail.contains("ssh.socket does not"), "{detail}");
    assert!(!room.has(DROP_IN) && !room.has("log"));
}

#[test]
fn a_repeat_warns_of_an_address_and_refuses_only_when_sshd_would_read_its_files() {
    let room = Room::new();
    room.run(None).unwrap();
    let log = room.read("log");
    room.add("listens", &listener("127.0.0.1:2222", OF_THE_SERVICE));
    let said = room.run(None).unwrap();
    assert_eq!(said.last().unwrap(), "nothing to change");
    assert!(said[0].contains("on 127.0.0.1:2222 now"), "{said:?}");
    assert!(!said[0].contains("the setup makes"), "{said:?}");
    room.put(MARK, "");
    assert_eq!(room.refusal(None).0, "ssh_ports");
    fs::remove_file(room.path(MARK)).unwrap();
    assert!(room.has(DROP_IN) && room.read("log") == log);
}

#[test]
fn rules_that_do_harm_and_cannot_be_taken_away_yet_stay_and_are_refused_for_what_they_do() {
    let room = Room::new();
    room.run(None).unwrap();
    let log = room.read("log");
    room.add("listens", &listener("127.0.0.1:2222", OF_THE_SERVICE));
    for (flag, own) in [("leaks", CHANGES_OTHERS), ("breaks", REFUSED)] {
        room.put(flag, "");
        let (key, detail) = room.refusal(None);
        assert_eq!(key, own, "{detail}");
        assert!(detail.contains("stay there for now"), "{detail}");
        assert!(detail.contains("on 127.0.0.1:2222 now"), "{detail}");
        assert!(!detail.contains(SYSTEMCTL), "{detail}");
        assert!(room.has(DROP_IN) && room.read("log") == log);
        fs::remove_file(room.path(flag)).unwrap();
    }
}

#[test]
fn without_ss_nothing_is_begun_however_sshd_was_started() {
    for (package, service, socket) in [
        ("installed\n", "active\n", "inactive\n"),
        ("installed\n", "inactive\n", "active\n"),
        ("", "inactive\n", "inactive\n"),
    ] {
        let room = Room::new();
        fs::remove_file(room.path("usr/bin/ss")).unwrap();
        room.put("package", package);
        room.put(SSH.unit, service);
        room.put(SOCKET, socket);
        let (key, detail) = room.refusal(None);
        assert_eq!(key, "ssh_ports", "{detail}");
        assert!(detail.contains("apt-get install iproute2"), "{detail}");
        assert_eq!(room.read(SSH.unit), service);
        assert!(!room.has(DROP_IN) && !room.has("log"));
    }
}

#[test]
fn a_session_of_root_is_not_followed_by_files_that_shut_root_out() {
    let of_ssh = "10.0.0.1 40000 10.0.0.2 22";
    let of_nobody = "UNKNOWN 65535 UNKNOWN 65535";
    for (login, connection, shut, is_refused) in [
        ("0", of_ssh, "permitrootlogin no", true),
        ("0", of_nobody, "permitrootlogin no", true),
        ("0", of_ssh, "allowusers shop", true),
        ("1000", of_ssh, "permitrootlogin no", false),
    ] {
        let room = Room::new();
        room.comes_from(login, connection);
        let lines = format!("{shut}\npasswordauthentication yes\n");
        let answer = room.read("answer");
        room.put(
            "answer",
            &answer.replace("permitrootlogin without-password\n", &lines),
        );
        if is_refused {
            let (key, detail) = room.refusal(None);
            assert_eq!(key, "ssh_root", "{detail}");
            assert!(detail.contains(&format!("say {shut}, which")), "{detail}");
            assert!(detail.ends_with("run the setup with sudo"), "{detail}");
            assert!(!room.has(DROP_IN) && !room.has("log"), "{detail}");
            continue;
        }
        let said = room.run(None).unwrap();
        let note = "for root they say permitrootlogin no, passwordauthentication yes";
        assert!(said.iter().any(|line| line.ends_with(note)), "{said:?}");
        room.comes_from("0", connection);
        assert_eq!(room.run(None).unwrap(), ["nothing to change"]);
    }
}

#[test]
fn a_session_of_root_is_not_followed_by_files_that_leave_root_no_way_in() {
    const KEY: &str = "ssh-ed25519 AAAA root@here\n";
    const FORCED: &str = "no-pty,command=\"echo Please log in as debian\" ssh-rsa AAAA\n";
    let with = |login: &str, passwords: &str, methods: &str| {
        format!(
            "permitrootlogin {login}\npasswordauthentication {passwords}\npubkeyauthentication yes\nauthenticationmethods {methods}\nauthorizedkeysfile .ssh/authorized_keys %h/.ssh/other\n"
        )
    };
    let by_key = with("without-password", "yes", "any");
    let by_password = with("yes", "yes", "any");
    let by_both = with("yes", "yes", "publickey,password");
    let by_group = by_key.clone() + "allowgroups admins\nallowgroups keel-panel-clients\n";
    let elsewhere = by_key.clone() + "authorizedkeyscommand /usr/bin/keys\n";
    for (files, keys, password, groups, reason) in [
        (&by_key, KEY, "*", "root\0", None),
        (&by_key, "", "$y$", "root\0", Some("no key they take")),
        (&by_key, FORCED, "$y$", "root\0", Some("no key they take")),
        (&by_key, "# ssh-rsa AAAA\n", "*", "root\0", Some("no key")),
        (&elsewhere, "", "*", "root\0", None),
        (&by_password, "", "$y$", "root\0", None),
        (
            &by_password,
            "",
            "*",
            "root\0",
            Some("no key and no password"),
        ),
        (&by_both, KEY, "!", "root\0", Some("no key and no password")),
        (&by_both, KEY, "$y$", "root\0", None),
        (&by_group, KEY, "*", "root\0admins\0", None),
        (
            &by_group,
            KEY,
            "*",
            "root\0",
            Some("say allowgroups admins, allowgroups"),
        ),
        (
            &by_group,
            KEY,
            "*",
            "",
            Some("nobody knows the groups of root"),
        ),
    ] {
        let room = Room::new();
        room.comes_from("0", "10.0.0.1 40000 10.0.0.2 22");
        let answer = room.read("answer");
        room.put(
            "answer",
            &answer.replace("permitrootlogin without-password\n", files),
        );
        room.put("root/.ssh/authorized_keys", keys);
        room.put(
            "etc/shadow",
            &format!("root:{password}:20000:0:99999:7:::\n"),
        );
        room.put("groups-of-root", groups);
        if groups.is_empty() {
            fs::remove_file(room.path("groups-of-root")).unwrap();
        }
        match reason {
            None => assert!(room.run(None).is_ok(), "{files}{keys}{password}"),
            Some(reason) => {
                let (key, detail) = room.refusal(None);
                assert_eq!(key, "ssh_root", "{detail}");
                assert!(detail.contains(reason), "{detail}");
                assert!(!room.has(DROP_IN) && !room.has("log"), "{detail}");
            }
        }
    }
}

#[test]
fn root_is_shut_out_by_what_the_files_say_to_the_address_of_the_session() {
    let session = Connection::between("10.0.0.1 40000 10.0.0.2 22").unwrap();
    for (answer, keyword) in [
        ("permitrootlogin yes\nallowusers r*t\n", None),
        ("permitrootlogin no\n", Some("permitrootlogin")),
        ("allowusers root@10.0.0.0/8\n", None),
        ("allowusers root@192.0.2.9\n", Some("allowusers")),
        ("denyusers root@192.0.2.*\n", None),
        ("denyusers root@10.0.0.1\n", Some("denyusers")),
        ("denyusers root@*.example.be\n", Some("denyusers")),
        ("allowgroups root\n", None),
        ("allowgroups sudo\n", Some("allowgroups")),
        ("denygroups r*\n", Some("denygroups")),
    ] {
        let found = keeps_root_out(answer, &[ROOT], Some(&session));
        assert_eq!(found, keyword, "{answer}");
    }
    let found = keeps_root_out("allowusers root@10.0.0.1\n", &[ROOT], None);
    assert_eq!(found, Some("allowusers"));
}

#[test]
fn the_accounts_with_open_sessions_are_named_with_what_ends_them() {
    let room = Room::with_a_shell();
    room.runs(11, "sshd", 0);
    room.runs(12, "sshd", 1000);
    room.runs(13, "sshd", 100_000);
    room.runs(14, "sshd-session", 100_001);
    room.runs(15, "bash", 100_001);
    room.put("proc/version", "");
    let said = room.run(Some(&Kept::All)).unwrap();
    let note = &said[said.len() - 2];
    assert!(note.contains("open: shop, blog."), "{note}");
    let ends = "pkill -x -u 100000,100001 'sshd|sshd-session'";
    assert!(note.ends_with(ends), "{note}");
}

#[test]
fn every_address_that_answered_before_has_to_answer_afterwards() {
    let room = Room::new();
    let other = greeting(room.temporary.path(), "narrows").to_string();
    room.add("answer", &format!("listenaddress {other}\n"));
    room.add("listens", &listener(&other, OF_THE_SERVICE));
    room.put("narrows", "");
    let (key, detail) = room.refusal(None);
    assert_eq!(key, "ssh_silent", "{detail}");
    assert!(detail.contains(&other), "{detail}");
    assert!(detail.contains("runs without them now"), "{detail}");
    assert!(!room.has(DROP_IN) && !room.has(MARK));
    fs::remove_file(room.path("narrows")).unwrap();
    room.run(None).unwrap();
}

#[test]
fn the_file_of_keel_is_not_written_over_the_lines_of_somebody_else_and_belongs_to_root() {
    let room = Room::new();
    let changed = format!("{TEXT}PermitRootLogin yes\n");
    room.put(DROP_IN, &changed);
    let (key, detail) = room.refusal(None);
    assert_eq!(key, "own_drop_in", "{detail}");
    assert!(detail.contains(DROP_IN), "{detail}");
    assert_eq!(room.read(DROP_IN), changed);
    assert!(!room.has("log") && room.members(CLIENTS).is_none());

    room.put(DROP_IN, TEXT);
    fs::set_permissions(room.path(DROP_IN), Permissions::from_mode(0o666)).unwrap();
    room.run(None).unwrap();
    let mode = fs::metadata(room.path(DROP_IN)).unwrap().mode();
    assert_eq!(mode & 0o7777, 0o644);
}

#[test]
fn rules_that_sshd_does_not_take_or_that_reach_somebody_else_are_taken_back() {
    for (flag, key, named) in [
        ("breaks", "sshd_check", "Bad configuration option"),
        ("leaks", "ssh_changes_others", "user=root"),
        ("earlier", "ssh_closed", "line 3 of /etc/ssh/sshd_config.d"),
        ("late", "ssh_changes_others", "user=root"),
    ] {
        let room = Room::new();
        room.put(
            OWN,
            "Match all\nMatch User shop\n  AuthorizedKeysFile .ssh/keys\n",
        );
        room.put(flag, "");
        let (found, detail) = room.refusal(None);
        assert_eq!(found, key, "{detail}");
        assert!(detail.contains(named), "{detail}");
        assert!(!room.has(DROP_IN) && !room.has(MARK), "{flag}");
        assert!(!room.has("log"), "{flag}");
        assert_eq!(room.read(POLICY), SHIPPED, "{flag}");
    }
}

#[test]
fn a_shell_stays_with_the_accounts_that_are_named_and_the_answer_is_remembered() {
    let named: Kept = "blog".parse().unwrap();
    for (kept, members) in [(&Kept::All, "blog"), (&named, "blog"), (&Kept::Nobody, "")] {
        let room = Room::with_a_shell();
        room.run(Some(kept)).unwrap();
        assert_eq!(room.members(SHELL).as_deref(), Some(members), "{kept:?}");
        assert_eq!(room.members(CLIENTS).as_deref(), Some("blog,shop"));
        let said = room.run(None).unwrap();
        assert_eq!(said.last().unwrap(), "nothing to change", "{kept:?}");
    }
    let room = Room::with_a_shell();
    room.put("late", "");
    assert_eq!(room.refusal(Some(&Kept::All)).0, "ssh_changes_others");
    assert_eq!(room.members(SHELL).as_deref(), Some("blog"));
    fs::remove_file(room.path("late")).unwrap();
    assert_eq!(room.refusal(None).0, "shells_undecided");
    let (key, detail) = room.refusal(Some(&"shop".parse().unwrap()));
    assert_eq!(key, "unknown_accounts", "{detail}");
    room.run(Some(&Kept::All)).unwrap();
    let news = "news:x:100003:100003::/var/www/news:/bin/bash\n";
    room.add("etc/passwd", news);
    let (key, detail) = room.refusal(None);
    assert_eq!(key, "shells_undecided");
    let is_named = |name: &str| detail.contains(name);
    assert!(is_named("news") && !is_named("blog"), "{detail}");
    room.run(Some(&named)).unwrap();
    assert_eq!(room.members(SHELL).as_deref(), Some("blog"));
    assert_eq!(room.members(CLIENTS).as_deref(), Some("blog,news,shop"));
    for (kept, members, lines) in [
        (
            "news",
            "blog,news",
            &["get a: news", "keep their: blog"][..],
        ),
        ("all", "blog,news", &["keep their: blog, news"][..]),
        ("none", "", &["lose their: blog, news"][..]),
    ] {
        let said = room.run(Some(&kept.parse().unwrap())).unwrap();
        assert_eq!(room.members(SHELL).as_deref(), Some(members), "{kept}");
        let told = said
            .iter()
            .filter_map(|line| line.strip_prefix("these accounts "));
        let told: Vec<_> = told
            .map(|line| line.replace(" shell over SSH", ""))
            .collect();
        assert_eq!(told, lines, "{kept}");
        let is_warned = said.iter().any(|line| line.contains("their passwords"));
        assert_eq!(is_warned, !members.is_empty(), "{kept}");
    }
}

#[test]
fn a_policy_that_refuses_a_shell_takes_no_other_answer() {
    let room = Room::with_a_shell();
    let classes = "mail_signing: {}, access: { shell: refuse }";
    let refuses = SHIPPED.replacen("mail_signing: {}", classes, 1);
    room.put(POLICY, &refuses);
    assert_eq!(room.refusal(None).0, "shells_undecided");
    assert_eq!(room.refusal(Some(&Kept::All)).0, "shell_refused");
    room.run(Some(&Kept::Nobody)).unwrap();
    assert_eq!(room.members(SHELL).as_deref(), Some(""));
    assert_eq!(room.read(POLICY), refuses);
}

#[test]
fn an_unfinished_setup_is_ended_by_a_repeat_and_its_rules_go_only_when_they_do_harm() {
    let room = Room::with_a_shell();
    room.put(DROP_IN, TEXT);
    room.put(MARK, "");
    assert_eq!(room.refusal(None).0, "shells_undecided");
    room.put("earlier", "");
    assert_eq!(room.refusal(Some(&Kept::Nobody)).0, "ssh_closed");
    fs::remove_file(room.path("earlier")).unwrap();
    assert!(room.has(DROP_IN) && room.has(MARK) && !room.has("log"));

    room.put("leaks", "");
    let (key, detail) = room.refusal(Some(&Kept::Nobody));
    assert_eq!(key, "ssh_changes_others");
    assert!(detail.contains("are taken away"), "{detail}");
    assert!(!room.has(DROP_IN) && !room.has(MARK));
    assert_eq!(room.read("log"), "reload ssh.service\n");
    fs::remove_file(room.path("leaks")).unwrap();

    room.put(DROP_IN, TEXT);
    room.put(MARK, "");
    room.run(Some(&Kept::Nobody)).unwrap();
    assert_eq!(room.read(DROP_IN), TEXT);
    assert!(!room.has(MARK) && room.read(POLICY).contains("access:"));
    let log = "reload ssh.service\nreload ssh.service\nrestart keel-privileged.service\n";
    assert_eq!(room.read("log"), log);
}

#[test]
fn sshd_reads_its_files_again_the_way_it_was_started_and_comes_back_without_the_rules() {
    for (socket, made_by, turn, back) in [
        (
            "inactive",
            OF_THE_SERVICE,
            "reload ssh.service\n",
            "reset-failed ssh.service\nstart ssh.service\n",
        ),
        (
            "inactive",
            OF_THE_SOCKET,
            "restart ssh.service\n",
            "reload ssh.service\n",
        ),
        (
            "active",
            OF_THE_SOCKET,
            "stop ssh.service\n",
            "stop ssh.service\nreset-failed ssh.service\nrestart ssh.socket\n",
        ),
    ] {
        for dies in [false, true] {
            let room = Room::new();
            room.put(SOCKET, &format!("{socket}\n"));
            let answer = room.read("answer");
            let port = answer.lines().next().unwrap().rsplit(':').next().unwrap();
            room.put("listens", &listener(&format!("*:{port}"), made_by));
            let named = format!("listenaddress 0.0.0.0:{port}\nlistenaddress [::]:{port}\n");
            room.put("answer", &named);
            if socket == "active" {
                room.put(SSH.unit, "inactive\n");
            }
            if !dies {
                room.run(None).unwrap();
                let log = format!("{turn}restart keel-privileged.service\n");
                assert_eq!(room.read("log"), log);
                continue;
            }
            room.put("dies", "");
            let (key, detail) = room.refusal(None);
            assert_eq!(key, "ssh_silent", "{detail}");
            assert!(detail.contains("runs without them now"), "{detail}");
            assert!(!room.has(DROP_IN) && !room.has(MARK), "{turn}");
            assert_eq!(room.read(SSH.unit), "active\n");
            assert_eq!(room.read("log"), format!("{turn}{back}"));
            assert_eq!(room.read(POLICY), SHIPPED);
        }
    }
}

#[test]
fn an_sshd_its_unit_has_lost_is_not_started_a_second_time() {
    let room = Room::new();
    room.put("lost", "");
    let (key, detail) = room.refusal(None);
    assert_eq!(key, "ssh_silent", "{detail}");
    assert!(
        detail.contains("ssh.service does not know of it"),
        "{detail}"
    );
    assert!(!room.has(DROP_IN));
    assert_eq!(room.read("log"), "reload ssh.service\n");
}

#[test]
fn a_server_without_accounts_of_the_panel_is_asked_about_a_name_the_rules_take() {
    let room = Room::new();
    let users = room.read("etc/passwd");
    let users: Vec<_> = users
        .lines()
        .filter(|line| !line.starts_with("shop"))
        .collect();
    room.put("etc/passwd", &(users.join("\n") + "\n"));
    room.put("earlier", "");
    assert_eq!(room.refusal(None).0, "ssh_closed");
    fs::remove_file(room.path("earlier")).unwrap();
    room.run(None).unwrap();
    assert_eq!(room.members(CLIENTS).as_deref(), Some(""));
}

#[test]
fn a_trial_is_the_files_of_sshd_with_other_rules_in_the_place_of_those_of_keel() {
    let room = Room::new();
    room.put(OWN, "Port 2222\n");
    room.put("etc/ssh/sshd_config.d/zz.conf", "Port 3333\n");
    room.put(DROP_IN, "Match all\n");
    room.put("etc/ssh/more", "X11Forwarding no\n");
    let text = "Include sshd_config.d/*.conf none\nMatch User anna\n  Include more # hers\n";
    room.put(config::CONFIG, text);
    let mut say = |_: &str| {};
    let setup = Setup::new(room.temporary.path(), CHECK, &mut say);
    for (ours, expected) in [
        (
            None,
            "Port 2222\nPort 3333\nMatch User anna\nX11Forwarding no\n",
        ),
        (
            Some("Match User !*\n"),
            "Port 2222\nMatch User !*\nPort 3333\nMatch User anna\nX11Forwarding no\n",
        ),
    ] {
        let trial = Trial::of(&setup, ours).unwrap();
        let mut whole = String::new();
        for line in fs::read_to_string(trial.path()).unwrap().lines() {
            match line.strip_prefix("Include ") {
                Some(files) => files
                    .split(' ')
                    .for_each(|file| whole += &fs::read_to_string(file).unwrap()),
                None => whole += &format!("{line}\n"),
            }
        }
        assert_eq!(whole, expected);
    }
}

#[test]
fn every_match_by_the_connection_is_asked_about_with_a_connection_it_takes() {
    let room = Room::new();
    let mut say = |_: &str| {};
    let setup = Setup::new(room.temporary.path(), CHECK, &mut say);
    let of_nothing = "Match Address 10.0.0.0/8,!10.0.0.0/24\n";
    let include = room.read(config::CONFIG);
    room.put(config::CONFIG, &(include.clone() + of_nothing));
    let refusal = Config::read(&setup).unwrap_err().to_string();
    assert!(refusal.contains("line 2"), "{refusal}");
    let matches = "Match Address 10.0.0.0/8,!10.0.0.9 User anna # inside\nMatch Host \"*.example.com\"\nMatch LocalPort=2222\nMatch LocalAddress 2001:db8:5::/48\nMatch all\n";
    room.put(config::CONFIG, &(include + matches));
    let config = Config::read(&setup).unwrap();
    let asked = config.connections.iter().map(|to| to.of("anna"));
    assert_eq!(
        asked.collect::<Vec<_>>(),
        [
            "user=anna,host=192.0.2.1,addr=192.0.2.1,laddr=192.0.2.2,lport=22",
            "user=anna,host=192.0.2.1,addr=10.0.0.0,laddr=192.0.2.2,lport=22",
            "user=anna,host=1.example.com,addr=192.0.2.1,laddr=192.0.2.2,lport=22",
            "user=anna,host=192.0.2.1,addr=192.0.2.1,laddr=192.0.2.2,lport=2222",
            "user=anna,host=192.0.2.1,addr=192.0.2.1,laddr=2001:db8:5::,lport=22",
        ]
    );
    assert!(config.tells_accounts_apart);
}

#[test]
fn an_account_is_shut_out_by_the_lists_of_the_administrator() {
    for (answer, list) in [
        ("port 22\n", None),
        ("allowgroups keel-panel-*\n", None),
        ("allowgroups sudo\n", Some("allowgroups")),
        ("allowusers root\nallowusers shop@10.0.0.1\n", None),
        ("allowusers root\n", Some("allowusers")),
        ("denyusers sh?p\n", Some("denyusers")),
        ("denyusers shop@10.0.0.1\n", None),
        ("denygroups shop\n", Some("denygroups")),
    ] {
        let groups = ["shop", CLIENTS];
        assert_eq!(
            shut_by(answer, "shop", &groups, is_likely_from),
            list,
            "{answer}"
        );
    }
}
