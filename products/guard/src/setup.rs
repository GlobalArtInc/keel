use std::fmt::Display;
use std::time::Duration;

use keel::agent::{self, Policy as HostPolicy};
use keel::setup::{Fault, Package, Refresh, Rights, Service, Setup};
use keel_guard_agent::Release;
use keel_guard_firewall::Policy;

use crate::section::{self, OWN};

const PACKAGES: [Package; 1] = [Package {
    name: "nftables",
    unit: None,
}];
const AGENT: Service = Service {
    unit: "keel-privileged.service",
    refresh: Refresh::Restart,
};
const KEPT: &str = "/etc/keel/agent.yaml.before-guard";
const OS_RELEASE: &str = "/etc/os-release";
const UNIT: &str = "keel-guard.service";
const UNIT_FILE: &str = "/etc/systemd/system/keel-guard.service";
const UNIT_TEXT: &str = include_str!("../../../deploy/systemd/keel-guard.service");
const PRIVATE: Rights = Rights {
    user: "root",
    group: "root",
    mode: 0o600,
};
const PUBLIC: Rights = Rights {
    mode: 0o644,
    ..PRIVATE
};
const SYSTEMCTL: &str = "systemctl";
const FOR_SYSTEMD: Duration = Duration::from_secs(60);

pub(crate) fn steps(setup: &mut Setup<'_>) -> Result<(), Fault> {
    is_proven(setup)?;
    let policy = setup.file(agent::POLICY)?;
    let before = policy
        .content()
        .and_then(|before| std::str::from_utf8(before).ok())
        .ok_or_else(|| {
            let detail = format!(
                "{} is not there or is not a text; the agent works by it, so install keel first",
                agent::POLICY
            );
            Fault::refused("policy", detail)
        })?;
    let after = with_section(setup, before)?;
    setup.install(&PACKAGES)?;
    unit(setup)?;
    if let Some(after) = after {
        let kept = setup.file(KEPT)?;
        setup.write(&kept, before.as_bytes(), PRIVATE, None)?;
        setup.write(&policy, after.as_bytes(), PRIVATE, Some(&AGENT))?;
    }
    setup.service(&AGENT)
}

fn is_proven(setup: &Setup<'_>) -> Result<(), Fault> {
    let text = setup.text(OS_RELEASE)?.unwrap_or_default();
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .map_or("", |value| value.trim_matches(['"', '\'']))
            .to_owned()
    };
    let release = Release {
        id: field("ID"),
        version: field("VERSION_ID"),
        name: field("PRETTY_NAME"),
    };
    if release.is_proven() {
        return Ok(());
    }
    let name = match release.name.as_str() {
        "" => "a system that does not name itself",
        name => name,
    };
    Err(Fault::refused(
        "not_debian",
        format!("the firewall is proven on Debian 13 alone, and this server runs {name}"),
    ))
}

fn with_section(setup: &Setup<'_>, before: &str) -> Result<Option<String>, Fault> {
    let host = loaded(setup, before)?.map_err(refused("policy"))?;
    if let Some(class) = host.class(OWN, OWN) {
        Policy::parse(class).map_err(refused("section"))?;
        return Ok(None);
    }
    let after = section::added(before).map_err(refused("policy_layout"))?;
    let host = loaded(setup, &after)?.map_err(refused("new_policy"))?;
    let class = host.class(OWN, OWN).ok_or_else(|| {
        Fault::refused(
            "new_policy",
            "the policy with the section of guard does not name its class",
        )
    })?;
    Policy::parse(class).map_err(refused("new_policy"))?;
    Ok(Some(after))
}

fn refused<E: Display>(key: &'static str) -> impl FnOnce(E) -> Fault {
    move |error| Fault::refused(key, error.to_string())
}

fn loaded(setup: &Setup<'_>, text: &str) -> Result<Result<HostPolicy, agent::PolicyError>, Fault> {
    let trial = setup.trial(text)?;
    Ok(HostPolicy::load(trial.path()))
}

fn unit(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let state = setup.ask(SYSTEMCTL, &["is-enabled", UNIT], FOR_SYSTEMD)?;
    let state = state.out.trim().to_owned();
    if state.starts_with("masked") {
        return Err(Fault::refused(
            "masked",
            format!(
                "{UNIT} is masked, so the rules would not be loaded when the server starts; run systemctl unmask {UNIT} and the setup again"
            ),
        ));
    }
    let file = setup.file(UNIT_FILE)?;
    let is_new = setup.write(&file, UNIT_TEXT.as_bytes(), PUBLIC, None)?;
    if state != "enabled" {
        if setup.plan(&format!("enable {UNIT}")) {
            setup.done(SYSTEMCTL, &["daemon-reload"], FOR_SYSTEMD)?;
            setup.done(SYSTEMCTL, &["enable", UNIT], FOR_SYSTEMD)?;
        }
    } else if is_new && !setup.is_check() {
        setup.done(SYSTEMCTL, &["daemon-reload"], FOR_SYSTEMD)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use keel::sdk::serde_json::{self, Value, json};
    use keel::setup::Asked;

    use super::*;

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\n";
    const APT_GET: &str = r#"echo "apt-get $1" >>"$here/log"
[ "$1" = install ] && : >"$here/nftables"
exit 0
"#;
    const DPKG_QUERY: &str = r#"[ -e "$here/nftables" ] && echo installed || exit 1"#;
    const SYSTEMCTL_SCRIPT: &str = r#"case $1 in
  is-enabled)
    case $2 in
      keel-privileged.service) echo enabled ;;
      *) cat "$here/state" 2>/dev/null || echo not-found ;;
    esac
    ;;
  is-active) echo active ;;
  *)
    echo "$1 $2" >>"$here/log"
    [ "$1" = enable ] && echo enabled >"$here/state"
    ;;
esac
exit 0
"#;
    const DEBIAN: &str =
        "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nVERSION_ID=\"13\"\nID=debian\n";
    const SHIPPED: &str = include_str!("../../../deploy/agent.yaml");
    const CHECK: Asked = Asked {
        check: true,
        json: false,
        turn_on: false,
    };
    const APPLY: Asked = Asked {
        check: false,
        ..CHECK
    };

    struct Room {
        temporary: tempfile::TempDir,
        _alone: MutexGuard<'static, ()>,
    }

    impl Room {
        fn new(policy: &str) -> Self {
            let room = Self {
                _alone: ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner),
                temporary: tempfile::tempdir().unwrap(),
            };
            for folder in ["run", "etc/systemd/system"] {
                fs::create_dir_all(room.path(folder)).unwrap();
            }
            for (name, script) in [
                ("apt-get", APT_GET),
                ("dpkg-query", DPKG_QUERY),
                (SYSTEMCTL, SYSTEMCTL_SCRIPT),
            ] {
                let path = format!("usr/bin/{name}");
                room.put(&path, &(HERE.to_owned() + script));
                fs::set_permissions(room.path(&path), Permissions::from_mode(0o755)).unwrap();
            }
            let ours = fs::metadata(room.path("run")).unwrap();
            room.put("etc/passwd", &format!("root:x:{}:0\n", ours.uid()));
            room.put("etc/group", &format!("root:x:{}:\n", ours.gid()));
            room.put(OS_RELEASE, DEBIAN);
            room.put(agent::POLICY, policy);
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

        fn run(&self) -> Result<Vec<String>, Fault> {
            let mut said = Vec::new();
            let mut say = |line: &str| said.push(line.to_owned());
            Setup::new(self.temporary.path(), APPLY, &mut say).run(steps)?;
            Ok(said)
        }

        fn json(&self) -> Value {
            let mut say = |_: &str| {};
            let answer = Setup::new(self.temporary.path(), CHECK, &mut say).answer(steps);
            serde_json::from_str(&answer.unwrap()).unwrap()
        }

        fn refusal(&self) -> String {
            let key = self.json()["refusal"]["key"].as_str().unwrap().to_owned();
            assert!(matches!(self.run(), Err(Fault::Refused { .. })), "{key}");
            assert!(!self.path("log").exists(), "{key}");
            assert!(!self.path(UNIT_FILE).exists(), "{key}");
            key
        }
    }

    #[test]
    fn a_server_gets_the_package_the_unit_and_the_section_and_a_repeat_changes_nothing() {
        let room = Room::new(SHIPPED);
        let answer = room.json();
        assert_eq!(answer["packages"], json!(["nftables"]));
        assert_eq!(answer["refusal"], Value::Null);
        assert_eq!(room.read(agent::POLICY), SHIPPED);
        assert!(!room.path(UNIT_FILE).exists() && !room.path("log").exists());
        room.run().unwrap();
        assert_eq!(room.read(agent::POLICY), section::added(SHIPPED).unwrap());
        assert_eq!(room.read(KEPT), SHIPPED);
        assert_eq!(
            fs::metadata(room.path(KEPT)).unwrap().mode() & 0o7777,
            0o600
        );
        assert_eq!(room.read(UNIT_FILE), UNIT_TEXT);
        let log = room.read("log");
        assert_eq!(
            log.lines().collect::<Vec<_>>(),
            [
                "apt-get update",
                "apt-get install",
                "daemon-reload ",
                "enable keel-guard.service",
                "restart keel-privileged.service",
            ]
        );
        assert_eq!(room.run().unwrap(), ["nothing to change"]);
        assert_eq!(room.json()["changes"], json!([]));
        assert_eq!(room.read("log"), log);
    }

    #[test]
    fn a_section_root_wrote_stays_as_it_is() {
        let shipped = section::added(SHIPPED).unwrap();
        let policy = shipped
            .replace("firewall: manage", "firewall: watch")
            .replace("always_from: []", "always_from: [192.0.2.0/24]");
        assert_ne!(policy, shipped);
        let room = Room::new(&policy);
        room.run().unwrap();
        assert_eq!(room.read(agent::POLICY), policy);
        assert!(!room.path(KEPT).exists());
        assert!(!room.read("log").contains("restart"));
    }

    #[test]
    fn what_the_setup_does_not_understand_is_refused_before_anything_changes() {
        let shipped = section::added(SHIPPED).unwrap();
        for (policy, key) in [
            ("policy: [\n".to_owned(), "policy"),
            (
                "policy: { products: { dns: { drop_in_prefix: keel-dns- } } }\n".to_owned(),
                "policy_layout",
            ),
            (
                shipped.replace("firewall: manage", "firewall: open"),
                "section",
            ),
            (
                shipped.replace("always_from: []", "always_from: [\"::ffff:192.0.2.0/120\"]"),
                "section",
            ),
        ] {
            assert_eq!(Room::new(&policy).refusal(), key, "{policy}");
        }
        let room = Room::new(SHIPPED);
        fs::remove_file(room.path(agent::POLICY)).unwrap();
        assert_eq!(room.refusal(), "policy");
        drop(room);
        let room = Room::new(SHIPPED);
        room.put(OS_RELEASE, "ID=debian\nVERSION_ID=\"12\"\n");
        assert_eq!(room.refusal(), "not_debian");
    }
}
