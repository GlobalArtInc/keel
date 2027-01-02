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
const PORTS: [(u16, &[&str]); 2] = [
    (465, &["submissions", "smtps", "ssmtp", "urd"]),
    (587, &["submission"]),
];
const SOCKETS: [&str; 2] = ["/proc/net/tcp", "/proc/net/tcp6"];
const LISTENS: &str = "0A";

pub(super) struct Submission {
    services: &'static str,
    wired: Vec<u8>,
    is_kept_out: bool,
    ready: Found,
    is_unmarked: bool,
}

impl Submission {
    pub(super) fn of(
        setup: &mut Setup<'_>,
        master: Option<&[u8]>,
        filter: Option<&str>,
    ) -> Result<Self, Fault> {
        let before = master.unwrap_or_default();
        let entries = entries_of(before);
        let ours: Vec<&Entry> = entries.iter().filter(|entry| is_ours(entry)).collect();
        let other = match entries.iter().find(|entry| is_another(entry)) {
            _ if filter.is_some() => None,
            Some(entry) => Some(format!(
                "{MASTER_CF} has the service {}/{} of this server",
                entry.name, entry.kind
            )),
            None => port_taken(setup, &ours)?
                .map(|port| format!("a program of this server listens on the port {port}")),
        };
        if let Some(filter) = filter {
            setup.note(
                "own_filter",
                &format!(
                    "{filter}. That mail goes on as root has set it, and keel does not sign it. Keel runs no filter of its own beside that one, so nobody would check the From of the letters of mail programs or count their recipients: keel takes none on the ports 465 and 587, and its mailboxes cannot send with their password. The rest of the mail works. If nothing needs that setting, remove it and run keel panel setup mail again"
                ),
            );
        }
        if let Some(other) = &other {
            setup.note(
                "own_submission",
                &format!(
                    "{other}, so keel adds no services of its own for the letters of mail programs: the mailboxes of keel cannot send with their password through them. The rest of the mail works. If nothing needs it, remove it, run postfix reload and keel panel setup mail again"
                ),
            );
        }
        let is_kept_out = filter.is_some() || other.is_some();
        let services = if is_kept_out { "" } else { SERVICES };
        Ok(Self {
            services,
            wired: edited(before, placing(before, &ours, services)),
            is_kept_out,
            ready: setup.file(READY)?,
            is_unmarked: setup.is_check() && filter.is_some(),
        })
    }

    pub(super) fn wired(&self) -> &[u8] {
        &self.wired
    }

    pub(super) fn takes_letters(&self) -> bool {
        !self.is_kept_out
    }

    pub(super) fn prepare(&mut self, setup: &mut Setup<'_>, is_changed: bool) -> Result<(), Fault> {
        let senders = setup.file(SENDERS)?;
        if senders.content().is_none() {
            setup.write(&senders, b"", PLAIN, None)?;
        }
        if is_changed && !self.is_unmarked {
            setup.remove(&self.ready)?;
            self.is_unmarked = self.ready.content().is_some();
        }
        Ok(())
    }

    pub(super) fn accepted(&self, setup: &Setup<'_>) -> Result<(), Fault> {
        if self.is_kept_out {
            return Ok(());
        }
        let read = setup.ask(POSTCONF, &["-xP"], FOR_A_QUESTION)?.whole()?.out;
        let read: Vec<&str> = read.lines().map(str::trim).collect();
        let entries = entries_of(self.services.as_bytes());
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
        let (left, gone) = match self.is_kept_out {
            true => (OWN, READY),
            false => (READY, OWN),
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

pub(super) fn taken_out(master: &[u8]) -> Vec<u8> {
    let entries = entries_of(master);
    let ours: Vec<&Entry> = entries.iter().filter(|entry| is_ours(entry)).collect();
    edited(master, placing(master, &ours, ""))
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
        assert_eq!(
            names,
            [
                "keel-submit-cleanup",
                "submissions",
                "submission",
                "keel-webmail"
            ]
        );
        assert_eq!(
            services[0].options,
            [
                ("message_reject_characters", "\\0"),
                ("cleanup_replace_stray_cr_lf", "yes"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
        );
        for service in &services[1..] {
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
                ("smtpd_milter_maps", ""),
                ("smtpd_proxy_filter", ""),
                ("receive_override_options", ""),
                ("milter_connect_macros", "j {daemon_name} {daemon_addr} v _"),
                (
                    "milter_mail_macros",
                    "i {auth_type} {auth_authen} {auth_author} {mail_addr} {mail_host} {mail_mailer}",
                ),
                ("cleanup_service_name", "keel-submit-cleanup"),
            ] {
                assert_eq!(service.option(name), Some(value), "{} {name}", service.name);
            }
        }
        let daemon = |at: usize| services[at].option("milter_macro_daemon_name");
        assert_eq!(
            [1, 2, 3].map(daemon),
            ["keel-submit", "keel-submit", "keel-webmail"].map(Some)
        );
        let whole = [STOCK, SERVICES, "# of root\n"].concat();
        let left = [STOCK, "# of root\n"].concat();
        assert_eq!(taken_out(whole.as_bytes()), left.as_bytes());
        assert_eq!(taken_out(STOCK.as_bytes()), STOCK.as_bytes());
        let level = |at: usize| services[at].option("smtpd_tls_security_level");
        assert_eq!([1, 2].map(level), [Some("encrypt"); 2]);
    }

    #[test]
    fn the_service_of_the_client_is_that_of_587_over_a_private_socket_without_tls() {
        let services = entries_of(SERVICES.as_bytes());
        let named = |name: &str| services.iter().find(|entry| entry.name == name).unwrap();
        let (client, programs) = (named("keel-webmail"), named("submission"));
        assert!(SERVICES.contains("\nkeel-webmail unix -   -       n "));
        let its_own = [
            ("syslog_name", Some("postfix/keel-webmail")),
            ("smtpd_tls_security_level", Some("none")),
            ("smtpd_tls_auth_only", Some("no")),
            ("smtpd_tls_chain_files", None),
            ("smtpd_sasl_exceptions_networks", Some("")),
            ("smtpd_discard_ehlo_keywords", Some("")),
            ("smtpd_discard_ehlo_keyword_address_maps", Some("")),
            ("smtpd_upstream_proxy_protocol", Some("")),
            ("smtpd_client_connection_count_limit", Some("0")),
            ("milter_macro_daemon_name", Some("keel-webmail")),
        ];
        for (name, value) in its_own {
            assert_eq!(client.option(name), value, "{name}");
        }
        let rest = |entry: &Entry| -> Vec<(String, String)> {
            let options = entry.options.iter();
            let is_shared = |name: &str| its_own.iter().all(|(own, _)| *own != name);
            options
                .filter(|(name, _)| is_shared(name))
                .cloned()
                .collect()
        };
        assert_eq!(rest(client), rest(programs));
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
