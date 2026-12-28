use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use keel::setup::{Fault, Package, Refresh, Rights, Service, Setup};

const UNIT: &str = "named.service";
const NAMED: Service = Service {
    unit: UNIT,
    refresh: Refresh::Reload,
};
const SERVER: &str = "bind9";
const PACKAGES: [Package; 3] = [
    Package {
        name: SERVER,
        unit: Some(UNIT),
    },
    Package {
        name: "bind9-utils",
        unit: None,
    },
    Package {
        name: "bind9-dnsutils",
        unit: None,
    },
];
const ZONES: &str = "/etc/bind/zones";
const INCLUDES: &str = "/etc/bind/keel";
const INDEX: &str = "/etc/bind/keel/keel-dns-zones.conf";
const NAMED_CONF: &str = "/etc/bind/named.conf";
const NAMED_LOCAL: &str = "/etc/bind/named.conf.local";
const FOLDER: Rights = Rights {
    user: "root",
    group: "bind",
    mode: 0o755,
};
const INDEX_FILE: Rights = Rights {
    user: "root",
    group: "root",
    mode: 0o644,
};
const LOCAL_FILE: Rights = Rights {
    user: "root",
    group: "bind",
    mode: 0o644,
};
const CHECKCONF: &str = "named-checkconf";
const LOADED: &str = ": loaded serial ";
const FOR_THE_ZONES: Duration = Duration::from_secs(60);
const ANY_ZONE: &str =
    "zone \"setup.keel.invalid\" { type static-stub; server-addresses { 127.0.0.1; }; };\n";

pub(crate) fn steps(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let missing = setup.install(&PACKAGES)?;
    let is_to_come = setup.is_check() && missing.contains(&SERVER);
    setup.folder(ZONES, FOLDER)?;
    setup.folder(INCLUDES, FOLDER)?;
    let is_included = is_included(setup, is_to_come)?;
    let index = match setup.text(INDEX)? {
        Some(_) => None,
        None => Some(setup.file(INDEX)?).filter(|index| index.content().is_none()),
    };
    let local = match is_included {
        true => None,
        false => Some(setup.file(NAMED_LOCAL)?),
    };
    if setup.is_check() {
        rehearse(setup, index.is_none(), is_included)?;
    }
    if let Some(index) = index {
        setup.write(&index, b"", INDEX_FILE, None)?;
    }
    let mut written = None;
    if let Some(local) = local {
        let after = with_index(local.content().unwrap_or_default());
        setup.write(&local, &after, LOCAL_FILE, Some(&NAMED))?;
        written = Some((local, after));
    }
    if !setup.is_check()
        && let Err(refused) = accepted(setup, None)
    {
        if let Some((local, written)) = written {
            setup.say(&format!("==> put {NAMED_LOCAL} back as it was"));
            setup.restore(&local, &written)?;
        }
        return Err(refused);
    }
    setup.service(&NAMED)
}

fn is_included(setup: &Setup<'_>, is_to_come: bool) -> Result<bool, Fault> {
    let mut left = vec![NAMED_CONF.to_owned()];
    let mut read = BTreeSet::new();
    while let Some(file) = left.pop() {
        if !file.starts_with('/') || read.contains(&file) {
            continue;
        }
        if let Some(text) = setup.text(&file)? {
            left.extend(included(&text));
        } else if file == NAMED_CONF && is_to_come {
            return Ok(false);
        } else if file == NAMED_CONF {
            return Err(Fault::refused(
                "no_named_conf",
                format!(
                    "BIND is installed and {NAMED_CONF} is not there; put it back and run the setup again"
                ),
            ));
        }
        read.insert(file);
    }
    if read.contains(INDEX) {
        return Ok(true);
    }
    match read.contains(NAMED_LOCAL) {
        true => Ok(false),
        false => Err(Fault::refused(
            "own_named_conf",
            format!(
                "{NAMED_CONF} does not include {NAMED_LOCAL}, so BIND would not see the zones of keel; the setup leaves the file as it is. Add this line to it and run the setup again: include \"{NAMED_LOCAL}\";"
            ),
        )),
    }
}

fn rehearse(setup: &Setup<'_>, has_index: bool, is_included: bool) -> Result<(), Fault> {
    if !setup.has(CHECKCONF) || setup.text(NAMED_CONF)?.is_none() {
        return Ok(());
    }
    if is_included {
        return match has_index {
            true => accepted(setup, None),
            false => Ok(()),
        };
    }
    accepted(setup, None)?;
    let mut text = include_of(NAMED_CONF);
    if has_index {
        text.push_str(&include_of(INDEX));
    }
    text.push_str(ANY_ZONE);
    let trial = setup.trial(&text)?;
    accepted(setup, Some(trial.path()))
}

fn accepted(setup: &Setup<'_>, trial: Option<&Path>) -> Result<(), Fault> {
    let mut args = vec!["-z"];
    let path = trial.map(|trial| trial.to_string_lossy().into_owned());
    args.extend(path.as_deref());
    let answer = setup.ask(CHECKCONF, &args, FOR_THE_ZONES)?;
    if answer.status.success() {
        return Ok(());
    }
    let said: Vec<&str> = answer
        .err
        .lines()
        .chain(answer.out.lines())
        .filter(|line| !line.contains(LOADED))
        .collect();
    let (key, what) = match trial {
        None => (
            "named_check",
            "named-checkconf -z refuses the configuration of BIND",
        ),
        Some(_) => (
            "zones_refused",
            "the configuration of BIND in /etc/bind/named.conf does not take the zones of keel; named-checkconf -z over it and them",
        ),
    };
    Err(Fault::refused(
        key,
        format!("{what}: {}", said.join("\n").trim()),
    ))
}

fn include_of(file: &str) -> String {
    format!("include \"{file}\";\n")
}

fn with_index(before: &[u8]) -> Vec<u8> {
    let mut after = before.to_vec();
    if !matches!(after.last(), None | Some(b'\n')) {
        after.push(b'\n');
    }
    after.extend_from_slice(include_of(INDEX).as_bytes());
    after
}

fn included(text: &str) -> Vec<String> {
    let mut files = Vec::new();
    let mut is_named = false;
    let mut left = text.trim_start();
    while let Some(first) = left.chars().next() {
        left = if first == '#' || left.starts_with("//") {
            past(left, "\n")
        } else if let Some(comment) = left.strip_prefix("/*") {
            past(comment, "*/")
        } else if let Some(quoted) = left.strip_prefix('"') {
            let (inside, rest) = quoted.split_at(end_of(quoted));
            if is_named {
                files.push(inside.to_owned());
            }
            is_named = false;
            rest.strip_prefix('"').unwrap_or(rest)
        } else {
            let is_end = |c: char| c.is_whitespace() || matches!(c, '"' | '#' | '/' | ';');
            let length = left.find(is_end).unwrap_or(left.len());
            let (word, rest) = left.split_at(length.max(first.len_utf8()));
            is_named = word.eq_ignore_ascii_case("include");
            rest
        }
        .trim_start();
    }
    files
}

fn past<'t>(text: &'t str, end: &str) -> &'t str {
    text.split_once(end).map_or("", |(_, rest)| rest)
}

fn end_of(quoted: &str) -> usize {
    let mut is_escaped = false;
    let end = quoted.find(|c: char| {
        let is_end = c == '"' && !is_escaped;
        is_escaped = c == '\\' && !is_escaped;
        is_end
    });
    end.unwrap_or(quoted.len())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use keel::sdk::serde_json::{self, Value, json};
    use keel::setup::Asked;

    use super::*;

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\n";
    const APT_GET: &str = r#"echo "apt-get $1" >>"$here/log"
echo "$*" >>"$here/arguments"
[ -e "$here/$1-fails" ] && exit 1
[ "$1" = install ] || exit 0
printf 'bind9\nbind9-utils\nbind9-dnsutils\n' >"$here/installed"
mkdir -p "$here/etc/bind"
echo 'include "/etc/bind/named.conf.local";' >"$here/etc/bind/named.conf"
echo '// local' >"$here/etc/bind/named.conf.local"
: >"$here/enabled"
: >"$here/active"
"#;
    const DPKG_QUERY: &str = r#"[ -e "$here/status" ] && exec cat "$here/status"
grep -qx "$3" "$here/installed" 2>/dev/null && echo installed || exit 1"#;
    const SYSTEMCTL: &str = r#"case $1 in
  is-enabled) [ -e "$here/masked" ] && echo masked || { [ -e "$here/enabled" ] && echo enabled || echo disabled; } ;;
  is-active) [ -e "$here/active" ] && echo active || echo inactive ;;
  *)
    echo "$1 $2" >>"$here/log"
    [ -e "$here/$1-fails" ] && exit 1
    case $1 in
      enable) : >"$here/enabled" ;;
      start) : >"$here/active" ;;
    esac
    ;;
esac
"#;
    const CHECKCONF_SCRIPT: &str = r#"refuse() { echo "zone a/IN: loaded serial 1"; echo "$1"; exit 1; }
[ -e "$here/broken" ] && refuse "named.conf:1: broken"
[ -n "$2" ] && [ -e "$here/views" ] && grep -q setup.keel.invalid "$2" && refuse "all zones must be in views"
[ -e "$here/late" ] && grep -q keel "$here/etc/bind/named.conf.local" && refuse "named.conf.local:2: late"
exit 0
"#;
    const CONF: &str = "// include \"/etc/bind/keel/keel-dns-zones.conf\";\ninclude \"/etc/bind/named.conf.local\";\n";
    const LINE: &str = "include \"/etc/bind/keel/keel-dns-zones.conf\";\n";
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
            fs::create_dir(room.path("run")).unwrap();
            for (name, script) in [
                ("apt-get", APT_GET),
                ("dpkg-query", DPKG_QUERY),
                ("systemctl", SYSTEMCTL),
                (CHECKCONF, CHECKCONF_SCRIPT),
            ] {
                let path = format!("usr/bin/{name}");
                room.put(&path, &(HERE.to_owned() + script));
                fs::set_permissions(room.path(&path), Permissions::from_mode(0o755)).unwrap();
            }
            let ours = fs::metadata(room.path("run")).unwrap();
            room.put("etc/passwd", &format!("root:x:{}:0\n", ours.uid()));
            let gid = ours.gid();
            room.put("etc/group", &format!("root:x:{gid}:\nbind:x:{gid}:\n"));
            room
        }

        fn with_bind() -> Self {
            let room = Self::empty();
            room.put("installed", "bind9\nbind9-utils\nbind9-dnsutils\n");
            room.put(NAMED_CONF, CONF);
            room.put(NAMED_LOCAL, "zone \"a\" { };");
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
                    let found = fs::symlink_metadata(&path).unwrap();
                    let mut bytes = Vec::new();
                    if path == self.path("run/keel-setup") {
                        continue;
                    } else if found.is_dir() {
                        left.push(path.clone());
                    } else if found.is_file() {
                        bytes = fs::read(&path).unwrap();
                    }
                    files.insert(path, (found.mode(), bytes));
                }
            }
            files
        }
    }

    #[test]
    fn an_empty_server_gets_bind_and_the_include_and_a_repeat_changes_nothing() {
        let room = Room::empty();
        let answer = room.json();
        assert_eq!(
            answer,
            json!({
                "found": [],
                "packages": ["bind9", "bind9-utils", "bind9-dnsutils"],
                "changes": [
                    "install bind9 bind9-utils bind9-dnsutils",
                    "make /etc/bind/zones",
                    "make /etc/bind/keel",
                    "write /etc/bind/keel/keel-dns-zones.conf",
                    "write /etc/bind/named.conf.local",
                    "enable named.service",
                    "start named.service",
                ],
                "refusal": null,
            })
        );
        room.run(APPLY).unwrap();
        assert_eq!(room.read(NAMED_LOCAL), format!("// local\n{LINE}"));
        assert_eq!(room.read(INDEX), "");
        for (path, mode) in [(ZONES, 0o755), (INCLUDES, 0o755), (INDEX, 0o644)] {
            let found = fs::metadata(room.path(path)).unwrap().mode();
            assert_eq!(found & 0o7777, mode, "{path}");
        }
        let log = "apt-get update\napt-get install\nreload named.service\n";
        assert_eq!(room.read("log"), log);
        let arguments = room.read("arguments");
        let install = arguments.lines().last().unwrap();
        assert!(
            install.contains(" -o DPkg::Lock::Timeout=300 "),
            "{install}"
        );

        room.put(INDEX, "zones of the panel");
        let before = room.files();
        for asked in [CHECK, APPLY, TURN_ON] {
            assert_eq!(room.run(asked).unwrap(), ["nothing to change"]);
        }
        assert_eq!(room.files(), before);
        assert_eq!(room.json()["changes"], json!([]));
    }

    #[test]
    fn a_running_bind_keeps_its_configuration_and_is_reloaded_until_that_succeeds() {
        let room = Room::with_bind();
        room.put("reload-fails", "");
        let refused = room.run(APPLY);
        assert!(matches!(refused, Err(Fault::Failed { .. })), "{refused:?}");
        let local = format!("zone \"a\" {{ }};\n{LINE}");
        assert_eq!(room.read(NAMED_LOCAL), local);
        room.remove("reload-fails");
        assert_eq!(room.json()["changes"], json!(["reload named.service"]));
        room.run(APPLY).unwrap();
        assert_eq!(room.read(NAMED_LOCAL), local);
        assert_eq!(room.read("log"), "reload named.service\n".repeat(2));
        assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
    }

    #[test]
    fn a_bind_that_was_switched_off_stays_off_until_it_is_turned_on() {
        let room = Room::with_bind();
        room.remove("enabled");
        room.remove("active");
        let said = room.run(APPLY).unwrap();
        let note = "named.service does not run and is left so";
        assert!(said.iter().any(|line| line.contains(note)), "{said:?}");
        assert!(!room.path("log").exists());
        room.run(TURN_ON).unwrap();
        assert_eq!(
            room.read("log"),
            "enable named.service\nstart named.service\n"
        );
    }

    #[test]
    fn a_bind_that_is_wired_through_a_link_needs_no_change() {
        let room = Room::with_bind();
        room.run(APPLY).unwrap();
        let elsewhere = room.path("etc/bind/elsewhere");
        fs::rename(room.path(NAMED_LOCAL), &elsewhere).unwrap();
        symlink(&elsewhere, room.path(NAMED_LOCAL)).unwrap();
        let before = room.files();
        for asked in [CHECK, APPLY] {
            assert_eq!(room.run(asked).unwrap(), ["nothing to change"]);
        }
        assert_eq!(room.files(), before);
    }

    #[test]
    fn an_update_that_failed_does_not_start_a_bind_that_came_after_it() {
        let room = Room::empty();
        room.put("update-fails", "");
        let refused = room.run(APPLY);
        assert!(matches!(refused, Err(Fault::Failed { .. })), "{refused:?}");
        room.put("installed", "bind9\nbind9-utils\nbind9-dnsutils\n");
        room.put(NAMED_CONF, CONF);
        room.put("enabled", "");
        room.run(APPLY).unwrap();
        assert!(!room.path("active").exists());
    }

    #[test]
    fn only_a_package_that_was_not_there_brings_its_service_up() {
        for (status, is_brought) in [
            ("not-installed", true),
            ("config-files", true),
            ("unpacked", false),
            ("half-configured", false),
            ("triggers-pending", false),
        ] {
            let room = Room::with_bind();
            room.remove("enabled");
            room.remove("active");
            room.put("status", status);
            let script = room.read("usr/bin/apt-get");
            let script = script.replace(": >\"$here/enabled\"\n: >\"$here/active\"\n", "");
            room.put("usr/bin/apt-get", &script);
            room.run(APPLY).unwrap();
            assert!(room.read("log").contains("apt-get install"), "{status}");
            assert_eq!(room.path("active").exists(), is_brought, "{status}");
        }
    }

    #[test]
    fn a_start_that_failed_is_repeated_and_one_switched_off_after_it_is_not() {
        for is_switched_off in [false, true] {
            let room = Room::empty();
            let script = room.read("usr/bin/apt-get");
            let script = script.replace(": >\"$here/active\"\n", "");
            room.put("usr/bin/apt-get", &script);
            room.put("start-fails", "");
            let refused = room.run(APPLY);
            assert!(matches!(refused, Err(Fault::Failed { .. })), "{refused:?}");
            room.remove("start-fails");
            if is_switched_off {
                room.remove("enabled");
            }
            room.run(APPLY).unwrap();
            assert_eq!(room.path("active").exists(), !is_switched_off);
        }
    }

    #[test]
    fn what_cannot_be_prepared_is_refused_before_anything_changes() {
        type Case = (&'static str, &'static str, fn(&Room));
        let cases: [Case; 9] = [
            ("not_debian", "apt-get", |room| {
                room.remove("usr/bin/apt-get")
            }),
            ("not_a_folder", INCLUDES, |room| room.put(INCLUDES, "")),
            ("not_plain", NAMED_LOCAL, |room| {
                room.remove(NAMED_LOCAL);
                symlink(room.path("etc/group"), room.path(NAMED_LOCAL)).unwrap();
            }),
            ("not_plain", INDEX, |room| {
                fs::create_dir_all(room.path(INDEX)).unwrap();
            }),
            ("no_named_conf", NAMED_CONF, |room| room.remove(NAMED_CONF)),
            ("own_named_conf", NAMED_CONF, |room| {
                room.put(NAMED_CONF, "options { };\n");
            }),
            ("named_check", "named.conf:1: broken", |room| {
                room.put("broken", "")
            }),
            ("zones_refused", "all zones must be in views", |room| {
                room.put("views", "");
            }),
            ("masked", "systemctl unmask named.service", |room| {
                room.remove("installed");
                room.put("masked", "");
            }),
        ];
        for (key, named, spoil) in cases {
            let room = Room::with_bind();
            spoil(&room);
            let before = room.files();
            let refused = room.run(APPLY).unwrap_err();
            assert!(refused.to_string().contains(named), "{refused}");
            assert!(!refused.to_string().contains(LOADED), "{refused}");
            assert_eq!(room.files(), before, "{key}");
            let answer = room.json();
            assert_eq!(answer["refusal"]["key"], key);
            assert_eq!(answer["packages"], json!([]));
        }
    }

    #[test]
    fn a_configuration_refused_after_the_include_is_put_back() {
        for has_local in [true, false] {
            let room = Room::with_bind();
            room.put("late", "");
            let mut before = None;
            if has_local {
                before = Some(room.read(NAMED_LOCAL));
            } else {
                room.remove(NAMED_LOCAL);
            }
            let refused = room.run(APPLY).unwrap_err();
            assert!(refused.to_string().contains("late"), "{refused}");
            let after = fs::read_to_string(room.path(NAMED_LOCAL)).ok();
            assert_eq!(after, before);
            assert!(!room.path("log").exists());
        }
    }

    #[test]
    fn an_include_is_told_from_a_comment_and_from_a_text() {
        let text = concat!(
            "# include \"/a\";\n// include \"/b\";\n/* include \"/c\";\n*/ INCLUDE\t\"/d\";\n",
            "key \"include\" { secret \"x\\\" include \"; };include/**/\"/e\";",
            "file \"/f\"; include \"/g"
        );
        assert_eq!(included(text), ["/d", "/e", "/g"]);
    }
}
