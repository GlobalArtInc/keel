use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::net::IpAddr;
use std::num::NonZeroU16;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use keel_guard_rules::blocks::{self, Loaded, Ports, Service, TABLE};
use keel_guard_rules::jails::{self, Place};
use serde::{Deserialize, Serialize};

use crate::dir::Dir;
use crate::machine::{FTP_CONFIG, Machine, NOTHING, interfaces};
use crate::programs::Program;
use crate::refused::Refused;
use crate::system::Facts;

const UNIT: &str = "fail2ban.service";
const PACKAGE: &str = "fail2ban";
const OVERRIDES: [&str; 4] = [jails::JAILS, "fail2ban.d", "filter.d", "action.d"];
const DOVECOT: &str = "usr/sbin/dovecot";
const DOVECOT_OF_KEEL: &str = "etc/dovecot/conf.d/90-keel-panel.conf";
const MAIL_PORTS: [u16; 7] = [110, 143, 465, 587, 993, 995, 4190];
const VSFTPD: &str = "usr/sbin/vsftpd";
const FTP_OF_KEEL: &str = "keel-panel-ftp";
const FTP_PORT: NonZeroU16 = NonZeroU16::new(21).unwrap();
const MUTE_LEVELS: [&str; 3] = ["QUIET", "FATAL", "ERROR"];
const UNTIL_WATCHING: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lacks {
    Setup,
    Foreign,
    Journal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unready {
    pub service: Service,
    pub lacks: Lacks,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Services {
    pub(crate) ready: Ports,
    pub(crate) unready: Vec<Unready>,
}

type Found = Option<Result<BTreeSet<NonZeroU16>, Lacks>>;

impl Machine {
    fn has(&self, path: &str) -> bool {
        self.base.join(path).exists()
    }

    fn names(&self, folder: &str) -> Result<Vec<String>, String> {
        let failed = |error| format!("/{folder}: {error}");
        let entries = match fs::read_dir(self.base.join(folder)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(failed(error)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let name = entry.map_err(failed)?.file_name();
            names.push(name.to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    pub(crate) fn has_fail2ban(&self) -> bool {
        self.has(Program::Fail2banClient.path())
    }

    pub(crate) fn foreign_settings(&self) -> Result<Vec<String>, String> {
        let root = jails::ROOT;
        let is_override = |name: &str| Path::new(name).extension().is_some_and(|it| it == "local");
        let mut found: BTreeSet<String> = self
            .names(root)?
            .into_iter()
            .filter(|name| is_override(name))
            .map(|name| format!("/{root}/{name}"))
            .collect();
        for folder in OVERRIDES {
            let is_read_whole = folder == jails::JAILS || folder == "fail2ban.d";
            for name in self.names(&format!("{root}/{folder}"))? {
                let is_known =
                    folder == jails::JAILS && [jails::FILE, jails::SHIPPED].contains(&&*name);
                let is_setting = Path::new(&name).extension().is_some_and(|it| it == "conf");
                if is_override(&name) || is_read_whole && is_setting && !is_known {
                    found.insert(format!("/{root}/{folder}/{name}"));
                }
            }
        }
        if self.has_fail2ban() {
            let answer = self
                .programs
                .run(Program::Dpkg, &["--verify", PACKAGE], "")?;
            if !answer.is_success() && answer.out.trim().is_empty() {
                return Err(answer.whole().err().unwrap_or_default());
            }
            let changed = answer.out.lines().filter_map(|line| line.split_once(" /"));
            let changed = changed.map(|(_, path)| format!("/{}", path.trim()));
            found.extend(changed.filter(|path| path.starts_with(&format!("/{root}/"))));
        }
        Ok(found.into_iter().collect())
    }

    pub(crate) fn services(&self, facts: &Facts) -> Result<Services, String> {
        let mut services = Services::default();
        for (service, found) in [
            (Service::Ssh, self.ssh_service(facts)?),
            (Service::Mail, self.mail_service()?),
            (Service::Ftp, self.ftp_service()?),
        ] {
            match found {
                Some(Ok(ports)) => {
                    services.ready.insert(service, ports);
                }
                Some(Err(lacks)) => services.unready.push(Unready { service, lacks }),
                None => {}
            }
        }
        Ok(services)
    }

    fn ssh_service(&self, facts: &Facts) -> Result<Found, String> {
        if !self.has(Program::Sshd.path()) {
            return Ok(None);
        }
        let settings = self.programs.run(Program::Sshd, &["-T"], "")?.whole()?;
        let level = settings
            .lines()
            .find_map(|line| line.strip_prefix("loglevel "))
            .ok_or("sshd does not say what it writes to the journal")?;
        if MUTE_LEVELS.contains(&level.trim()) {
            return Ok(Some(Err(Lacks::Journal)));
        }
        if facts.ssh.ports.is_empty() {
            return Err("the ports of sshd are not known".to_owned());
        }
        Ok(Some(Ok(facts.ssh.ports.clone())))
    }

    fn mail_service(&self) -> Result<Found, String> {
        if !self.has(DOVECOT) {
            return Ok(None);
        }
        let Some(ours) = self.read(DOVECOT_OF_KEEL)? else {
            return Ok(Some(Err(Lacks::Foreign)));
        };
        if !ours.lines().any(|line| line.trim() == "auth_verbose = yes") {
            return Ok(Some(Err(Lacks::Setup)));
        }
        let settings = self.programs.run(Program::Doveconf, &["-n"], "")?.whole()?;
        let value = |name: &str| {
            let mut lines = settings.lines().filter_map(|line| line.split_once(" = "));
            lines
                .find(|(found, _)| *found == name)
                .map(|(_, value)| value.trim())
        };
        let is_in_journal = value("auth_verbose") == Some("yes")
            && ["log_path", "info_log_path"]
                .iter()
                .all(|name| value(name).is_none_or(|path| path.is_empty() || path == "syslog"));
        if !is_in_journal {
            return Ok(Some(Err(Lacks::Journal)));
        }
        let ports = MAIL_PORTS.into_iter().filter_map(NonZeroU16::new);
        Ok(Some(Ok(ports.collect())))
    }

    fn ftp_service(&self) -> Result<Found, String> {
        if !self.has(VSFTPD) {
            return Ok(None);
        }
        let text = self.read(FTP_CONFIG)?.unwrap_or_default();
        let value = |name: &str| {
            let mut lines = text.lines().rev().filter_map(|line| line.split_once('='));
            lines
                .find(|(found, _)| *found == name)
                .map(|(_, value)| value.trim())
        };
        if value("pam_service_name") != Some(FTP_OF_KEEL) {
            return Ok(Some(Err(Lacks::Foreign)));
        }
        for name in ["xferlog_enable", "syslog_enable"] {
            match value(name) {
                None => return Ok(Some(Err(Lacks::Setup))),
                Some(said) if !said.eq_ignore_ascii_case("yes") => {
                    return Ok(Some(Err(Lacks::Journal)));
                }
                Some(_) => {}
            }
        }
        let port = match value("listen_port") {
            Some(port) => port
                .parse()
                .map_err(|_| format!("/{FTP_CONFIG}: the port {port:?} is not understood"))?,
            None => FTP_PORT,
        };
        Ok(Some(Ok([port].into())))
    }

    pub(crate) fn has_address(&self, address: IpAddr) -> Result<bool, String> {
        let interfaces = interfaces()?;
        Ok(interfaces.iter().any(|one| one.network.addr() == address))
    }

    pub(crate) fn blocks(&self) -> Result<Option<Loaded>, String> {
        let args = ["-j", "list", "table", "inet", TABLE];
        let answer = self.programs.run(Program::Nft, &args, "")?;
        if !answer.is_success() && answer.err.starts_with(NOTHING) && answer.err.contains(TABLE) {
            return Ok(None);
        }
        let loaded = blocks::read(&answer.whole()?).map_err(|error| error.to_string())?;
        Ok(Some(loaded))
    }

    pub(crate) fn is_watching(&self) -> Result<bool, String> {
        let state = self.unit_says("is-active", UNIT)?;
        Ok(["active", "activating", "reloading"].contains(&state.as_str()))
    }

    pub(crate) fn jails(&self) -> Result<BTreeSet<String>, String> {
        let answer = self.client(&["status"])?;
        let jails = answer
            .lines()
            .find_map(|line| line.split_once("Jail list:"))
            .ok_or("fail2ban does not name its jails")?;
        let names = jails.1.split(',').map(str::trim);
        let names = names.filter(|name| !name.is_empty());
        Ok(names.map(str::to_owned).collect())
    }

    pub(crate) fn client(&self, args: &[&str]) -> Result<String, String> {
        self.programs
            .run(Program::Fail2banClient, args, "")?
            .whole()
    }

    pub(crate) fn start_watching(&self) -> Result<(), String> {
        for args in [["enable", UNIT], ["restart", UNIT]] {
            self.programs.run(Program::Systemctl, &args, "")?.whole()?;
        }
        Ok(())
    }

    pub(crate) fn read_again(&self) -> Result<(), String> {
        self.client(&["reload", "--restart", "--all"]).map(drop)
    }

    pub(crate) fn stop_watching(&self) -> Result<(), String> {
        let args = ["disable", "--now", UNIT];
        self.programs.run(Program::Systemctl, &args, "")?.whole()?;
        Ok(())
    }

    pub(crate) fn until_watching(&self, ports: &Ports) -> Result<(), Refused> {
        let deadline = Instant::now() + UNTIL_WATCHING;
        loop {
            let lacks = match self.jails() {
                Ok(jails) => missing(ports, &jails),
                Err(reason) => Some(reason),
            };
            let Some(reason) = lacks else {
                return Ok(());
            };
            if Instant::now() >= deadline {
                return Err(Refused::BlocksStopped(reason));
            }
            thread::sleep(LOOK_EVERY);
        }
    }

    pub(crate) fn put(&self, place: Place, text: &str) -> Result<(), Refused> {
        let folder = format!("{}/{}", jails::ROOT, place.folder);
        let dir = Dir::open_as_it_is(&self.base.join(&folder))?
            .ok_or_else(|| Refused::Unknown(format!("/{folder} does not exist")))?;
        Ok(dir.replace(place.name, text)?)
    }

    pub(crate) fn take_away(&self, place: Place) -> Result<(), Refused> {
        let folder = self.base.join(jails::ROOT).join(place.folder);
        if let Some(dir) = Dir::open_as_it_is(&folder)?
            && dir.unlink(place.name)?
        {
            dir.sync()?;
        }
        Ok(())
    }
}

pub(crate) fn missing(ports: &Ports, jails: &BTreeSet<String>) -> Option<String> {
    let mut wanted = ports.keys().map(|service| jails::jail_of(*service));
    let lost = wanted.find(|jail| !jails.contains(jail))?;
    Some(format!("its jail {lost} does not run"))
}
