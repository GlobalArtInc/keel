use std::mem;

use keel::setup::{Fault, Found, Setup};
use keel_hosting_mail::wiring::{Entry, MASTER_CF, POSTCONF};

use super::master_cf::{edited, entries_of, placing};
use super::{FOR_A_QUESTION, PLAIN};

pub(super) const SERVICES: &str = include_str!("submission/master.cf");
pub(super) const SENDERS: &str = "/etc/postfix/keel/keel-panel-senders";
pub(super) const READY: &str = "/etc/postfix/keel/submission-ready";
pub(super) const OWN: &str = "/etc/postfix/keel/own-submission";
const INET: &str = "inet";
const SYSLOG_NAME: &str = "syslog_name";
const OF_THE_FILTER: [&str; 2] = ["smtpd_command_filter", "smtpd_milters"];
const PORTS: [(u16, &[&str]); 2] = [
    (465, &["submissions", "smtps", "ssmtp", "urd"]),
    (587, &["submission"]),
];
const SOCKETS: [&str; 2] = ["/proc/net/tcp", "/proc/net/tcp6"];
const LISTENS: &str = "0A";

struct Written {
    services: String,
    wired: Vec<u8>,
}

pub(super) struct Submission {
    written: Written,
    unfiltered: Written,
    other: Option<String>,
    ready: Found,
    is_unmarked: bool,
}

impl Submission {
    pub(super) fn of(setup: &mut Setup<'_>, master: Option<&[u8]>) -> Result<Self, Fault> {
        let before = master.unwrap_or_default();
        let entries = entries_of(before);
        let ours: Vec<&Entry> = entries.iter().filter(|entry| is_ours(entry)).collect();
        let other = match entries.iter().find(|entry| is_another(entry)) {
            Some(entry) => Some(format!(
                "{MASTER_CF} has the service {}/{} of this server",
                entry.name, entry.kind
            )),
            None => port_taken(setup, &ours)?
                .map(|port| format!("a program of this server listens on the port {port}")),
        };
        if let Some(other) = &other {
            setup.note(
                "own_submission",
                &format!(
                    "{other}, so keel adds no services of its own for the letters of mail programs: the mailboxes of keel cannot send with their password through them. The rest of the mail works. If nothing needs it, remove it, run postfix reload and keel panel setup mail again"
                ),
            );
        }
        let services = match other {
            Some(_) => "",
            None => SERVICES,
        };
        let written = |services: String| Written {
            wired: edited(before, placing(before, &ours, &services)),
            services,
        };
        Ok(Self {
            written: written(services.to_owned()),
            unfiltered: written(unfiltered(services)),
            other,
            ready: setup.file(READY)?,
            is_unmarked: false,
        })
    }

    pub(super) fn wired(&self) -> &[u8] {
        &self.written.wired
    }

    pub(super) fn go_without_the_filter(&mut self) {
        mem::swap(&mut self.written, &mut self.unfiltered);
    }

    pub(super) fn prepare(&mut self, setup: &mut Setup<'_>, is_changed: bool) -> Result<(), Fault> {
        let senders = setup.file(SENDERS)?;
        if senders.content().is_none() {
            setup.write(&senders, b"", PLAIN, None)?;
        }
        if is_changed {
            setup.remove(&self.ready)?;
            self.is_unmarked = self.ready.content().is_some();
        }
        Ok(())
    }

    pub(super) fn accepted(&self, setup: &Setup<'_>) -> Result<(), Fault> {
        if self.other.is_some() {
            return Ok(());
        }
        let read = setup.ask(POSTCONF, &["-xP"], FOR_A_QUESTION)?.whole()?.out;
        let read: Vec<&str> = read.lines().map(str::trim).collect();
        let entries = entries_of(self.written.services.as_bytes());
        let is_read = entries.iter().all(|entry| {
            entry.options.iter().all(|(name, value)| {
                let line = format!("{}/{}/{name} = {value}", entry.name, entry.kind);
                read.contains(&line.trim())
            })
        });
        match is_read {
            true => Ok(()),
            false => Err(Fault::refused(
                "postfix_check",
                format!(
                    "postfix does not read from {MASTER_CF} the services of keel that take the letters of mail programs"
                ),
            )),
        }
    }

    pub(super) fn put_back(&self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        match self.ready.content() {
            Some(_) => mark(setup, READY),
            None => Ok(()),
        }
    }

    pub(super) fn finish(self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        let (left, gone) = match self.other {
            Some(_) => (OWN, READY),
            None => (READY, OWN),
        };
        if !(gone == READY && self.is_unmarked) {
            let gone = setup.file(gone)?;
            setup.remove(&gone)?;
        }
        if setup.is_check() && left == READY && self.is_unmarked {
            setup.plan(&format!("write {READY}"));
            return Ok(());
        }
        mark(setup, left)
    }
}

fn mark(setup: &mut Setup<'_>, file: &'static str) -> Result<(), Fault> {
    let found = setup.file(file)?;
    setup.write(&found, b"", PLAIN, None).map(drop)
}

pub(super) fn without_the_filter(master: &[u8]) -> Vec<u8> {
    let mut entries = entries_of(master);
    entries.retain(is_ours);
    let bare: Vec<String> = entries
        .iter()
        .map(|entry| unfiltered(&String::from_utf8_lossy(&master[entry.place.clone()])))
        .collect();
    let places = entries.iter().map(|entry| entry.place.clone());
    edited(
        master,
        places.zip(bare.iter().map(String::as_str)).collect(),
    )
}

pub(super) fn unfiltered(services: &str) -> String {
    let is_kept = |line: &&str| !OF_THE_FILTER.iter().any(|name| line.contains(name));
    services.split_inclusive('\n').filter(is_kept).collect()
}

fn is_ours(entry: &Entry) -> bool {
    let known = entries_of(SERVICES.as_bytes());
    known.iter().any(|ours| {
        (&ours.name, &ours.kind) == (&entry.name, &entry.kind)
            && ours.option(SYSLOG_NAME) == entry.option(SYSLOG_NAME)
    })
}

fn is_another(entry: &Entry) -> bool {
    let port = entry.name.rsplit(':').next().unwrap_or_default();
    let is_one_of_these = PORTS
        .iter()
        .any(|(number, names)| names.contains(&port) || port.parse::<u16>() == Ok(*number));
    entry.kind == INET && is_one_of_these && !is_ours(entry)
}

fn port_taken(setup: &Setup<'_>, ours: &[&Entry]) -> Result<Option<u16>, Fault> {
    let is_there = |names: &[&str]| {
        ours.iter()
            .any(|entry| names.contains(&entry.name.as_str()))
    };
    let mut taken = Vec::new();
    for sockets in SOCKETS {
        let sockets = setup.text(sockets)?.unwrap_or_default();
        taken.extend(sockets.lines().filter_map(listened));
    }
    let absent = PORTS.iter().filter(|(_, names)| !is_there(names));
    Ok(absent
        .map(|(port, _)| *port)
        .find(|port| taken.contains(port)))
}

fn listened(socket: &str) -> Option<u16> {
    let fields: Vec<&str> = socket.split_whitespace().collect();
    let (_, port) = fields.get(1)?.rsplit_once(':')?;
    match fields.get(3) {
        Some(&LISTENS) => u16::from_str_radix(port, 16).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STOCK: &str = "\
smtp      inet  n       -       y       -       -       smtpd
#submission inet n       -       y       -       -       smtpd
#  -o syslog_name=postfix/submission
pickup    unix  n       -       y       60      1       pickup
";

    fn through(before: &str) -> String {
        let entries = entries_of(before.as_bytes());
        let ours: Vec<&Entry> = entries.iter().filter(|entry| is_ours(entry)).collect();
        let edits = placing(before.as_bytes(), &ours, SERVICES);
        String::from_utf8(edited(before.as_bytes(), edits)).unwrap()
    }

    #[test]
    fn the_services_are_added_once_and_every_other_byte_stays() {
        let after = through(STOCK);
        assert_eq!(after, [STOCK, SERVICES].concat());
        assert_eq!(through(&after), after);
        let rest = "# of root\nown unix n - n - - pipe\n  argv=/bin/true\n";
        let older = SERVICES.replace("  -o smtpd_helo_restrictions=\n", "");
        assert_eq!(
            through(&[STOCK, &older, rest].concat()),
            [STOCK, SERVICES, rest].concat()
        );
    }

    #[test]
    fn only_a_login_on_a_service_of_its_own_may_send() {
        let services = entries_of(SERVICES.as_bytes());
        let names: Vec<&str> = services.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["submissions", "submission"]);
        for service in &services {
            for (name, value) in [
                ("smtpd_sasl_auth_enable", "yes"),
                (
                    "smtpd_client_restrictions",
                    "permit_sasl_authenticated,reject",
                ),
                (
                    "smtpd_relay_restrictions",
                    "permit_sasl_authenticated,reject",
                ),
                (
                    "smtpd_recipient_restrictions",
                    "permit_sasl_authenticated,reject",
                ),
                (
                    "smtpd_sender_restrictions",
                    "check_sender_access,inline:{<>=REJECT},reject_authenticated_sender_login_mismatch,permit_sasl_authenticated,reject",
                ),
                (
                    "smtpd_sender_login_maps",
                    "texthash:/etc/postfix/keel/keel-panel-senders",
                ),
                ("smtpd_authorized_xclient_hosts", ""),
                ("smtpd_authorized_xforward_hosts", ""),
                (
                    "smtpd_command_filter",
                    "regexp:/etc/keel-mail-filter/recipients",
                ),
                (
                    "smtpd_milters",
                    "{ unix:/run/keel-mail-filter/milter.sock, connect_timeout=5s, command_timeout=10s, content_timeout=30s, default_action=tempfail }",
                ),
                ("milter_macro_daemon_name", "keel-submit"),
            ] {
                assert_eq!(service.option(name), Some(value), "{} {name}", service.name);
            }
        }
        let bare = unfiltered(SERVICES);
        assert_eq!(bare.lines().count(), SERVICES.lines().count() - 4);
        assert!(!bare.contains("keel-mail-filter"), "{bare}");
        let whole = [STOCK, SERVICES, "# of root\n"].concat();
        let left = without_the_filter(whole.as_bytes());
        assert_eq!(left, [STOCK, &bare, "# of root\n"].concat().as_bytes());
        assert_eq!(without_the_filter(STOCK.as_bytes()), STOCK.as_bytes());
        let level = |at: usize| services[at].option("smtpd_tls_security_level");
        assert_eq!([0, 1].map(level), [Some("encrypt"); 2]);
    }

    #[test]
    fn a_service_of_somebody_else_on_one_of_the_ports_is_seen() {
        let is_seen = |text: &str| entries_of(text.as_bytes()).iter().any(is_another);
        for line in [
            "submission inet n - y - - smtpd",
            "submission inet n - y - - smtpd\n  -o syslog_name=postfix/submission",
            "smtps inet n - y - - smtpd",
            "192.0.2.1:submissions inet n - y - - smtpd",
            "465 inet n - y - - smtpd",
            "[::1]:587 inet n - y - - smtpd",
        ] {
            assert!(is_seen(line), "{line}");
        }
        for text in [
            STOCK,
            SERVICES,
            "submission unix n - y - - smtpd\n",
            "1587 inet n - y - - smtpd\n",
        ] {
            assert!(!is_seen(text), "{text}");
        }
    }

    #[test]
    fn only_a_socket_that_listens_takes_a_port() {
        let socket = |port: &str, state: &str| {
            format!("   0: 00000000:{port} 00000000:0000 {state} 00000000:00000000 00:00000000")
        };
        assert_eq!(listened(&socket("024B", LISTENS)), Some(587));
        assert_eq!(listened(&socket("024B", "01")), None);
        assert_eq!(
            listened("  sl  local_address rem_address   st tx_queue"),
            None
        );
        let six =
            "0: 00000000000000000000000000000000:01D1 00000000000000000000000000000000:0000 0A";
        assert_eq!(listened(six), Some(465));
    }
}
