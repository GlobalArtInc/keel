use std::collections::BTreeSet;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use clap::Args;
use keel::agent;
use keel::sdk::serde_json::{Map, Value, json};
use keel_containers_agent::{Interface, Program, ProgramError, Programs};
use keel_containers_rules::policy::{Policy, PolicyError};
use keel_containers_rules::ports::has_panel_for;

use crate::section::{self, Field, PANEL_ADDRESSES, SITE_ADDRESS};
use crate::service;
use crate::setup::{self, AGENT, KEEPER, POLICY, Say};

#[derive(Debug, thiserror::Error)]
pub(crate) enum Fault {
    #[error(transparent)]
    Setup(#[from] setup::Fault),
    #[error(transparent)]
    NoSection(service::Fault),
    #[error("nothing is changed; put the policy right and run keel containers setup first: {0}")]
    Unread(service::Fault),
    #[error("nothing is changed, the address does not fit: {0}")]
    Unfit(PolicyError),
    #[error(
        "nothing is changed: {site} is not an address of this server; its interfaces have {here}"
    )]
    NotHere { site: IpAddr, here: String },
    #[error("nothing is changed: {0}")]
    Interfaces(String),
    #[error(
        "nothing is changed: a port on {0} is opened to the panel alone, so say where the panel comes from with --panel=<address>"
    )]
    NoPanel(IpAddr),
    #[error(
        "nothing is changed: --panel has no address of the same family as {0}, so nobody would get to a port there"
    )]
    OtherFamily(IpAddr),
    #[error(transparent)]
    Layout(#[from] section::Fault),
    #[error(
        "the new addresses are written, but the services may still work by the old ones; run systemctl try-restart {keeper} {agent}: {0}",
        keeper = KEEPER,
        agent = AGENT
    )]
    Stale(ProgramError),
}

#[derive(Clone, Debug, Args)]
pub(crate) struct Asked {
    #[arg(
        long,
        value_name = "ADDRESS",
        help = "The private address of this server the ports for sites are opened on; 127.0.0.1 takes them back"
    )]
    site: IpAddr,
    #[arg(
        long,
        value_name = "ADDRESS",
        value_delimiter = ',',
        help = "The private addresses the panel comes from, separated by commas; nobody else gets to the ports"
    )]
    panel: Option<Vec<IpAddr>>,
    #[arg(long, help = "Show what would be changed and change nothing")]
    check: bool,
}

type Interfaces<'a> = &'a dyn Fn(&Policy) -> Result<Vec<Interface>, String>;

pub(crate) struct Address<'a> {
    base: PathBuf,
    programs: Programs,
    asked: Asked,
    interfaces: Interfaces<'a>,
    say: Say<'a>,
}

impl<'a> Address<'a> {
    pub(crate) fn new(
        base: PathBuf,
        asked: Asked,
        interfaces: Interfaces<'a>,
        say: Say<'a>,
    ) -> Self {
        Self {
            programs: Programs::under(base.clone()),
            base,
            asked,
            interfaces,
            say,
        }
    }

    pub(crate) fn run(&mut self) -> Result<(), Fault> {
        let path = self.base.join(POLICY);
        let (class, old) = class_at(&path)?;
        let new = self.wanted(class)?;
        self.can_be_reached(&new)?;
        let before = setup::text_of_policy(&path)?;
        let mut fields = Vec::new();
        if new.site_address() != old.site_address() {
            fields.push(Field::site_address(new.site_address()));
        }
        if new.panel_addresses() != old.panel_addresses() {
            fields.push(Field::panel_addresses(new.panel_addresses()));
        }
        if fields.is_empty() {
            (self.say)("nothing to change");
            return Ok(());
        }
        let after = section::with_addresses(&before, &fields)?;
        let lines: Vec<_> = fields.iter().map(Field::line).collect();
        let what = format!(
            "write {} into {}, with the previous file kept as {}",
            lines.join(" and "),
            path.display(),
            setup::kept_beside(&path).display()
        );
        if self.plan(&what) {
            setup::put_policy(&path, &before, &after, &new)?;
        }
        self.restart(KEEPER)?;
        self.restart(AGENT)?;
        if self.asked.check {
            (self.say)("nothing is changed: this was a check");
            return Ok(());
        }
        self.tell(old.site_address(), &new);
        if self.state(KEEPER).map_err(Fault::Stale)? != "active" {
            (self.say)(&format!(
                "{KEEPER} does not run, so the rules of the ports stay as they were until it starts"
            ));
        }
        Ok(())
    }

    fn wanted(&self, mut class: Map<String, Value>) -> Result<Policy, Fault> {
        class.insert(SITE_ADDRESS.to_owned(), json!(self.asked.site));
        if let Some(panels) = &self.asked.panel {
            class.insert(PANEL_ADDRESSES.to_owned(), json!(panels));
        }
        Policy::parse(&Value::Object(class)).map_err(Fault::Unfit)
    }

    fn can_be_reached(&self, new: &Policy) -> Result<(), Fault> {
        let site = new.site_address();
        if site.is_loopback() {
            return Ok(());
        }
        let here = (self.interfaces)(new).map_err(Fault::Interfaces)?;
        let here: BTreeSet<_> = here.iter().map(|one| one.address.to_canonical()).collect();
        if !here.contains(&site) {
            let here = listed(here.iter().filter(|address| !address.is_loopback()));
            return Err(Fault::NotHere { site, here });
        }
        if self.asked.panel.is_none() {
            return Err(Fault::NoPanel(site));
        }
        match has_panel_for(site, new) {
            true => Ok(()),
            false => Err(Fault::OtherFamily(site)),
        }
    }

    fn restart(&mut self, unit: &str) -> Result<(), Fault> {
        let state = self.state(unit).map_err(|error| self.stale(error))?;
        let is_on = matches!(state.as_str(), "active" | "activating" | "reloading");
        if is_on && self.plan(&format!("restart {unit}")) {
            self.programs
                .run(Program::Systemctl, &["restart", unit], None)
                .and_then(|answer| answer.whole())
                .map_err(Fault::Stale)?;
        }
        Ok(())
    }

    fn state(&self, unit: &str) -> Result<String, ProgramError> {
        let said = self
            .programs
            .run(Program::Systemctl, &["is-active", unit], None)?;
        match said.out.trim() {
            "" => said.whole().map(|_| String::new()),
            state => Ok(state.to_owned()),
        }
    }

    fn stale(&self, error: ProgramError) -> Fault {
        match self.asked.check {
            true => Fault::Setup(error.into()),
            false => Fault::Stale(error),
        }
    }

    fn plan(&mut self, what: &str) -> bool {
        setup::planned(self.say, self.asked.check, what)
    }

    fn tell(&mut self, old: IpAddr, new: &Policy) {
        let site = new.site_address();
        let who = if site.is_loopback() {
            "this server alone".to_owned()
        } else {
            let panels = new.panel_addresses().iter();
            let panels = panels.filter(|panel| panel.is_ipv4() == site.is_ipv4());
            format!("the panel at {} alone", listed(panels))
        };
        (self.say)(&format!(
            "the ports for sites are opened on {site} from now on, and {who} gets to them"
        ));
        if old != site && !site.is_loopback() {
            (self.say)(&format!(
                "a port that was open to everyone on {site} is now closed to everyone but the panel too, so other servers no longer get to it"
            ));
        }
        if old == site || old.is_loopback() {
            return;
        }
        let who = match has_panel_for(old, new) {
            true => "the panel alone",
            false => "nobody",
        };
        (self.say)(&format!(
            "the containers made before with ports for sites on {old} keep them there: {who} gets to them while the containers run, and a container that has stopped does not start again until it is recreated"
        ));
        (self.say)(&format!(
            "a port with {old} written in its own description opens there to everyone when its container is recreated, and the panel does not ask; one without an address moves to {site}; one that was open to everyone on {old} before is so again"
        ));
    }
}

fn class_at(path: &Path) -> Result<(Map<String, Value>, Policy), Fault> {
    let host = agent::Policy::load(path).map_err(|error| Fault::Unread(error.into()))?;
    let class = host
        .class("containers", "containers")
        .ok_or(Fault::NoSection(service::Fault::NoSection))?;
    let policy = Policy::parse(class).map_err(|error| Fault::Unread(error.into()))?;
    let fields = class.as_object().cloned();
    let fields = fields.ok_or(Fault::Unread(PolicyError::NotAMap.into()))?;
    Ok((fields, policy))
}

fn listed<'t>(addresses: impl Iterator<Item = &'t IpAddr>) -> String {
    let addresses: Vec<_> = addresses.map(IpAddr::to_string).collect();
    addresses.join(", ")
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use keel_containers_engine::Kind;

    use super::*;
    use crate::setup::tests::{FOREIGN, Room, users};

    const KEPT: &str = "etc/keel/agent.yaml.before-containers";
    const PANEL: &str = "10.20.0.1";

    fn prepared() -> (Room, String) {
        let room = Room::new();
        let policy = section::added(FOREIGN, Kind::Podman, false, users()).unwrap();
        room.put(POLICY, &policy, 0o640);
        room.put("active-keel-containers.service", "", 0o644);
        (room, policy)
    }

    fn asked(site: &str, panel: &[&str]) -> Asked {
        let panel: Vec<_> = panel.iter().map(|one| one.parse().unwrap()).collect();
        Asked {
            site: site.parse().unwrap(),
            panel: (!panel.is_empty()).then_some(panel),
            check: false,
        }
    }

    fn tells(said: &[String], what: &str) -> bool {
        said.iter().any(|line| line.contains(what))
    }

    fn run(room: &Room, asked: Asked) -> Result<Vec<String>, Fault> {
        let interfaces = |_: &Policy| {
            let here = ["127.0.0.1", "10.20.0.5", "10.20.0.6", "fd00::5"];
            Ok(Vec::from(here.map(|address| Interface {
                name: "eth0".to_owned(),
                address: address.parse().unwrap(),
            })))
        };
        let mut said = Vec::new();
        let mut say = |line: &str| said.push(line.to_owned());
        Address::new(room.path(""), asked, &interfaces, &mut say).run()?;
        Ok(said)
    }

    #[test]
    fn an_address_that_cannot_serve_is_refused_before_anything_changes() {
        let (room, _) = prepared();
        let before = room.files();
        let refused = |site: &str, panel: &[&str]| {
            let refused = run(&room, asked(site, panel)).unwrap_err();
            assert_eq!(room.files(), before);
            refused
        };
        let public = refused("203.0.113.5", &[PANEL]);
        assert!(matches!(public, Fault::Unfit(_)), "{public}");
        let public = refused("10.20.0.5", &[PANEL, "203.0.113.1"]);
        assert!(matches!(public, Fault::Unfit(_)), "{public}");
        let foreign = refused("10.20.0.9", &[PANEL]);
        assert!(matches!(foreign, Fault::NotHere { .. }), "{foreign}");
        let missing = refused("10.20.0.5", &[]);
        assert!(matches!(missing, Fault::NoPanel(_)), "{missing}");
        let family = refused("10.20.0.5", &["fd00::1"]);
        assert!(matches!(family, Fault::OtherFamily(_)), "{family}");
    }

    #[test]
    fn a_policy_without_the_section_or_that_does_not_load_names_the_setup() {
        let (room, policy) = prepared();
        let unread = policy.replace("engine: podman", "engine: none");
        for policy in [FOREIGN, "policy: [", &unread] {
            room.put(POLICY, policy, 0o640);
            let refused = run(&room, asked("10.20.0.5", &[PANEL])).unwrap_err();
            let refused = refused.to_string();
            assert!(refused.contains("run keel containers setup"), "{refused}");
            assert_eq!(room.read(POLICY), policy);
        }
    }

    #[test]
    fn the_addresses_are_written_once_and_only_the_running_services_are_restarted() {
        let (room, policy) = prepared();
        let before = room.files();
        let wanted = asked("10.20.0.5", &["10.20.0.2", PANEL, PANEL]);
        let check = Asked {
            check: true,
            ..wanted.clone()
        };
        let planned = run(&room, check).unwrap();
        assert!(planned[0].starts_with("to do: write site_address: 10.20.0.5 and "));
        assert_eq!(room.files(), before);

        let said = run(&room, wanted.clone()).unwrap();
        assert!(tells(&said, "10.20.0.1, 10.20.0.2 alone"), "{said:?}");
        assert!(tells(&said, "open to everyone on 10.20.0.5 is now closed"));
        let new = "site_address: 10.20.0.5\n          panel_addresses: [10.20.0.1, 10.20.0.2]\n          engine: podman";
        assert_eq!(room.read(POLICY), policy.replace("engine: podman", new));
        assert_eq!(room.mode(POLICY), 0o640);
        assert_eq!(room.read(KEPT), policy);
        assert_eq!(
            room.read("log"),
            "restart keel-containers.service\nrestart keel-privileged.service\n"
        );

        let after = room.files();
        assert_eq!(run(&room, wanted).unwrap(), ["nothing to change"]);
        assert_eq!(room.files(), after);
        std::fs::remove_file(room.path("active-keel-containers.service")).unwrap();
        std::fs::remove_file(room.path("log")).unwrap();
        let said = run(&room, asked("10.20.0.5", &[PANEL])).unwrap();
        assert!(tells(&said, "does not run"), "{said:?}");
        assert_eq!(room.read("log"), "restart keel-privileged.service\n");
    }

    #[test]
    fn the_service_the_restart_of_the_agent_brings_up_is_not_told_as_stopped() {
        let (room, _) = prepared();
        std::fs::remove_file(room.path("active-keel-containers.service")).unwrap();
        let bringing = r#"#!/bin/sh
up=${0%/usr/bin/*}/active-keel-containers.service
case "$*" in
  "is-active keel-containers.service") [ -e "$up" ] && echo active || echo inactive ;;
  "is-active keel-privileged.service") echo active ;;
  "restart keel-privileged.service") : >"$up" ;;
  *) exit 1 ;;
esac
"#;
        room.put("usr/bin/systemctl", bringing, 0o755);
        let said = run(&room, asked("10.20.0.5", &[PANEL])).unwrap();
        assert!(!tells(&said, "does not run"), "{said:?}");
    }

    #[test]
    fn the_server_of_the_panel_names_its_own_address() {
        let (room, _) = prepared();
        run(&room, asked("10.20.0.5", &["10.20.0.5"])).unwrap();
        assert!(room.read(POLICY).contains("panel_addresses: [10.20.0.5]"));
    }

    #[test]
    fn a_policy_behind_a_link_is_refused_and_stays() {
        let (room, policy) = prepared();
        room.put("elsewhere.yaml", &policy, 0o640);
        std::fs::remove_file(room.path(POLICY)).unwrap();
        symlink(room.path("elsewhere.yaml"), room.path(POLICY)).unwrap();
        let before = room.files();
        let refused = run(&room, asked("10.20.0.5", &[PANEL])).unwrap_err();
        let is_link = matches!(refused, Fault::Setup(setup::Fault::NotPlain(_)));
        assert!(is_link, "{refused}");
        assert!(room.path(POLICY).is_symlink());
        assert_eq!(room.files(), before);
    }

    #[test]
    fn the_way_back_keeps_the_addresses_of_the_panel_and_tells_of_the_old_containers() {
        let (room, _) = prepared();
        run(&room, asked("10.20.0.5", &[PANEL])).unwrap();
        let policy = room.read(POLICY);
        let said = run(&room, asked("127.0.0.1", &[])).unwrap();
        let kept = "on 10.20.0.5 keep them there: the panel alone";
        assert!(tells(&said, kept), "{said:?}");
        assert!(tells(&said, "10.20.0.5 written in its own description"));
        let back = policy.replace("site_address: 10.20.0.5", "site_address: 127.0.0.1");
        assert_eq!(room.read(POLICY), back);

        run(&room, asked("10.20.0.5", &[PANEL])).unwrap();
        let said = run(&room, asked("fd00::5", &["fd00::1"])).unwrap();
        let kept = "on 10.20.0.5 keep them there: nobody";
        assert!(tells(&said, kept), "{said:?}");
    }

    #[test]
    fn a_service_that_does_not_restart_is_told_after_the_file_is_written() {
        let (room, _) = prepared();
        let failing = "#!/bin/sh\n[ \"$1\" = is-active ] && echo active\n";
        room.put("usr/bin/systemctl", failing, 0o755);
        let stale = run(&room, asked("10.20.0.5", &[PANEL])).unwrap_err();
        assert!(matches!(stale, Fault::Stale(_)), "{stale}");
        assert!(room.read(POLICY).contains("site_address: 10.20.0.5"));
    }
}
