use std::time::Duration;

use keel::setup::{Answer, Fault, Found, Package, Refresh, Rights, Service, Setup};
use md5::{Digest, Md5};

const UNIT: &str = "vsftpd.service";
const DAEMON: Service = Service {
    unit: UNIT,
    refresh: Refresh::Restart,
};
const RELOADED: Service = Service {
    refresh: Refresh::Reload,
    ..DAEMON
};
const VSFTPD: &str = "vsftpd";
const PACKAGES: [Package; 2] = [
    Package {
        name: VSFTPD,
        unit: Some(UNIT),
    },
    Package {
        name: "libpam-pwdfile",
        unit: None,
    },
];
const FOLDER: &str = "/etc/vsftpd";
const PASSWORDS: &str = "/etc/vsftpd/keel";
const LOGINS: &str = "/etc/vsftpd/keel-users";
const ACCOUNTS: &str = "/etc/vsftpd/keel/keel-panel-passwd";
const PAM: &str = "/etc/pam.d/keel-panel-ftp";
const CONF: &str = "/etc/vsftpd.conf";
const KEPT: &str = "/etc/vsftpd.conf.orig";
const OPEN_FOLDER: Rights = Rights {
    user: "root",
    group: "root",
    mode: 0o755,
};
const CLOSED_FOLDER: Rights = Rights {
    mode: 0o700,
    ..OPEN_FOLDER
};
const OPEN_FILE: Rights = Rights {
    mode: 0o644,
    ..OPEN_FOLDER
};
const CLOSED_FILE: Rights = Rights {
    mode: 0o600,
    ..OPEN_FOLDER
};
const DPKG_QUERY: &str = "dpkg-query";
const UNKNOWN_PACKAGE: i32 = 1;
const FOR_A_QUESTION: Duration = Duration::from_secs(20);
const PAM_SERVICE: &str = "\
auth required pam_pwdfile.so pwdfile=/etc/vsftpd/keel/keel-panel-passwd
account required pam_permit.so
";
const VIRTUAL_USERS: &str = "\
listen=YES
listen_ipv6=NO
anonymous_enable=NO
local_enable=YES
write_enable=YES
local_umask=022
guest_enable=YES
guest_username=nobody
virtual_use_local_privs=YES
pam_service_name=keel-panel-ftp
user_config_dir=/etc/vsftpd/keel-users
chroot_local_user=YES
allow_writeable_chroot=YES
secure_chroot_dir=/var/run/vsftpd/empty
hide_ids=YES
xferlog_enable=YES
syslog_enable=YES
";
const LOG_KEYS: [&str; 2] = ["xferlog_enable", "syslog_enable"];
const LISTS_TO_BE_OFF: [&str; 2] = ["chroot_list_enable", "passwd_chroot_enable"];

pub(super) fn steps(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let missing = setup.install(&PACKAGES)?;
    let is_to_come = setup.is_check() && missing.contains(&VSFTPD);
    let conf = setup.file(CONF)?;
    let pam = setup.file(PAM)?;
    let is_ours = conf.content().is_some_and(serves_virtual_users);
    if !is_ours && !is_of_the_package(setup, &conf)? {
        return Err(Fault::refused(
            "own_vsftpd_conf",
            format!(
                "{CONF} is neither the file of the package nor the one of keel, so somebody has changed it; the setup leaves it as it is. To let keel serve FTP with its own file, move this one away and run the setup again"
            ),
        ));
    }
    if pam
        .content()
        .is_some_and(|found| found != PAM_SERVICE.as_bytes())
    {
        return Err(Fault::refused(
            "own_pam_service",
            format!(
                "{PAM} is not as keel writes it; the setup leaves it as it is. Move the file away and run the setup again"
            ),
        ));
    }
    let after = match conf.content() {
        Some(content) if is_ours => with_the_log(content),
        _ => VIRTUAL_USERS.as_bytes().to_vec(),
    };
    if !is_to_come {
        accepted(setup, &conf, &after)?;
    }
    setup.folder(FOLDER, OPEN_FOLDER)?;
    setup.folder(PASSWORDS, CLOSED_FOLDER)?;
    setup.folder(LOGINS, CLOSED_FOLDER)?;
    let accounts = setup.file(ACCOUNTS)?;
    if accounts.content().is_none() {
        setup.write(&accounts, b"", CLOSED_FILE, None)?;
    }
    setup.write(&pam, PAM_SERVICE.as_bytes(), OPEN_FILE, None)?;
    let daemon = match is_ours && !setup.is_stale(&DAEMON)? {
        true => &RELOADED,
        false => &DAEMON,
    };
    if !is_ours {
        keep(setup, &conf, is_to_come)?;
    }
    setup.write(&conf, &after, OPEN_FILE, Some(daemon))?;
    setup.service(daemon)
}

fn serves_virtual_users(content: &[u8]) -> bool {
    let found: Vec<_> = settings(content).collect();
    let is_only = |key: &[u8], value: &[u8]| {
        found
            .iter()
            .all(|setting| setting.0 != key || setting.1 == value)
    };
    settings(VIRTUAL_USERS.as_bytes())
        .filter(|setting| !is_of_the_log(setting.0))
        .all(|setting| found.contains(&setting) && is_only(setting.0, setting.1))
        && LISTS_TO_BE_OFF
            .iter()
            .all(|key| is_only(key.as_bytes(), b"NO"))
}

fn is_of_the_log(key: &[u8]) -> bool {
    LOG_KEYS.iter().any(|ours| ours.as_bytes() == key)
}

fn with_the_log(content: &[u8]) -> Vec<u8> {
    let mut after = content.to_vec();
    for (key, value) in settings(VIRTUAL_USERS.as_bytes()) {
        if !is_of_the_log(key) || settings(content).any(|setting| setting.0 == key) {
            continue;
        }
        if !matches!(after.last(), None | Some(b'\n')) {
            after.push(b'\n');
        }
        after.extend_from_slice(&[key, b"=", value, b"\n"].concat());
    }
    after
}

fn settings(content: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    content
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.starts_with(b"#"))
        .filter_map(|line| {
            let start = line
                .iter()
                .position(|byte| !matches!(byte, b' ' | b'\t'..=b'\r'))?;
            let line = &line[start..];
            let end = line
                .iter()
                .position(|byte| *byte == b'=')
                .unwrap_or(line.len());
            Some((&line[..end], line.get(end + 1..).unwrap_or_default()))
        })
}

fn is_of_the_package(setup: &Setup<'_>, conf: &Found) -> Result<bool, Fault> {
    let Some(content) = conf.content() else {
        return Ok(true);
    };
    let args = ["-W", "-f=${Conffiles}\\n", VSFTPD];
    let answer = setup.ask(DPKG_QUERY, &args, FOR_A_QUESTION)?;
    if answer.status.code() == Some(UNKNOWN_PACKAGE) {
        return Ok(false);
    }
    let digest = format!("{:x}", Md5::digest(content));
    let answer = answer.whole()?;
    Ok(answer.out.lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.next() == Some(CONF) && fields.next() == Some(digest.as_str())
    }))
}

fn accepted(setup: &Setup<'_>, conf: &Found, after: &[u8]) -> Result<(), Fault> {
    if conf.content().is_some() && !parsed(setup, CONF)?.status.success() {
        return Err(Fault::refused(
            "vsftpd_check",
            format!(
                "vsftpd refuses {CONF} and gives no reason; compare its lines with man vsftpd.conf"
            ),
        ));
    }
    if conf.content() == Some(after) {
        return Ok(());
    }
    let trial = setup.trial(VIRTUAL_USERS)?;
    match parsed(setup, &trial.path().to_string_lossy())?
        .status
        .success()
    {
        true => Ok(()),
        false => Err(Fault::refused(
            "vsftpd_check",
            format!(
                "the vsftpd of this server refuses the configuration keel has for {CONF}; the setup needs vsftpd 3.0 or newer"
            ),
        )),
    }
}

fn parsed(setup: &Setup<'_>, file: &str) -> Result<Answer, Fault> {
    setup.ask(VSFTPD, &[file, "-v"], FOR_A_QUESTION)
}

fn keep(setup: &mut Setup<'_>, conf: &Found, is_to_come: bool) -> Result<(), Fault> {
    let before: &[u8] = match conf.content() {
        None if is_to_come => b"",
        None => return Ok(()),
        Some(before) => before,
    };
    let kept = setup.file(KEPT)?;
    if kept.content().is_none() {
        setup.write(&kept, before, OPEN_FILE, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use std::sync::{MutexGuard, PoisonError};

    use keel::sdk::serde_json::{self, Value, json};
    use keel::setup::Asked;

    use super::*;
    use crate::setup::tests::ONE_AT_A_TIME;

    const INSTALLER: &str = include_str!("../../../../deploy/install.sh");
    const OF_THE_PACKAGE: &str = "listen=NO\n";
    const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\n";
    const APT_GET: &str = r#"echo "apt-get $1" >>"$here/log"
[ "$1" = install ] || exit 0
printf 'vsftpd\nlibpam-pwdfile\n' >"$here/installed"
cp "$here/package.conf" "$here/etc/vsftpd.conf"
: >"$here/enabled"
: >"$here/active"
"#;
    const DPKG_QUERY_SCRIPT: &str = r#"grep -qx "$3" "$here/installed" 2>/dev/null || exit 1
case $2 in
  *Conffiles*) cat "$here/conffiles" ;;
  *) echo installed ;;
esac
"#;
    const SYSTEMCTL: &str = r#"case $1 in
  is-enabled) [ -e "$here/enabled" ] && echo enabled || echo disabled ;;
  is-active) [ -e "$here/active" ] && echo active || echo inactive ;;
  *)
    echo "$1 $2" >>"$here/log"
    case $1 in
      enable) : >"$here/enabled" ;;
      start | restart)
        rm -f "$here/active"
        [ -e "$here/dies" ] || : >"$here/active"
        ;;
    esac
    ;;
esac
"#;
    const VSFTPD_SCRIPT: &str = r#"[ "$2" = -v ] || exit 3
[ "$1" != /etc/vsftpd.conf ] || [ ! -e "$here/broken" ] || exit 2
[ "$1" = /etc/vsftpd.conf ] || [ ! -e "$here/old" ] || exit 2
"#;
    const CHECK: Asked = Asked {
        check: true,
        json: false,
        turn_on: false,
    };
    const APPLY: Asked = Asked {
        check: false,
        ..CHECK
    };
    const TURN_ON: Asked = Asked {
        turn_on: true,
        ..APPLY
    };

    struct Room {
        temporary: tempfile::TempDir,
        _alone: MutexGuard<'static, ()>,
    }

    impl Room {
        fn empty() -> Self {
            let room = Self {
                _alone: ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner),
                temporary: tempfile::tempdir().unwrap(),
            };
            for folder in ["run", "etc/pam.d"] {
                fs::create_dir_all(room.path(folder)).unwrap();
            }
            for (name, script) in [
                ("apt-get", APT_GET),
                (DPKG_QUERY, DPKG_QUERY_SCRIPT),
                ("systemctl", SYSTEMCTL),
                (VSFTPD, VSFTPD_SCRIPT),
            ] {
                let path = format!("usr/bin/{name}");
                room.put(&path, &(HERE.to_owned() + script));
                fs::set_permissions(room.path(&path), Permissions::from_mode(0o755)).unwrap();
            }
            let ours = fs::metadata(room.path("run")).unwrap();
            room.put("etc/passwd", &format!("root:x:{}:0\n", ours.uid()));
            room.put("etc/group", &format!("root:x:{}:\n", ours.gid()));
            room.put("package.conf", OF_THE_PACKAGE);
            let digest = Md5::digest(OF_THE_PACKAGE);
            let conffiles = format!("\n /etc/ftpusers 0123\n {CONF} {digest:x}\n");
            room.put("conffiles", &conffiles);
            room
        }

        fn with_vsftpd() -> Self {
            let room = Self::empty();
            room.put("installed", "vsftpd\nlibpam-pwdfile\n");
            room.put(CONF, OF_THE_PACKAGE);
            room.put("enabled", "");
            room.put("active", "");
            room
        }

        fn path(&self, path: &str) -> PathBuf {
            self.temporary.path().join(path.trim_start_matches('/'))
        }

        fn put(&self, path: &str, text: &str) {
            let path = self.path(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn add_to_ours(&self, lines: &str) {
            self.put(CONF, &(VIRTUAL_USERS.to_owned() + lines));
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.path(path)).unwrap()
        }

        fn remove(&self, path: &str) {
            fs::remove_file(self.path(path)).unwrap();
        }

        fn run(&self, asked: Asked) -> Result<Vec<String>, Fault> {
            let mut said = Vec::new();
            let mut say = |line: &str| said.push(line.to_owned());
            Setup::new(self.temporary.path(), asked, &mut say).run(steps)?;
            Ok(said)
        }

        fn json(&self) -> Value {
            let before = self.files();
            let mut say = |_: &str| {};
            let mut setup = Setup::new(self.temporary.path(), CHECK, &mut say);
            let answer = setup.answer(steps).unwrap();
            assert_eq!(self.files(), before);
            serde_json::from_str(&answer).unwrap()
        }

        fn files(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
            let (mut files, mut left) = (BTreeMap::new(), vec![self.path("")]);
            while let Some(folder) = left.pop() {
                for entry in fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    if path == self.path("run/keel-setup") {
                        continue;
                    }
                    let found = fs::symlink_metadata(&path).unwrap();
                    let mut bytes = Vec::new();
                    if found.is_dir() {
                        left.push(path.clone());
                    } else {
                        bytes = fs::read(&path).unwrap();
                    }
                    files.insert(path, (found.mode(), bytes));
                }
            }
            files
        }
    }

    fn of_the_installer(file: &str) -> String {
        let start = format!("cat >\"{file}\" <<CONF\n");
        let (_, text) = INSTALLER.split_once(&start).unwrap();
        let (text, _) = text.split_once("CONF\n").unwrap();
        text.replace("$PANEL_FTP_PASSWD", ACCOUNTS)
            .replace("$PANEL_FTP_PAM", "keel-panel-ftp")
            .replace("$PANEL_FTP_USERS", LOGINS)
    }

    #[test]
    fn an_empty_server_gets_what_the_installer_writes_and_a_repeat_changes_nothing() {
        let room = Room::empty();
        assert_eq!(
            room.json(),
            json!({
                "found": [],
                "packages": ["vsftpd", "libpam-pwdfile"],
                "changes": [
                    "install vsftpd libpam-pwdfile",
                    "make /etc/vsftpd",
                    "make /etc/vsftpd/keel",
                    "make /etc/vsftpd/keel-users",
                    "write /etc/vsftpd/keel/keel-panel-passwd",
                    "write /etc/pam.d/keel-panel-ftp",
                    "write /etc/vsftpd.conf.orig",
                    "write /etc/vsftpd.conf",
                    "enable vsftpd.service",
                    "start vsftpd.service",
                ],
                "refusal": null,
            })
        );
        room.run(APPLY).unwrap();
        assert_eq!(room.read(CONF), of_the_installer("$PANEL_FTP_CONF"));
        let pam = of_the_installer("$PANEL_PAM_DIR/$PANEL_FTP_PAM");
        assert_eq!(room.read(PAM), pam);
        assert_eq!(room.read(KEPT), OF_THE_PACKAGE);
        for (path, mode) in [
            (FOLDER, 0o755),
            (PASSWORDS, 0o700),
            (LOGINS, 0o700),
            (ACCOUNTS, 0o600),
            (PAM, 0o644),
        ] {
            let found = fs::metadata(room.path(path)).unwrap().mode();
            assert_eq!(found & 0o7777, mode, "{path}");
        }
        let log = "apt-get update\napt-get install\nrestart vsftpd.service\n";
        assert_eq!(room.read("log"), log);

        room.put(ACCOUNTS, "alice:hash\n");
        let before = room.files();
        for asked in [CHECK, APPLY, TURN_ON] {
            assert_eq!(room.run(asked).unwrap(), ["nothing to change"]);
        }
        assert_eq!(room.files(), before);
    }

    #[test]
    fn a_vsftpd_that_was_switched_off_stays_off_until_it_is_turned_on() {
        let room = Room::with_vsftpd();
        room.remove("enabled");
        room.remove("active");
        room.run(APPLY).unwrap();
        assert_eq!(room.read(CONF), VIRTUAL_USERS);
        assert!(!room.path("log").exists());
        room.run(TURN_ON).unwrap();
        let log = "enable vsftpd.service\nstart vsftpd.service\n";
        assert_eq!(room.read("log"), log);
    }

    #[test]
    fn a_vsftpd_that_dies_of_the_restart_is_an_error_and_a_repeat_starts_it() {
        let room = Room::with_vsftpd();
        room.put("dies", "");
        let died = room.run(APPLY);
        assert!(matches!(died, Err(Fault::Down(_))), "{died:?}");
        room.remove("dies");
        assert_eq!(room.json()["changes"], json!(["start vsftpd.service"]));
        room.run(APPLY).unwrap();
        let log = "restart vsftpd.service\nstart vsftpd.service\n";
        assert_eq!(room.read("log"), log);
    }

    #[test]
    fn a_file_of_keel_with_passive_ports_is_left_as_it_is() {
        let room = Room::with_vsftpd();
        room.add_to_ours(
            "\n \t\n# listen=NO\npasv_min_port=50000\n pasv_max_port=50100\n\x0blisten=YES\nchroot_list_enable=NO\n",
        );
        let before = room.read(CONF);
        room.run(APPLY).unwrap();
        assert_eq!(room.read(CONF), before);
        assert!(room.path(ACCOUNTS).exists());
        assert!(!room.path(KEPT).exists());
        assert!(!room.path("log").exists());
    }

    #[test]
    fn a_file_of_an_earlier_release_gets_the_lines_of_the_log_and_keeps_what_was_added() {
        let (older, log) = VIRTUAL_USERS.split_at(VIRTUAL_USERS.find("xferlog").unwrap());
        for (added, appended) in [
            ("", log),
            ("pasv_min_port=50000", &*format!("\n{log}")),
            ("xferlog_enable=NO\n", "syslog_enable=YES\n"),
            ("syslog_enable=NO\n", "xferlog_enable=YES\n"),
        ] {
            let room = Room::with_vsftpd();
            room.run(APPLY).unwrap();
            room.remove("log");
            let before = older.to_owned() + added;
            room.put(CONF, &before);
            let changes = ["write /etc/vsftpd.conf", "reload vsftpd.service"];
            assert_eq!(room.json()["changes"], json!(changes), "{added}");
            room.run(APPLY).unwrap();
            assert_eq!(room.read(CONF), before + appended);
            assert_eq!(room.read("log"), "reload vsftpd.service\n");
            assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
        }
    }

    #[test]
    fn a_log_that_root_has_switched_off_stays_off() {
        let room = Room::with_vsftpd();
        room.run(APPLY).unwrap();
        let off = VIRTUAL_USERS
            .replace("xferlog_enable=YES", "xferlog_enable=NO")
            .replace("syslog_enable=YES", "syslog_enable=NO");
        room.put(CONF, &off);
        assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
        assert_eq!(room.read(CONF), off);
    }

    #[test]
    fn a_restart_an_earlier_run_did_not_get_to_is_not_replaced_by_a_reload() {
        let room = Room::with_vsftpd();
        room.run(APPLY).unwrap();
        room.remove("log");
        let (older, _) = VIRTUAL_USERS.split_once("xferlog").unwrap();
        room.put(CONF, older);
        room.put("run/keel-setup/vsftpd.service.stale", "");
        room.run(APPLY).unwrap();
        assert_eq!(room.read("log"), "restart vsftpd.service\n");
    }

    #[test]
    fn what_somebody_else_wrote_and_what_vsftpd_refuses_stops_the_setup_before_any_change() {
        type Case = (&'static str, &'static str, fn(&Room));
        let cases: [Case; 8] = [
            ("own_vsftpd_conf", CONF, |room| {
                room.put(CONF, "listen=NO\nssl_enable=YES\n");
            }),
            ("own_vsftpd_conf", CONF, |room| room.remove("installed")),
            ("own_vsftpd_conf", CONF, |room| {
                room.add_to_ours(" \x0bguest_enable=NO\n");
            }),
            ("own_vsftpd_conf", CONF, |room| {
                room.add_to_ours("chroot_list_enable=YES\n");
            }),
            ("own_vsftpd_conf", CONF, |room| {
                room.add_to_ours("listen_ipv6=YES\n");
            }),
            ("own_pam_service", PAM, |room| {
                room.put(PAM, "auth required pam_unix.so\n");
            }),
            ("vsftpd_check", "man vsftpd.conf", |room| {
                room.put("broken", "");
            }),
            ("vsftpd_check", "3.0 or newer", |room| room.put("old", "")),
        ];
        for (key, named, spoil) in cases {
            let room = Room::with_vsftpd();
            spoil(&room);
            let before = room.files();
            let refused = room.run(APPLY).unwrap_err();
            assert!(refused.to_string().contains(named), "{refused}");
            assert_eq!(room.files(), before, "{key}");
            assert_eq!(room.json()["refusal"]["key"], key);
        }
    }
}
