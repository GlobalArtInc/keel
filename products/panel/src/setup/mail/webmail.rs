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
const READS: &str = "socket: /run/keel-webmail/http.sock
imap_socket: /run/keel-mail/imap.sock
state_dir: /var/lib/keel-webmail
base_path: /webmail
senders_map: /etc/postfix/keel/keel-panel-senders
";
const SENDS_TOO: &str = "smtp_socket: /run/keel-mail/submit.sock
";
const FOR_THE_CLIENT: Rights = Rights {
    user: "root",
    group: USER,
    mode: 0o640,
};
const UNIT_FILE: &str = "/etc/systemd/system/keel-webmail.service";
const UNIT_TEXT: &str = include_str!("../../../../../deploy/systemd/keel-webmail.service");
const WAY_OUT: Service = Service {
    unit: "keel-webmail-submit.socket",
    refresh: Refresh::Restart,
};
const WAY_OUT_FILE: &str = "/etc/systemd/system/keel-webmail-submit.socket";
const WAY_OUT_TEXT: &str = include_str!("webmail/keel-webmail-submit.socket");
const CARRIER: &str = "keel-webmail-submit.service";
const CARRIER_FILE: &str = "/etc/systemd/system/keel-webmail-submit.service";
const CARRIER_TEXT: &str = include_str!("webmail/keel-webmail-submit.service");
const READY: &str = "/etc/keel-webmail/ready";
const SENDS: &str = "/etc/keel-webmail/sends";
const READS_ONLY: &str = "/etc/keel-webmail/reads-only";
const KEEPS: &str = "/etc/keel-webmail/keeps-entries";
const TURNED_OFF: &str = "/etc/keel-webmail/turned-off";
const WAS_ON: &str = "/etc/keel-webmail/was-on";
const WAS_SENDING: &str = "/etc/keel-webmail/was-sending";

const PENALTY: &str = "/run/dovecot/anvil-auth-penalty";
const TMPFILES: &str = "systemd-tmpfiles";
const LIMIT: &str = "mail_max_userip_connections";
const FOR_IMAP: &str = "protocol=imap";
const WIDER: u32 = 50;
const HALVES: [&str; 4] = ["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"];

pub(super) enum Client {
    Absent,
    TurnedOff,
    Wanted(Box<Webmail>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WayOut {
    Open,
    TurnedOff,
    KeptOut,
}

struct Units {
    socket: Found,
    carrier: Found,
}

pub(super) struct Webmail {
    way_out: WayOut,
    units: Option<Units>,
    temporary: Found,
    config: Found,
    unit: Found,
    drop_in: Change,
    ready: Found,
}

impl Client {
    pub(super) fn of(
        setup: &Setup<'_>,
        has_dovecot: bool,
        takes_letters: bool,
    ) -> Result<Self, Fault> {
        match is_turned_off(setup)? {
            true => Ok(Self::TurnedOff),
            false => Ok(Self::Wanted(
                Webmail::of(setup, has_dovecot, takes_letters)?.into(),
            )),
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
    fn of(setup: &Setup<'_>, has_dovecot: bool, takes_letters: bool) -> Result<Self, Fault> {
        let is_wide = has_dovecot && is_wide(&limit(setup)?);
        let way_out = match is_way_out_off(setup)? {
            true => WayOut::TurnedOff,
            false if takes_letters => WayOut::Open,
            false => WayOut::KeptOut,
        };
        let units = match setup.is_masked(&WAY_OUT)? {
            true => None,
            false => Some(Units {
                socket: setup.file(WAY_OUT_FILE)?,
                carrier: setup.file(CARRIER_FILE)?,
            }),
        };
        Ok(Self {
            way_out,
            units,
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
        unmark(setup, TURNED_OFF)?;
        setup.own_folder(FOLDER.0, FOLDER.1)?;
        setup.bring(&UNIT, self.ready.content().is_none())?;
        setup.write(
            &self.config,
            config_text(self.sends()).as_bytes(),
            FOR_THE_CLIENT,
            Some(&UNIT),
        )?;
        setup.own_file(CONFIG, FOR_THE_CLIENT)?;
        setup.write(&self.unit, UNIT_TEXT.as_bytes(), PLAIN, Some(&UNIT))?;
        self.make_the_folders_of_the_sockets(setup)?;
        match self.way_out {
            WayOut::Open => self.lay_the_way_out(setup)?,
            WayOut::TurnedOff => self.leave_the_way_out_off(setup)?,
            WayOut::KeptOut => close_the_way_out(setup)?,
        }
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
        if self.sends() {
            read_the_units(setup)?;
            setup.enable(&WAY_OUT)?;
            mark(setup, WAS_SENDING)?;
            setup.service(&WAY_OUT)?;
        }
        setup.read_units(UNIT.unit)?;
        setup.enable(&UNIT)?;
        mark(setup, WAS_ON)?;
        setup.service(&UNIT)?;
        if setup.is_check() && self.is_changed() && self.ready.content().is_some() {
            setup.plan(&format!("write {READY}"));
        } else {
            mark(setup, READY)?;
        }
        let (left, gone) = match self.sends() {
            true => (SENDS, READS_ONLY),
            false => (READS_ONLY, SENDS),
        };
        unmark(setup, gone)?;
        mark(setup, left)?;
        mark(setup, KEEPS)
    }

    fn sends(&self) -> bool {
        self.way_out == WayOut::Open
    }

    fn is_changed(&self) -> bool {
        let config = config_text(self.sends());
        let is_kept_out = self.way_out == WayOut::KeptOut;
        let units = self.units.iter().flat_map(Units::with_their_texts);
        let units = units.map(|(found, text)| (found, (!is_kept_out).then_some(text.as_bytes())));
        [
            (&self.temporary, Some(TEMPORARY_TEXT.as_bytes())),
            (&self.config, Some(config.as_bytes())),
            (&self.unit, Some(UNIT_TEXT.as_bytes())),
            (&self.drop_in.found, Some(self.drop_in.after.as_slice())),
        ]
        .into_iter()
        .chain(units)
        .any(|(found, after)| found.content() != after)
    }

    fn lay_the_way_out(&self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        let units = self.units.as_ref();
        let has_sent = setup.look(SENDS)?.is_some()
            && units.is_some_and(|units| units.socket.content().is_some());
        setup.bring(&WAY_OUT, self.ready.content().is_none() || !has_sent)?;
        self.write_the_units(setup, Some(&WAY_OUT))
    }

    fn leave_the_way_out_off(&self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        setup.say(&format!(
            "{} is turned off, so nobody sends from the browser; systemctl enable {} and the setup again bring it back",
            WAY_OUT.unit, WAY_OUT.unit
        ));
        mark(setup, WAS_SENDING)?;
        setup.switch_off(&WAY_OUT)?;
        self.write_the_units(setup, None)?;
        read_the_units(setup)
    }

    fn write_the_units(
        &self,
        setup: &mut Setup<'_>,
        service: Option<&Service>,
    ) -> Result<(), Fault> {
        for (found, text) in self.units.iter().flat_map(Units::with_their_texts) {
            setup.write(found, text.as_bytes(), PLAIN, service)?;
        }
        Ok(())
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

impl Units {
    fn with_their_texts(&self) -> [(&Found, &'static str); 2] {
        [(&self.carrier, CARRIER_TEXT), (&self.socket, WAY_OUT_TEXT)]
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
    for file in [READY, SENDS, READS_ONLY, KEEPS] {
        unmark(setup, file)?;
    }
    let drop_in = setup.file(WEBMAIL_DROP_IN)?;
    setup.withdraw(&drop_in, &DOVECOT_UNIT)
}

pub(super) fn stay_off(setup: &mut Setup<'_>) -> Result<(), Fault> {
    setup.switch_off(&UNIT)?;
    close_the_way_out(setup)?;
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

fn is_way_out_off(setup: &Setup<'_>) -> Result<bool, Fault> {
    if setup.is_masked(&WAY_OUT)? {
        return Ok(true);
    }
    Ok(setup.look(WAS_SENDING)?.is_some() && !setup.is_enabled(&WAY_OUT)?)
}

fn mark(setup: &mut Setup<'_>, file: &'static str) -> Result<(), Fault> {
    let found = setup.file(file)?;
    setup.write(&found, b"", PLAIN, None).map(drop)
}

fn unmark(setup: &mut Setup<'_>, file: &'static str) -> Result<(), Fault> {
    let found = setup.file(file)?;
    setup.remove(&found)
}

fn close_the_way_out(setup: &mut Setup<'_>) -> Result<(), Fault> {
    if is_way_out_off(setup)? {
        return setup.switch_off(&WAY_OUT);
    }
    unmark(setup, WAS_SENDING)?;
    setup.switch_off(&WAY_OUT)?;
    for file in [WAY_OUT_FILE, CARRIER_FILE] {
        unmark(setup, file)?;
    }
    read_the_units(setup)
}

fn read_the_units(setup: &mut Setup<'_>) -> Result<(), Fault> {
    for unit in [CARRIER, WAY_OUT.unit] {
        setup.read_units(unit)?;
    }
    Ok(())
}

fn config_text(sends: bool) -> String {
    match sends {
        true => [READS, SENDS_TOO].concat(),
        false => READS.to_owned(),
    }
}

fn closed_to_the_network() -> String {
    let closed = |half: &str| {
        format!("remote {half} {{\n  protocol imap {{\n    imap_metadata = no\n  }}\n}}\n")
    };
    HALVES.map(closed).concat()
}

fn drop_in(is_wide: bool) -> String {
    let wider = match is_wide {
        true => String::new(),
        false => format!("  {LIMIT} = {WIDER}\n"),
    };
    let closed = closed_to_the_network();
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
mail_attribute {{
  dict file {{
    path = %{{home}}/Maildir/dovecot-attributes
  }}
}}
protocol imap {{
  imap_fetch_failure = no-after
  imap_metadata = yes
{wider}}}
{closed}"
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
    use super::super::DROP_IN_TEXT;
    use super::super::master_cf::entries_of;
    use super::super::submission::{SENDERS, SERVICES};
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
    fn what_the_client_keeps_in_a_mailbox_lies_where_its_copy_takes_it() {
        assert!(DROP_IN_TEXT.contains("\nmail_path = ~/Maildir\n"));
        for is_wide in [false, true] {
            let text = drop_in(is_wide);
            assert!(text.contains("\n    path = %{home}/Maildir/dovecot-attributes\n"));
            assert!(text.contains("\n  imap_metadata = yes\n"));
            for half in HALVES {
                let closed = format!(
                    "\n}}\nremote {half} {{\n  protocol imap {{\n    imap_metadata = no\n  }}\n}}\n"
                );
                assert!(text.contains(&closed), "{half}");
            }
        }
    }

    #[test]
    fn the_client_is_told_of_the_folders_the_server_makes_for_it() {
        for folder in SOCKETS {
            assert!(TEMPORARY_TEXT.contains(&format!("d {folder} ")), "{folder}");
            assert!(READS.contains(&format!("{folder}/")), "{folder}");
        }
        assert!(drop_in(false).contains("/run/keel-mail/imap.sock"));
        assert!(UNIT_TEXT.contains(&format!("ConditionPathExists={CONFIG}\n")));
        assert!(READS.contains(&format!("\nsenders_map: {SENDERS}\n")));
    }

    #[test]
    fn what_the_client_sends_goes_through_a_socket_of_its_own_to_the_service_of_postfix() {
        let socket = SENDS_TOO.trim_start_matches("smtp_socket: ").trim();
        assert!(WAY_OUT_TEXT.contains(&format!("\nListenStream={socket}\n")));
        for line in [
            format!("SocketUser={USER}"),
            format!("SocketGroup={USER}"),
            "SocketMode=0600".to_owned(),
        ] {
            assert!(WAY_OUT_TEXT.lines().any(|own| own == line), "{line}");
        }
        let service = entries_of(SERVICES.as_bytes())
            .into_iter()
            .find(|entry| entry.kind == "unix" && entry.option("smtpd_sasl_auth_enable").is_some())
            .unwrap();
        let target = format!(" /var/spool/postfix/private/{}\n", service.name);
        assert!(CARRIER_TEXT.contains(&target), "{target}");
        for line in [
            "User=postfix",
            "Group=postfix",
            "PrivateNetwork=yes",
            "RestrictAddressFamilies=AF_UNIX",
            "NoNewPrivileges=yes",
            "CapabilityBoundingSet=",
        ] {
            assert!(CARRIER_TEXT.lines().any(|own| own == line), "{line}");
        }
        assert!(!CARRIER_TEXT.contains("[Install]"));
    }

    #[cfg(feature = "webmail")]
    #[test]
    fn the_client_reads_its_configuration_and_listens_where_the_panel_asks() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("config.yaml");
        for (sends, submit) in [(false, None), (true, Some("/run/keel-mail/submit.sock"))] {
            std::fs::write(&file, config_text(sends)).unwrap();
            let config = keel_webmail::Config::load(&file).unwrap();
            assert_eq!(config.socket, std::path::Path::new(crate::WEBMAIL.socket));
            assert_eq!(config.base_path.prefix(), crate::WEBMAIL.path);
            assert_eq!(config.state_dir, std::path::Path::new(OWNER.home));
            assert_eq!(config.smtp_socket, submit.map(Into::into));
            assert_eq!(config.senders_map, Some(SENDERS.into()));
        }
    }
}
