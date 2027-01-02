use std::fmt::Display;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use keel::agent::{self, Policy as HostPolicy};
use keel::prelude::CheckStatus;
use keel::sdk::serde_json::{self, Value, json};
use keel::setup::{Asked, Fault, Package, Refresh, Rights, Say, Service, Setup};
use keel_vm_agent::Parts;
use keel_vm_agent::checks::{self, EVERY_PACKAGE, Installed, Residents};
use keel_vm_agent::policy::{BridgePolicy, NodePolicy};

use crate::bridges;
use crate::section::{self, BRIDGES, OWN, STORAGES};

const PACKAGES: [Package; 10] = [
    package(LIBVIRT),
    package("libvirt-daemon-driver-qemu"),
    package("libvirt-clients"),
    package("qemu-system-x86"),
    package("qemu-utils"),
    package("ovmf"),
    package("apparmor"),
    package("nftables"),
    package("xfsprogs"),
    package("openssh-client"),
];
const LIBVIRT: &str = "libvirt-daemon";
const AGENT: Service = Service {
    unit: "keel-privileged.service",
    refresh: Refresh::Restart,
};
const DAEMON: &str = "libvirtd.service";
const RESTARTED: &str = "restart libvirtd.service";
const STARTED_TOO_OFTEN: &str = "start-limit-hit";
const FORGET_THE_STARTS: [&str; 5] = [
    "reset-failed",
    DAEMON,
    "libvirtd.socket",
    "libvirtd-ro.socket",
    "libvirtd-admin.socket",
];
const GUESTS: &str = "libvirt-guests.service";
const ASKS_THE_GUESTS: &str = "keel-vm-guests.service";
const UNIT: &str = "/etc/systemd/system/keel-vm-guests.service";
const UNIT_TEXT: &str = include_str!("../../../deploy/systemd/keel-vm-guests.service");
const DROP_INS: &str = "/etc/systemd/system/keel-vm-guests.service.d";
const DROP_IN: &str = "/etc/systemd/system/keel-vm-guests.service.d/keel-vm-storages.conf";
const FROM_THE_NETWORK: [&str; 2] = ["libvirtd-tcp.socket", "libvirtd-tls.socket"];
const KEPT: &str = "/etc/keel/agent.yaml.before-vm";
const OS_RELEASE: &str = "/etc/os-release";
const MOUNTS: &str = "/proc/self/mountinfo";
const VOLUMES: &str = "var/lib/keel-vm";
const LOCKS: &str = "run/keel-setup";
const INSTALLED: &str = "run/keel-setup/libvirtd.service.installed";
const CLOSED: &str = "run/keel-setup/libvirtd.service.closed";
const OF_PROXMOX: [&str; 2] = ["pve-manager", "proxmox-ve"];
const SETTINGS_OF_PROXMOX: &str = "/etc/pve";
const SUITE: &str = "trixie-backports";
const LISTS: &str = "/etc/apt/sources.list.d";
const SOURCE: &str = "/etc/apt/sources.list.d/keel-vm.sources";
const SOURCE_TEXT: &str = "Types: deb
URIs: http://deb.debian.org/debian
Suites: trixie-backports
Components: main
Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg
";
const OFF: [&str; 6] = ["no", "false", "off", "without", "disable", "0"];
const PIN: &str = "/etc/apt/preferences.d/keel-vm";
const PIN_TEXT: &str = "Package: src:libvirt src:qemu src:seabios
Pin: release n=trixie-backports
Pin-Priority: 500
";
const PRIVATE: Rights = Rights {
    user: "root",
    group: "root",
    mode: 0o600,
};
const PUBLIC: Rights = Rights {
    mode: 0o644,
    ..PRIVATE
};
const OPEN: Rights = Rights {
    mode: 0o755,
    ..PRIVATE
};
const PASSED_THROUGH: Rights = Rights {
    mode: 0o711,
    ..PRIVATE
};
const SYSTEMCTL: &str = "systemctl";
const APT_GET: &str = "apt-get";
const FOR_A_PROGRAM: Duration = Duration::from_secs(120);
const FOR_THE_LISTS: Duration = Duration::from_secs(10 * 60);
const FOR_THE_CHECKS: Duration = Duration::from_secs(20);
const ASK_AGAIN: Duration = Duration::from_secs(1);
const NAMED: usize = 5;
const DETAIL: usize = 4 << 10;
const ANSWER: usize = 16 << 10;

#[derive(Clone, Debug, Default)]
pub(crate) struct Wanted {
    pub(crate) source: bool,
    pub(crate) storages: Vec<(String, PathBuf)>,
    pub(crate) bridges: Vec<(String, BridgePolicy)>,
}

pub(crate) struct Work<'a> {
    pub(crate) base: &'a Path,
    pub(crate) parts: Parts,
    pub(crate) patience: Duration,
    pub(crate) wanted: Wanted,
}

#[derive(Default)]
struct Outcome {
    policy: Option<NodePolicy>,
    failing: Vec<String>,
}

const fn package(name: &'static str) -> Package {
    Package { name, unit: None }
}

impl Work<'_> {
    pub(crate) fn perform(&self, asked: Asked, say: Say<'_>) -> Result<(), Fault> {
        let _alone = match asked.check {
            true => None,
            false => Some(self.rehearsed()?),
        };
        let mut setup = Setup::new(self.base, asked, say);
        let outcome = self.steps(&mut setup)?;
        let is_same = told(&mut setup)?["changes"] == json!([]);
        if !outcome.failing.is_empty() {
            let failing = outcome.failing.join(", ");
            setup.say(&format!(
                "the server is not ready for machines yet: {failing}"
            ));
        }
        setup.say(match (is_same, asked.check) {
            (true, _) => "nothing to change",
            (false, true) => "nothing is changed: this was a check",
            (false, false) => "what this command does is done",
        });
        let broken: Vec<&str> = outcome
            .failing
            .iter()
            .map(String::as_str)
            .filter(|id| ![STORAGES, BRIDGES].contains(id))
            .collect();
        match broken.is_empty() {
            true => Ok(()),
            false => Err(Fault::refused(
                "not_ready",
                format!(
                    "the server does not run machines, and neither a volume nor a bridge would change that: {}",
                    broken.join(", ")
                ),
            )),
        }
    }

    pub(crate) fn answer(&self, say: Say<'_>) -> Result<String, Fault> {
        let asked = Asked {
            check: true,
            json: true,
            turn_on: false,
        };
        let mut setup = Setup::new(self.base, asked, say);
        let done = self.steps(&mut setup);
        let mut answer = told(&mut setup)?;
        let policy = match done {
            Ok(outcome) => outcome.policy,
            Err(Fault::Refused { key, detail }) => {
                let detail: String = detail.chars().take(DETAIL).collect();
                answer["refusal"] = json!({ "key": key, "detail": detail });
                (answer["packages"], answer["changes"]) = (json!([]), json!([]));
                None
            }
            Err(fault) => return Err(fault),
        };
        let storages = policy.iter().flat_map(|policy| &policy.storages);
        let storages = storages.map(|(name, path)| {
            let room = self.parts.facts.storage(path);
            json!({ "name": name, "path": path, "freeMib": room.free_mib, "totalMib": room.total_mib })
        });
        answer[STORAGES] = storages.collect();
        let bridges = policy.iter().flat_map(|policy| &policy.bridges);
        let bridges = bridges.map(|(name, bridge)| {
            json!({ "name": name, "untagged": bridge.untagged, "vlans": vlans(bridge) })
        });
        answer[BRIDGES] = bridges.collect();
        let answer = answer.to_string();
        match answer.len() < ANSWER {
            true => Ok(answer),
            false => Err(Fault::TooMuch),
        }
    }

    fn rehearsed(&self) -> Result<File, Fault> {
        let alone = locked(&self.base.join(LOCKS))?;
        let asked = Asked {
            check: true,
            ..Asked::default()
        };
        let mut quiet = |_: &str| {};
        self.steps(&mut Setup::new(self.base, asked, &mut quiet))?;
        Ok(alone)
    }

    fn steps(&self, setup: &mut Setup<'_>) -> Result<Outcome, Fault> {
        is_proven(setup)?;
        if !self.parts.facts.kvm() {
            return Err(Fault::refused("no_virtualization", checks::NO_KVM));
        }
        let file = setup.file(agent::POLICY)?;
        let before = file
            .content()
            .and_then(|before| std::str::from_utf8(before).ok())
            .ok_or_else(|| {
                let detail = format!(
                    "{} is not there or is not a text; the agent works by it, so install keel first",
                    agent::POLICY
                );
                Fault::refused("policy", detail)
            })?;
        let host = loaded(setup, before)?.map_err(refused("policy"))?;
        let class = host.class(OWN, OWN);
        let policy = NodePolicy::read(class.unwrap_or(&json!({})));
        let policy = policy.map_err(|error| Fault::refused("section", error.detail()))?;
        if self.wanted.source {
            source(setup)?;
            if !setup.is_check() {
                accepted(setup, "apt-cache", &["policy", LIBVIRT], FOR_A_PROGRAM)?;
            }
            return Ok(Outcome::default());
        }
        let found = installed(setup)?;
        if let Some(old) = found.libvirt.as_ref().filter(|old| !checks::is_recent(old)) {
            return Err(old_libvirt(old));
        }
        let is_new = found.libvirt.is_none() || setup.look(INSTALLED)?.is_some();
        if !is_new {
            self.residents(&policy)?;
        }
        let mut after = policy.clone();
        let entries = self.extended(setup, &mut after)?;
        let text =
            section::with(before, class.is_some(), &entries).map_err(refused("policy_layout"))?;
        let host = loaded(setup, &text)?.map_err(refused("new_policy"))?;
        let class = host.class(OWN, OWN).unwrap_or(&Value::Null);
        match NodePolicy::read(class) {
            Ok(read) if read == after => {}
            Ok(_) => {
                return Err(Fault::refused(
                    "new_policy",
                    "the policy with the new section does not read back as it was meant",
                ));
            }
            Err(error) => return Err(Fault::refused("new_policy", error.detail())),
        }

        source(setup)?;
        self.packages(setup, is_new)?;
        if is_new && setup.plan(RESTARTED) {
            restarted(setup)?;
            self.unmark(INSTALLED)?;
        }
        if !is_new || !setup.is_check() {
            let residents = self.residents(&policy)?;
            self.services(setup, &policy, &residents)?;
        } else {
            setup.plan(&format!("turn {GUESTS} off"));
            setup.plan("hold the packages of libvirt and QEMU");
        }
        asks_the_guests(setup, &after)?;
        self.prepared(setup, &after)?;
        if text != before {
            let kept = setup.file(KEPT)?;
            if kept.content().is_none() {
                setup.write(&kept, before.as_bytes(), PRIVATE, None)?;
            }
            setup.write(&file, text.as_bytes(), PRIVATE, Some(&AGENT))?;
        }
        setup.refresh(&AGENT)?;
        self.left(setup, after)
    }

    fn packages(&self, setup: &mut Setup<'_>, is_new: bool) -> Result<(), Fault> {
        if is_new && !setup.is_check() {
            self.mark(INSTALLED)?;
        }
        let Err(fault) = setup.install_after(&PACKAGES, |setup, _| offered(setup)) else {
            return Ok(());
        };
        if setup.is_check() {
            return Err(fault);
        }
        if installed(setup).is_ok_and(|now| now.libvirt.is_none()) {
            self.unmark(INSTALLED)?;
        }
        if matches!(fault, Fault::Failed { program, .. } if program == APT_GET) {
            accepted(setup, APT_GET, &["update", "--quiet"], FOR_THE_LISTS)?;
        }
        Err(fault)
    }

    fn mark(&self, name: &str) -> Result<(), Fault> {
        let mark = self.base.join(name);
        File::create(&mark).map(drop).map_err(at(&mark))
    }

    fn unmark(&self, name: &str) -> Result<(), Fault> {
        let mark = self.base.join(name);
        match fs::remove_file(&mark) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(at(&mark)(error)),
            _ => Ok(()),
        }
    }

    fn residents(&self, policy: &NodePolicy) -> Result<Residents, Fault> {
        let begun = Instant::now();
        loop {
            match checks::residents(&self.parts, policy) {
                Ok(found) => return Ok(found),
                Err(_) if begun.elapsed() < self.patience => thread::sleep(ASK_AGAIN),
                Err(error) => {
                    return Err(Fault::refused(
                        "libvirt_silent",
                        format!(
                            "libvirt is installed, and whose machines it keeps is not known: {}; KeelVM asks it at {}: look at systemctl status {DAEMON}, run systemctl restart {DAEMON}, which leaves the machines running, and this command again",
                            error.detail(),
                            policy.hypervisor.display()
                        ),
                    ));
                }
            }
        }
    }

    fn extended(
        &self,
        setup: &mut Setup<'_>,
        after: &mut NodePolicy,
    ) -> Result<Vec<(&'static str, String)>, Fault> {
        let mut entries = Vec::new();
        for (name, path) in &self.wanted.storages {
            let entry = storage_entry(name, path);
            let there = after.storages.get(name);
            if !is_new(there.map(|there| storage_entry(name, there)), &entry)? {
                continue;
            }
            after.storages.insert(name.clone(), path.clone());
            checks::fits(&self.parts, after, name).map_err(|error| unfit(name, path, &error))?;
            entries.push((STORAGES, entry));
        }
        if self.wanted.storages.is_empty() {
            for (name, path) in self.mounted(setup)? {
                let is_apart =
                    |known: &PathBuf| !path.starts_with(known) && !known.starts_with(&path);
                if after.storages.contains_key(&name) || !after.storages.values().all(is_apart) {
                    continue;
                }
                let mut whole = after.clone();
                whole.storages.insert(name.clone(), path.clone());
                let fits = NodePolicy::read(&json!({ STORAGES: { &name: &path } }))
                    .and_then(|_| checks::fits(&self.parts, &whole, &name));
                match fits {
                    Ok(()) => {
                        *after = whole;
                        entries.push((STORAGES, storage_entry(&name, &path)));
                    }
                    Err(error) => {
                        let left = unfit(&name, &path, &error);
                        setup.say(&format!("{left}; it is left as it is"));
                    }
                }
            }
        }
        for (name, bridge) in &self.wanted.bridges {
            let entry = bridge_entry(name, bridge);
            let there = after.bridges.get(name);
            if !is_new(there.map(|there| bridge_entry(name, there)), &entry)? {
                continue;
            }
            if let Some(fault) = checks::bridge_fault(&self.parts, name, bridge) {
                let detail = format!("the bridge {name}: {fault}");
                return Err(Fault::refused("bridge", detail));
            }
            after.bridges.insert(name.clone(), bridge.clone());
            entries.push((BRIDGES, entry));
        }
        if self.wanted.bridges.is_empty() && after.bridges.is_empty() {
            let found = bridges::with_a_card(setup)?;
            let bridge = BridgePolicy {
                untagged: true,
                vlans: Vec::new(),
            };
            match &found[..] {
                [] => {}
                [name] if NodePolicy::read(&json!({ BRIDGES: { name: {} } })).is_ok() => {
                    entries.push((BRIDGES, bridge_entry(name, &bridge)));
                    after.bridges.insert(name.clone(), bridge);
                }
                names => setup.say(&format!(
                    "a bridge with a network card is there, and which one is for machines is yours to say: {}",
                    names.join(", ")
                )),
            }
        }
        Ok(entries)
    }

    fn mounted(&self, setup: &Setup<'_>) -> Result<Vec<(String, PathBuf)>, Fault> {
        let volumes = self.base.join(VOLUMES);
        let text = setup.text(MOUNTS)?.unwrap_or_default();
        let mounts = text.lines().filter_map(|line| {
            let (mount, file_system) = line.split_once(" - ")?;
            let path = PathBuf::from(mount.split(' ').nth(4)?);
            let is_ours = path.parent() == Some(&volumes) && file_system.starts_with("xfs ");
            let name = path.file_name()?.to_str()?.to_owned();
            is_ours.then_some((name, path))
        });
        Ok(mounts.collect())
    }

    fn services(
        &self,
        setup: &mut Setup<'_>,
        policy: &NodePolicy,
        residents: &Residents,
    ) -> Result<(), Fault> {
        let strangers = &residents.strangers;
        if !strangers.is_empty() {
            let names = strangers.iter().take(NAMED);
            let names: Vec<String> = names.map(|name| format!("{name:?}")).collect();
            setup.say(&format!(
                "libvirt keeps machines that are not of KeelVM, {} in all, such as {}: its services, its autostart and its packages are left as they are, so {GUESTS} may stop the machines of KeelVM together with them when the server goes down, and an upgrade of the system may take libvirt and QEMU along",
                strangers.len(),
                names.join(", ")
            ));
            if setup.look(CLOSED)?.is_some() {
                setup.say(&format!(
                    "a socket of libvirt for the network was closed, and {DAEMON} still listens at it until it is restarted: systemctl restart {DAEMON} leaves the machines running"
                ));
            }
            return Ok(());
        }
        let runs = residents.own.iter().any(|domain| domain.state.active());
        let (is_enabled, is_active) = (
            is_on(setup, "is-enabled", GUESTS)?,
            is_on(setup, "is-active", GUESTS)?,
        );
        if is_active && runs {
            setup.say(&format!(
                "{GUESTS} is still on, and stopping it would stop the machines that run: run systemctl stop {GUESTS} when none does"
            ));
        }
        if (is_enabled || is_active && !runs) && setup.plan(&format!("turn {GUESTS} off")) {
            let args: &[&str] = match runs {
                true => &["disable", GUESTS],
                false => &["disable", "--now", GUESTS],
            };
            setup.done(SYSTEMCTL, args, FOR_A_PROGRAM)?;
        }
        let mut is_held = setup.look(CLOSED)?.is_some();
        for socket in FROM_THE_NETWORK {
            let is_open = is_on(setup, "is-enabled", socket)? || is_on(setup, "is-active", socket)?;
            is_held |= is_open;
            if is_open && setup.plan(&format!("close {socket}")) {
                self.mark(CLOSED)?;
                setup.done(SYSTEMCTL, &["disable", "--now", socket], FOR_A_PROGRAM)?;
            }
        }
        if is_held && setup.plan(RESTARTED) {
            setup.done(SYSTEMCTL, &["try-restart", DAEMON], FOR_A_PROGRAM)?;
            self.unmark(CLOSED)?;
        }
        for domain in residents.own.iter().filter(|domain| domain.autostart) {
            if setup.plan(&format!(
                "take the autostart of libvirt off {}",
                domain.name
            )) {
                let done = (self.parts.hypervisor)(policy).forbid_autostart(domain.id);
                done.map_err(refused("libvirt_silent"))?;
            }
        }
        let loose = installed(setup)?.loose;
        if !loose.is_empty() && setup.plan(&format!("hold {}", loose.join(" "))) {
            let args: Vec<&str> = ["hold"]
                .into_iter()
                .chain(loose.iter().map(String::as_str))
                .collect();
            setup.done("apt-mark", &args, FOR_A_PROGRAM)?;
        }
        Ok(())
    }

    fn prepared(&self, setup: &mut Setup<'_>, policy: &NodePolicy) -> Result<(), Fault> {
        for (name, path) in &policy.storages {
            if checks::is_prepared(policy, name) {
                continue;
            }
            if let Err(error) = checks::fits(&self.parts, policy, name) {
                setup.say(&unfit(name, path, &error).to_string());
                continue;
            }
            let folder = path.strip_prefix(self.base).unwrap_or(path);
            setup.own_folder(&format!("/{}", folder.display()), PASSED_THROUGH)?;
            if setup.plan(&format!("prepare the storage {name} at {}", path.display())) {
                checks::prepare(&self.parts, policy, name)
                    .map_err(|error| unfit(name, path, &error))?;
            }
        }
        Ok(())
    }

    fn left(&self, setup: &mut Setup<'_>, policy: NodePolicy) -> Result<Outcome, Fault> {
        let mut failing = Vec::new();
        if setup.is_check() {
            let missing = [
                (policy.storages.is_empty(), checks::NO_STORAGE),
                (policy.bridges.is_empty(), checks::NO_BRIDGE),
            ];
            for (_, line) in missing.into_iter().filter(|(is_missing, _)| *is_missing) {
                setup.say(line);
            }
            for (name, bridge) in &policy.bridges {
                if let Some(fault) = checks::bridge_fault(&self.parts, name, bridge) {
                    setup.say(&format!("the bridge {name}: {fault}"));
                }
            }
        } else {
            let installed = installed(setup)?;
            for row in checks::running(&self.parts, &policy, Ok(installed), FOR_THE_CHECKS) {
                match row.status {
                    CheckStatus::Ok => continue,
                    CheckStatus::Warn => setup.say(&format!("warning: {}: {}", row.id, row.detail)),
                    CheckStatus::Fail => {
                        setup.say(&format!("missing: {}: {}", row.id, row.detail));
                        failing.push(row.id);
                    }
                }
            }
        }
        for name in bridges::of_libvirt(setup)? {
            setup.say(&format!(
                "{name} is a network of libvirt itself: KeelVM does not need it and leaves it as it is"
            ));
        }
        let is_there = |name: &String| self.parts.facts.bridge(name).present;
        if !policy.bridges.keys().any(is_there) && bridges::with_a_card(setup)?.is_empty() {
            for line in bridges::advice(setup)? {
                setup.say(&line);
            }
        }
        Ok(Outcome {
            policy: Some(policy),
            failing,
        })
    }
}

fn is_proven(setup: &Setup<'_>) -> Result<(), Fault> {
    let text = setup.text(OS_RELEASE)?.unwrap_or_default();
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .map_or("", |value| value.trim_matches(['"', '\'']))
    };
    let name = match (field("ID"), field("VERSION_ID"), field("PRETTY_NAME")) {
        ("debian", "13", _) if is_of_proxmox(setup)? => {
            "Proxmox VE, which keeps machines and packages of its own"
        }
        ("debian", "13", _) => return Ok(()),
        (_, _, "") => "a system that does not name itself",
        (_, _, name) => name,
    };
    Err(Fault::refused(
        "not_debian",
        format!("KeelVM is proven on Debian 13 alone, and this server runs {name}"),
    ))
}

fn is_of_proxmox(setup: &Setup<'_>) -> Result<bool, Fault> {
    for package in OF_PROXMOX {
        let status = ["-W", "-f=${db:Status-Status}", package];
        let answer = setup.ask(checks::PACKAGES, &status, FOR_A_PROGRAM)?;
        if answer.out.trim() == "installed" {
            return Ok(true);
        }
    }
    Ok(setup.look(SETTINGS_OF_PROXMOX)?.is_some())
}

fn source(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let own = setup.file(SOURCE)?;
    if !has_backports(setup)? {
        setup.write(&own, SOURCE_TEXT.as_bytes(), PUBLIC, None)?;
    }
    let pin = setup.file(PIN)?;
    setup.write(&pin, PIN_TEXT.as_bytes(), PUBLIC, None)?;
    Ok(())
}

fn accepted(
    setup: &mut Setup<'_>,
    program: &'static str,
    args: &[&str],
    patience: Duration,
) -> Result<(), Fault> {
    let Err(fault) = setup.done(program, args, patience) else {
        return Ok(());
    };
    let own = setup.file(SOURCE)?;
    let is_ours = own.content() == Some(SOURCE_TEXT.as_bytes());
    if !is_ours || !matches!(fault, Fault::Failed { .. }) {
        return Err(fault);
    }
    setup.remove(&own)?;
    let pin = setup.file(PIN)?;
    if pin.content() == Some(PIN_TEXT.as_bytes()) {
        setup.remove(&pin)?;
    }
    Err(Fault::refused(
        "source",
        format!(
            "apt does not work with the source of {SUITE} this command adds, so {SOURCE} and {PIN} are taken away again: {fault}; when it names two values of Signed-By, another entry of this server has {SUITE} with a key of its own: make that entry offer the packages (Types: deb, Components: main) or remove it, and run this command again"
        ),
    ))
}

fn has_backports(setup: &Setup<'_>) -> Result<bool, Fault> {
    let listed = setup.names(LISTS)?;
    let listed = listed.iter().map(|name| format!("{LISTS}/{name}"));
    for file in listed.chain(["/etc/apt/sources.list".to_owned()]) {
        let offers: fn(&str) -> bool = match file.rsplit_once('.') {
            Some((_, "sources")) => |text| text.split("\n\n").any(stanza_offers),
            Some((_, "list")) => |text| text.lines().any(line_offers),
            _ => continue,
        };
        if setup.text(&file)?.is_some_and(|text| offers(&text)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn line_offers(line: &str) -> bool {
    let mut words = line.split_whitespace();
    words.next() == Some("deb")
        && words.any(|word| word == SUITE)
        && words.any(|word| word == "main")
}

fn stanza_offers(stanza: &str) -> bool {
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in stanza.lines().filter(|line| !line.starts_with('#')) {
        match (line.starts_with([' ', '\t']), line.split_once(':')) {
            (true, _) => {
                if let Some((_, value)) = fields.last_mut() {
                    value.push_str(line);
                }
            }
            (false, Some((name, value))) => {
                fields.push((name.to_ascii_lowercase(), value.to_owned()));
            }
            (false, None) => {}
        }
    }
    let names = |field: &str, word: &str| {
        let mut fields = fields.iter().filter(|(name, _)| name == field);
        fields.any(|(_, value)| value.split_whitespace().any(|one| one == word))
    };
    names("types", "deb")
        && names("suites", SUITE)
        && names("components", "main")
        && !OFF.iter().any(|word| names("enabled", word))
}

fn offered(setup: &Setup<'_>) -> Result<(), Fault> {
    let answer = setup.ask("apt-cache", &["policy", LIBVIRT], FOR_A_PROGRAM)?;
    let answer = answer.whole()?.out;
    let mut lines = answer.lines();
    let offer = lines.find_map(|line| line.trim().strip_prefix("Candidate: "));
    let offer = offer.unwrap_or("(none)");
    if checks::is_recent(offer) {
        return Ok(());
    }
    Err(Fault::refused(
        "old_libvirt",
        format!(
            "apt offers the version {offer} of {LIBVIRT}, and {}: see that the packages of {SUITE} are reached and nothing else is pinned",
            checks::needed()
        ),
    ))
}

fn old_libvirt(old: &str) -> Fault {
    Fault::refused(
        "old_libvirt",
        format!(
            "libvirt {old} is installed, and {}; a libvirt that is there is not upgraded by this command: run keel vm setup --source, then apt-get update and apt-get install libvirt-daemon qemu-system-x86, which restarts libvirtd and leaves the machines running, and this command again",
            checks::needed()
        ),
    )
}

fn installed(setup: &Setup<'_>) -> Result<Installed, Fault> {
    let answer = setup.ask(checks::PACKAGES, &EVERY_PACKAGE, FOR_A_PROGRAM)?;
    Ok(Installed::of(&answer.whole()?.out))
}

fn restarted(setup: &Setup<'_>) -> Result<(), Fault> {
    let restart = || setup.done(SYSTEMCTL, &["restart", DAEMON], FOR_A_PROGRAM);
    let Err(fault) = restart() else {
        return Ok(());
    };
    let result = ["show", "--value", "--property", "Result", DAEMON];
    let result = setup.ask(SYSTEMCTL, &result, FOR_A_PROGRAM)?;
    if result.out.trim() != STARTED_TOO_OFTEN {
        return Err(fault);
    }
    setup.done(SYSTEMCTL, &FORGET_THE_STARTS, FOR_A_PROGRAM)?;
    restart()
}

fn asks_the_guests(setup: &mut Setup<'_>, policy: &NodePolicy) -> Result<(), Fault> {
    let volumes = before_the_volumes(policy)?;
    let unit = setup.file(UNIT)?;
    let mut is_written = setup.write(&unit, UNIT_TEXT.as_bytes(), PUBLIC, None)?;
    setup.folder(DROP_INS, OPEN)?;
    let drop_in = setup.file(DROP_IN)?;
    is_written |= setup.write(&drop_in, volumes.as_bytes(), PUBLIC, None)?;
    let is_ready =
        is_on(setup, "is-enabled", ASKS_THE_GUESTS)? && is_on(setup, "is-active", ASKS_THE_GUESTS)?;
    let is_turned_on = !is_ready && setup.plan(&format!("turn {ASKS_THE_GUESTS} on"));
    if is_turned_on || is_written && !setup.is_check() {
        setup.done(SYSTEMCTL, &["daemon-reload"], FOR_A_PROGRAM)?;
    }
    if is_turned_on {
        let args = ["enable", "--now", ASKS_THE_GUESTS];
        setup.done(SYSTEMCTL, &args, FOR_A_PROGRAM)?;
    }
    Ok(())
}

fn before_the_volumes(policy: &NodePolicy) -> Result<String, Fault> {
    let mut text = "[Unit]\n".to_owned();
    for (name, path) in &policy.storages {
        let path = path
            .to_str()
            .filter(|path| !path.contains(char::is_control));
        let path = path.ok_or_else(|| {
            let detail = format!("the directory of the storage {name} cannot be named in a unit");
            Fault::refused("storage", detail)
        })?;
        let path = path.replace('%', "%%").replace('"', "\"'\"'\"");
        text += &format!("WantsMountsFor=\"{path}\"\n");
    }
    Ok(text)
}

fn is_on(setup: &Setup<'_>, question: &str, unit: &str) -> Result<bool, Fault> {
    let answer = setup.ask(SYSTEMCTL, &[question, unit], FOR_A_PROGRAM)?;
    Ok(matches!(answer.out.trim(), "enabled" | "active"))
}

fn is_new(there: Option<String>, asked: &str) -> Result<bool, Fault> {
    match there {
        None => Ok(true),
        Some(there) if there == asked => Ok(false),
        Some(there) => Err(Fault::refused(
            "described",
            format!(
                "{} has {there}, and {asked} is asked for: change that line there by hand, or give another name",
                agent::POLICY
            ),
        )),
    }
}

fn storage_entry(name: &str, path: &Path) -> String {
    format!("{}: {}", Value::from(name), json!(path))
}

fn bridge_entry(name: &str, bridge: &BridgePolicy) -> String {
    let vlans = Value::from(vlans(bridge));
    let untagged = bridge.untagged;
    format!(
        "{}: {{ untagged: {untagged}, vlans: {vlans} }}",
        Value::from(name)
    )
}

fn vlans(bridge: &BridgePolicy) -> Vec<String> {
    bridge.vlans.iter().map(ToString::to_string).collect()
}

fn unfit(name: &str, path: &Path, error: &keel::prelude::AgentOpError) -> Fault {
    let detail = format!(
        "the storage {name} at {}: {}",
        path.display(),
        error.detail()
    );
    Fault::refused("storage", detail)
}

fn refused<E: Display>(key: &'static str) -> impl FnOnce(E) -> Fault {
    move |error| Fault::refused(key, error.to_string())
}

fn loaded(setup: &Setup<'_>, text: &str) -> Result<Result<HostPolicy, agent::PolicyError>, Fault> {
    let trial = setup.trial(text)?;
    Ok(HostPolicy::load(trial.path()))
}

fn at(path: &Path) -> impl FnOnce(io::Error) -> Fault {
    let path = path.to_owned();
    move |source| Fault::Io { path, source }
}

fn told(setup: &mut Setup<'_>) -> Result<Value, Fault> {
    let answer = setup.answer(|_| Ok(()))?;
    serde_json::from_str(&answer).map_err(refused("answer"))
}

fn locked(marks: &Path) -> Result<File, Fault> {
    let mut folder = DirBuilder::new();
    folder
        .recursive(true)
        .mode(0o700)
        .create(marks)
        .map_err(at(marks))?;
    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(false).mode(0o600);
    let lock = options.open(marks.join("lock")).map_err(at(marks))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(Fault::Busy),
        Err(TryLockError::Error(source)) => Err(at(marks)(source)),
    }
}

#[cfg(test)]
mod tests;
