use keel::setup::{Fault, Found, Refresh, Rights, Service, Setup};

use super::certificate::without_ours;
use super::{
    Change, DOVECONF, DOVECOT_UNIT, FOR_A_CHANGE, Owner, PLAIN, WEBMAIL_DROP_IN, answer_of,
    dovecot_accepts,
};

const USER: &str = "keel-webmail";
pub(super) const UNIT: Service = Service {
    unit: "keel-webmail.service",
    refresh: Refresh::Restart,
};
pub(super) const OWNER: Owner = Owner {
    name: USER,
    home: "/var/lib/keel-webmail",
    taken: "webmail_taken",
    work: "show the mailboxes in the browser",
};
const FOLDER: (&str, Rights) = (
    "/etc/keel-webmail",
    Rights {
        user: "root",
        group: "root",
        mode: 0o755,
    },
);
const TEMPORARY_FOLDER: &str = "/etc/tmpfiles.d";
const TEMPORARY: &str = "/etc/tmpfiles.d/keel-webmail.conf";
const TEMPORARY_TEXT: &str = "d /run/keel-webmail 2750 keel-webmail keel -
d /run/keel-mail 0750 root keel-webmail -
";
const SOCKETS: [&str; 2] = ["/run/keel-webmail", "/run/keel-mail"];
const CONFIG: &str = "/etc/keel-webmail/config.yaml";
const CONFIG_TEXT: &str = "socket: /run/keel-webmail/http.sock
imap_socket: /run/keel-mail/imap.sock
state_dir: /var/lib/keel-webmail
base_path: /webmail
";
const FOR_THE_CLIENT: Rights = Rights {
    user: "root",
    group: USER,
    mode: 0o640,
};
const UNIT_FILE: &str = "/etc/systemd/system/keel-webmail.service";
const UNIT_TEXT: &str = include_str!("../../../../../deploy/systemd/keel-webmail.service");
const READY: &str = "/etc/keel-webmail/ready";
const TURNED_OFF: &str = "/etc/keel-webmail/turned-off";
const WAS_ON: &str = "/etc/keel-webmail/was-on";

const PENALTY: &str = "/run/dovecot/anvil-auth-penalty";
const TMPFILES: &str = "systemd-tmpfiles";
const LIMIT: &str = "mail_max_userip_connections";
const FOR_IMAP: &str = "protocol=imap";
const WIDER: u32 = 50;

pub(super) enum Client {
    Absent,
    TurnedOff,
    Wanted(Box<Webmail>),
}

pub(super) struct Webmail {
    temporary: Found,
    config: Found,
    unit: Found,
    drop_in: Change,
    ready: Found,
}

impl Client {
    pub(super) fn of(setup: &Setup<'_>, has_dovecot: bool) -> Result<Self, Fault> {
        match is_turned_off(setup)? {
            true => Ok(Self::TurnedOff),
            false => Ok(Self::Wanted(Webmail::of(setup, has_dovecot)?.into())),
        }
    }

    pub(super) fn wanted(&self) -> Option<&Webmail> {
        match self {
            Self::Wanted(webmail) => Some(webmail),
            Self::Absent | Self::TurnedOff => None,
        }
    }
}

impl Webmail {
    fn of(setup: &Setup<'_>, has_dovecot: bool) -> Result<Self, Fault> {
        let is_wide = has_dovecot && is_wide(&limit(setup)?);
        Ok(Self {
            temporary: setup.file(TEMPORARY)?,
            config: setup.file(CONFIG)?,
            unit: setup.file(UNIT_FILE)?,
            drop_in: Change {
                file: WEBMAIL_DROP_IN,
                found: setup.file(WEBMAIL_DROP_IN)?,
                after: drop_in(is_wide).into_bytes(),
                service: &DOVECOT_UNIT,
            },
            ready: setup.file(READY)?,
        })
    }

    pub(super) fn join(&self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        if self.is_changed() {
            setup.remove(&self.ready)?;
        }
        let turned_off = setup.file(TURNED_OFF)?;
        setup.remove(&turned_off)?;
        setup.own_folder(FOLDER.0, FOLDER.1)?;
        setup.bring(&UNIT, self.ready.content().is_none())?;
        setup.write(
            &self.config,
            CONFIG_TEXT.as_bytes(),
            FOR_THE_CLIENT,
            Some(&UNIT),
        )?;
        setup.own_file(CONFIG, FOR_THE_CLIENT)?;
        setup.write(&self.unit, UNIT_TEXT.as_bytes(), PLAIN, Some(&UNIT))?;
        self.make_the_folders_of_the_sockets(setup)?;
        self.open_dovecot(setup)?;
        if setup.is_stale(&DOVECOT_UNIT)?
            && let Err(fault) = setup.remove_socket(PENALTY)
        {
            setup.say(&format!(
                "nobody signs in for five seconds after the restart of dovecot: {fault}"
            ));
        }
        Ok(())
    }

    pub(super) fn take_back(&self, setup: &mut Setup<'_>) -> Result<bool, Fault> {
        let Change {
            file, found, after, ..
        } = &self.drop_in;
        let is_old = found.content() == Some(after.as_slice());
        if is_old && self.ready.content().is_some() {
            return Ok(false);
        }
        setup.say(&format!(
            "==> dovecot does not run with {file}; put it back as it was"
        ));
        match is_old {
            true => setup.remove(found)?,
            false => setup.restore(found, after)?,
        }
        Ok(true)
    }

    pub(super) fn turn_on(self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        setup.read_units(UNIT.unit)?;
        setup.enable(&UNIT)?;
        mark(setup, WAS_ON)?;
        setup.service(&UNIT)?;
        if setup.is_check() && self.is_changed() && self.ready.content().is_some() {
            setup.plan(&format!("write {READY}"));
            return Ok(());
        }
        mark(setup, READY)
    }

    fn is_changed(&self) -> bool {
        [
            (&self.temporary, TEMPORARY_TEXT.as_bytes()),
            (&self.config, CONFIG_TEXT.as_bytes()),
            (&self.unit, UNIT_TEXT.as_bytes()),
            (&self.drop_in.found, self.drop_in.after.as_slice()),
        ]
        .into_iter()
        .any(|(found, after)| found.content() != Some(after))
    }

    fn make_the_folders_of_the_sockets(&self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        setup.folder(TEMPORARY_FOLDER, FOLDER.1)?;
        let mut is_short = self.ready.content().is_none();
        is_short |= setup.write(&self.temporary, TEMPORARY_TEXT.as_bytes(), PLAIN, None)?;
        for folder in SOCKETS {
            is_short |= setup.look(folder)?.is_none();
        }
        if !is_short || !setup.plan(&format!("make {}", SOCKETS.join(" and "))) {
            return Ok(());
        }
        setup.done(TMPFILES, &["--create", TEMPORARY], FOR_A_CHANGE)
    }

    fn open_dovecot(&self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        let Change {
            file,
            found,
            after,
            service,
        } = &self.drop_in;
        let was_stale = setup.is_stale(service)?;
        if !setup.write(found, after, PLAIN, Some(*service))? || setup.is_check() {
            return Ok(());
        }
        let Err(refused) = dovecot_accepts(setup) else {
            return Ok(());
        };
        setup.say(&format!("==> put {file} back as it was"));
        setup.restore(found, after)?;
        if !was_stale {
            setup.caught_up(service)?;
        }
        Err(refused)
    }
}

pub(super) fn make_way(setup: &mut Setup<'_>) -> Result<(), Fault> {
    setup.say(&format!(
        "{} is turned off, so the mailboxes are not read in the browser; systemctl enable {} and the setup again bring it back",
        UNIT.unit, UNIT.unit
    ));
    withdraw(setup)
}

pub(super) fn withdraw(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let ready = setup.file(READY)?;
    setup.remove(&ready)?;
    let drop_in = setup.file(WEBMAIL_DROP_IN)?;
    setup.withdraw(&drop_in, &DOVECOT_UNIT)
}

pub(super) fn stay_off(setup: &mut Setup<'_>) -> Result<(), Fault> {
    setup.switch_off(&UNIT)?;
    setup.own_folder(FOLDER.0, FOLDER.1)?;
    mark(setup, TURNED_OFF)
}

fn is_turned_off(setup: &Setup<'_>) -> Result<bool, Fault> {
    if setup.is_masked(&UNIT)? {
        return Ok(true);
    }
    let was_on = setup.look(WAS_ON)?.is_some() || setup.look(TURNED_OFF)?.is_some();
    Ok(was_on && !setup.is_enabled(&UNIT)?)
}

fn mark(setup: &mut Setup<'_>, file: &'static str) -> Result<(), Fault> {
    let found = setup.file(file)?;
    setup.write(&found, b"", PLAIN, None).map(drop)
}

fn drop_in(is_wide: bool) -> String {
    let wider = match is_wide {
        true => String::new(),
        false => format!("  {LIMIT} = {WIDER}\n"),
    };
    format!(
        "service anvil {{
  unix_listener anvil-auth-penalty {{
    mode = 0
  }}
}}
service imap-login {{
  unix_listener /run/keel-mail/imap.sock {{
    mode = 0600
    user = {USER}
  }}
}}
protocol imap {{
  imap_fetch_failure = no-after
{wider}}}
"
    )
}

fn limit(setup: &Setup<'_>) -> Result<String, Fault> {
    let trial = setup.trial(&without_ours(setup)?)?;
    let path = trial.path().to_string_lossy();
    let read = answer_of(
        setup,
        DOVECONF,
        &["-c", &path, "-f", FOR_IMAP, LIMIT],
        "dovecot_check",
    )?;
    let mut lines = read.lines().filter_map(|line| line.split_once(" = "));
    let found = lines.find(|(name, _)| *name == LIMIT);
    Ok(found
        .map(|(_, value)| value.trim().to_owned())
        .unwrap_or_default())
}

fn is_wide(limit: &str) -> bool {
    match limit.parse::<u32>() {
        Ok(number) => number == 0 || number > WIDER,
        Err(_) => !limit.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_of_the_administrator_is_raised_and_never_lowered() {
        for (limit, is_left) in [
            ("", false),
            ("10", false),
            ("50", false),
            ("51", true),
            ("0", true),
            ("unlimited", true),
        ] {
            assert_eq!(is_wide(limit), is_left, "{limit}");
            assert_eq!(drop_in(is_wide(limit)).contains(LIMIT), !is_left);
        }
    }

    #[test]
    fn the_client_is_told_of_the_folders_the_server_makes_for_it() {
        for folder in SOCKETS {
            assert!(TEMPORARY_TEXT.contains(&format!("d {folder} ")), "{folder}");
            assert!(CONFIG_TEXT.contains(&format!("{folder}/")), "{folder}");
        }
        assert!(drop_in(false).contains("/run/keel-mail/imap.sock"));
        assert!(UNIT_TEXT.contains(&format!("ConditionPathExists={CONFIG}\n")));
    }

    #[cfg(feature = "webmail")]
    #[test]
    fn the_client_reads_its_configuration_and_listens_where_the_panel_asks() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("config.yaml");
        std::fs::write(&file, CONFIG_TEXT).unwrap();
        let config = keel_webmail::Config::load(&file).unwrap();
        assert_eq!(config.socket, std::path::Path::new(crate::WEBMAIL.socket));
        assert_eq!(config.base_path.prefix(), crate::WEBMAIL.path);
        assert_eq!(config.state_dir, std::path::Path::new(OWNER.home));
    }
}
