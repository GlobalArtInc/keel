use std::iter;
use std::ops::Range;
use std::time::Duration;

use keel::prelude::*;
use keel::setup::{Fault, Setup};

pub const KEYS: &str = "/var/lib/keel-panel-dkim";
pub const SEAL: &str = "/etc/keel/mail-keys.key";
pub const SEAL_LENGTH: usize = 32;
pub const UNIT: &str = "keel-mail-filter.service";
pub const OWN_FILTER: &str = "/etc/keel-mail-filter/own-filter";
pub const MAIN_CF: &str = "/etc/postfix/main.cf";
pub const MASTER_CF: &str = "/etc/postfix/master.cf";
pub const POSTCONF: &str = "postconf";
pub const PICKUP: &str = "pickup";
pub const OURS: &str = "keel-cleanup";
pub const CLEANUP_NAME: &str = "cleanup_service_name";
pub(crate) const MILTER: &str = "unix:/run/keel-mail-filter/milter.sock";
const CLEANUP: &str = "cleanup";
const LOCAL_MILTERS: &str = "non_smtpd_milters";
const DAEMON_NAME: &str = "milter_macro_daemon_name";
const DAEMON: &str = "keel-local";
const SUBMIT: [&str; 2] = ["keel-submit", "keel-webmail"];
const SYSLOG_NAME: &str = "syslog_name";
const INET: &str = "inet";
const UNIX: &str = "unix";
const OF_MAIL_PROGRAMS: [(&str, &str, &str); 3] = [
    ("submissions", INET, "postfix/keel-submissions"),
    ("submission", INET, "postfix/keel-submission"),
    ("keel-webmail", UNIX, "postfix/keel-webmail"),
];
const HEADER_CHECKS: &str = "header_checks";
const ORIGIN: &str = "regexp:/etc/keel-mail-filter/origin";
const MIME_CHECKS: &str = "mime_header_checks";
const NESTED_CHECKS: &str = "nested_header_checks";
const OVERRIDES: &str = "receive_override_options";
const FILTERS: [&str; 5] = [
    LOCAL_MILTERS,
    CLEANUP_NAME,
    HEADER_CHECKS,
    MIME_CHECKS,
    NESTED_CHECKS,
];
const MAIL_NAME: &str = "mail_name";
const HOST_NAME: &str = "myhostname";
const FOR_A_QUESTION: Duration = Duration::from_secs(20);
const DETAIL: usize = 500;

pub type Line<'a> = (&'a [u8], &'a [u8]);

pub struct Entry {
    pub name: String,
    pub kind: String,
    pub options: Vec<(String, String)>,
    pub place: Range<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Other {
    pub found: String,
    pub is_filter: bool,
}

pub struct Wiring {
    main: String,
    services: Vec<Entry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "snake_case")]
pub(crate) enum Reason {
    Unread,
    OwnFilter,
    RulesSkipped,
    NotWired,
    OtherService,
    SenderLine,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Doubt {
    pub(crate) reason: Reason,
    pub(crate) detail: String,
}

impl Entry {
    pub fn option(&self, name: &str) -> Option<&str> {
        let mut options = self.options.iter().rev();
        let found = options.find(|(known, _)| known == name)?;
        Some(&found.1)
    }
}

impl Doubt {
    fn new(reason: Reason, detail: &str) -> Self {
        Self {
            reason,
            detail: detail.chars().take(DETAIL).collect(),
        }
    }

    pub(crate) fn marked() -> Self {
        let detail = format!(
            "the setup has found a filter of this server and left the mark {OWN_FILTER}, so it has wired nothing of keel"
        );
        Self::new(Reason::OwnFilter, &detail)
    }

    pub(crate) fn unread(fault: &Fault) -> Self {
        Self::new(
            Reason::Unread,
            &format!("the configuration of postfix is not read: {fault}"),
        )
    }
}

impl Wiring {
    pub fn read(setup: &Setup<'_>) -> Result<Self, Fault> {
        let names = [
            &["-x"][..],
            &FILTERS[..],
            &[OVERRIDES, DAEMON_NAME, MAIL_NAME, HOST_NAME][..],
        ]
        .concat();
        let main = setup.ask(POSTCONF, &names, FOR_A_QUESTION)?.whole()?.out;
        let services = setup.ask(POSTCONF, &["-xP"], FOR_A_QUESTION)?.whole()?.out;
        Ok(Self {
            main,
            services: entries_read(&services),
        })
    }

    pub fn other_filter(&self) -> Option<Other> {
        other_filter(&lines_of(self.main.as_bytes()), &self.services)
    }

    pub(crate) fn has_our_service(&self) -> bool {
        self.named(OURS).next().is_some()
    }

    pub fn leads_to_the_signer(&self) -> bool {
        let mut pickups = self.named(PICKUP);
        let mut ours = self.named(OURS).peekable();
        let asks_the_signer = |entry: &Entry| {
            let milters = entry.option(LOCAL_MILTERS).unwrap_or_default();
            entry.option(HEADER_CHECKS) == Some(ORIGIN)
                && entry.option(DAEMON_NAME) == Some(DAEMON)
                && milters.contains(MILTER)
        };
        pickups.any(|entry| entry.option(CLEANUP_NAME) == Some(OURS))
            && ours.peek().is_some()
            && ours.all(asks_the_signer)
    }

    pub(crate) fn host_name(&self) -> String {
        self.value(HOST_NAME)
    }

    pub(crate) fn doubt(&self) -> Option<Doubt> {
        if let Some(Other { found, is_filter }) = self.other_filter() {
            let reason = match is_filter {
                true => Reason::OwnFilter,
                false => Reason::RulesSkipped,
            };
            return Some(Doubt::new(reason, &found));
        }
        if !self.leads_to_the_signer() {
            let detail = format!(
                "{MASTER_CF} does not lead the mail of the programs of this server through the service {OURS} with the rules of keel"
            );
            return Some(Doubt::new(Reason::NotWired, &detail));
        }
        let names_us = |entry: &&Entry| {
            let mut options = entry.options.iter();
            entry.name != PICKUP && options.any(|(_, value)| names_ours(value.as_bytes()))
        };
        if let Some(entry) = self.services.iter().find(names_us) {
            let detail = format!(
                "the service {}/{} of {MASTER_CF} names {OURS} as well, so a letter that did not come from a program of this server could say who has sent it",
                entry.name, entry.kind
            );
            return Some(Doubt::new(Reason::OtherService, &detail));
        }
        if let Some(found) = self.another_of_mail_programs() {
            let detail = format!(
                "{found} names {} as well, which only the services of keel for the letters of mail programs may do, so a letter that came another way could be signed",
                SUBMIT.join(" or ")
            );
            return Some(Doubt::new(Reason::OtherService, &detail));
        }
        let name = [MAIL_NAME, HOST_NAME]
            .into_iter()
            .find(|name| !self.fits_the_sender_line(name))?;
        let detail = format!(
            "{name} of postfix is empty or holds a character that hides from the rules of keel who has sent a letter"
        );
        Some(Doubt::new(Reason::SenderLine, &detail))
    }

    fn another_of_mail_programs(&self) -> Option<String> {
        let names_it = |value: &str| SUBMIT.iter().any(|name| names(value.as_bytes(), name));
        if names_it(&self.value(DAEMON_NAME)) {
            return Some(format!("{DAEMON_NAME} of {MAIN_CF}"));
        }
        let is_another = |entry: &&Entry| {
            let is_ours = OF_MAIL_PROGRAMS.iter().any(|(name, kind, syslog_name)| {
                entry.name == *name
                    && entry.kind == *kind
                    && entry.option(SYSLOG_NAME) == Some(syslog_name)
            });
            !is_ours && entry.options.iter().any(|(_, value)| names_it(value))
        };
        let entry = self.services.iter().find(is_another)?;
        Some(format!(
            "the service {}/{} of {MASTER_CF}",
            entry.name, entry.kind
        ))
    }

    fn fits_the_sender_line(&self, name: &str) -> bool {
        let main = self.value(name);
        let own = self.named(PICKUP).filter_map(|entry| entry.option(name));
        iter::once(main.as_str()).chain(own).all(|value| {
            let is_hidden = |c: char| c.is_control() || (name == HOST_NAME && c.is_whitespace());
            !value.contains(is_hidden) && (name != HOST_NAME || !value.is_empty())
        })
    }

    fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Entry> {
        named(&self.services, name)
    }

    fn value(&self, name: &str) -> String {
        value_of(&lines_of(self.main.as_bytes()), name)
    }
}

fn is_free(name: &str, value: &str) -> bool {
    match name {
        LOCAL_MILTERS => matches!(value, "" | MILTER),
        CLEANUP_NAME => matches!(value, "" | CLEANUP),
        MIME_CHECKS | NESTED_CHECKS => matches!(
            value,
            "" | "$header_checks" | "${header_checks}" | "$(header_checks)"
        ),
        OVERRIDES => value
            .split(|c: char| c == ',' || c.is_whitespace())
            .all(|option| {
                matches!(
                    option,
                    "" | "no_unknown_recipient_checks" | "no_address_mappings" | "no_milters"
                )
            }),
        _ => value.is_empty(),
    }
}

fn reason(found: &str, name: &str) -> String {
    let why = match name {
        OVERRIDES => "postfix skips the rules that tell the signer who has sent a letter",
        _ => "the mail of the programs of this server goes through a filter of its own already",
    };
    format!("{found}, so {why}")
}

pub fn other_filter(main: &[Line<'_>], entries: &[Entry]) -> Option<Other> {
    let filter = own_filter(main, entries);
    let is_filter = filter.is_some();
    let found = filter.or_else(|| skipped_rules(main, entries))?;
    Some(Other { found, is_filter })
}

fn own_filter(main: &[Line<'_>], entries: &[Entry]) -> Option<String> {
    for name in FILTERS {
        let value = value_of(main, name);
        if !is_free(name, &value) {
            return Some(set_in_main(name, &value));
        }
    }
    let is_filter = |name: &&str| *name != OVERRIDES;
    if let Some(name) = named(entries, CLEANUP).flat_map(names_of).find(is_filter) {
        return Some(given_to_cleanup(name));
    }
    named(entries, PICKUP).find_map(|pickup| {
        FILTERS.into_iter().find_map(|name| {
            let value = pickup.option(name)?;
            let is_fine = match name {
                LOCAL_MILTERS => true,
                CLEANUP_NAME => value == OURS,
                _ => is_free(name, value),
            };
            (!is_fine).then(|| given_to_pickup(pickup, name, value))
        })
    })
}

fn skipped_rules(main: &[Line<'_>], entries: &[Entry]) -> Option<String> {
    let mut pickups = named(entries, PICKUP).peekable();
    let is_overridden =
        pickups.peek().is_some() && pickups.all(|pickup| pickup.option(OVERRIDES).is_some());
    let value = value_of(main, OVERRIDES);
    if !is_free(OVERRIDES, &value) && !is_overridden {
        return Some(set_in_main(OVERRIDES, &value));
    }
    if named(entries, CLEANUP).any(|cleanup| cleanup.option(OVERRIDES).is_some()) {
        return Some(given_to_cleanup(OVERRIDES));
    }
    named(entries, PICKUP).find_map(|pickup| {
        let value = pickup.option(OVERRIDES)?;
        (!is_free(OVERRIDES, value)).then(|| given_to_pickup(pickup, OVERRIDES, value))
    })
}

fn named<'a>(entries: &'a [Entry], name: &'a str) -> impl Iterator<Item = &'a Entry> {
    entries.iter().filter(move |entry| entry.name == name)
}

fn names_of(entry: &Entry) -> impl Iterator<Item = &str> {
    entry.options.iter().map(|(name, _)| name.as_str())
}

fn set_in_main(name: &str, value: &str) -> String {
    reason(&format!("{MAIN_CF} sets {name} = {value}"), name)
}

fn given_to_cleanup(name: &str) -> String {
    let found = format!("{MASTER_CF} gives the service {CLEANUP} its own {name}");
    reason(&found, name)
}

fn given_to_pickup(pickup: &Entry, name: &str, value: &str) -> String {
    let found = format!(
        "{MASTER_CF} gives the service {PICKUP}/{} {name}={value}",
        pickup.kind
    );
    reason(&found, name)
}

pub fn names_ours(text: &[u8]) -> bool {
    names(text, OURS)
}

fn names(text: &[u8], ours: &str) -> bool {
    let is_between = |c: char| !c.is_ascii_alphanumeric() && !"-_./".contains(c);
    String::from_utf8_lossy(text)
        .lines()
        .filter(|line| !line.trim_ascii_start().starts_with('#'))
        .any(|line| line.split(is_between).any(|word| word == ours))
}

fn entries_read(services: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    for line in services.lines() {
        let (path, value) = line.split_once('=').unwrap_or((line, ""));
        let mut parts = path.trim().splitn(3, '/').map(str::to_owned);
        let mut part = || parts.next().unwrap_or_default();
        let (name, kind) = (part(), part());
        let option = (part(), value.trim().to_owned());
        match entries.last_mut() {
            Some(last) if last.name == name && last.kind == kind => last.options.push(option),
            _ => entries.push(Entry {
                name,
                kind,
                options: vec![option],
                place: 0..0,
            }),
        }
    }
    entries
}

pub fn lines_of(text: &[u8]) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    let mut name: &[u8] = b"";
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        let is_kept = matches!(line.trim_ascii_start().first(), None | Some(b'#'));
        if !is_kept && !line[0].is_ascii_whitespace() {
            let mut sides = line.splitn(2, |byte| *byte == b'=');
            name = sides.next().unwrap_or_default().trim_ascii();
        }
        lines.push((if is_kept { b"".as_slice() } else { name }, line));
    }
    lines
}

pub fn value_of(lines: &[Line<'_>], name: &str) -> String {
    let mut value = String::new();
    for (_, line) in lines.iter().filter(|(of, _)| *of == name.as_bytes()) {
        let line = String::from_utf8_lossy(line);
        let mut part = &*line;
        if !line.starts_with(|c: char| c.is_ascii_whitespace()) {
            value.clear();
            part = line.split_once('=').map_or("", |(_, value)| value);
        }
        value.push(' ');
        value.push_str(part.trim());
    }
    value.trim().to_owned()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const MAIN: &str = "\
non_smtpd_milters =
cleanup_service_name = cleanup
header_checks =
mime_header_checks = $header_checks
nested_header_checks = $header_checks
receive_override_options =
mail_name = Postfix
myhostname = mail.example.test
";
    pub(crate) const SERVICES: &str = "\
pickup/unix/cleanup_service_name = keel-cleanup
keel-cleanup/unix/header_checks = regexp:/etc/keel-mail-filter/origin
keel-cleanup/unix/mime_header_checks =
keel-cleanup/unix/non_smtpd_milters = { unix:/run/keel-mail-filter/milter.sock, default_action=accept }
keel-cleanup/unix/milter_macro_daemon_name = keel-local
submission/inet/syslog_name = postfix/keel-submission
submission/inet/milter_macro_daemon_name = keel-submit
keel-webmail/unix/syslog_name = postfix/keel-webmail
keel-webmail/unix/milter_macro_daemon_name = keel-webmail
";

    fn seen(main: &str, services: &str) -> Option<Reason> {
        let wiring = Wiring {
            main: main.to_owned(),
            services: entries_read(services),
        };
        wiring.doubt().map(|doubt| doubt.reason)
    }

    #[test]
    fn a_wiring_that_may_sign_for_somebody_else_is_doubted() {
        assert_eq!(seen(MAIN, SERVICES), None);
        let with = |line: &str| format!("{SERVICES}{line}\n");
        let checks = "header_checks = regexp:/etc/keel-mail-filter/origin";
        for (reason, services) in [
            (Reason::NotWired, String::new()),
            (
                Reason::NotWired,
                SERVICES.replace(checks, "header_checks ="),
            ),
            (
                Reason::NotWired,
                with("keel-cleanup/inet/header_checks = regexp:/etc/other"),
            ),
            (Reason::NotWired, SERVICES.replace("= keel-local", "= mail")),
            (
                Reason::OtherService,
                with("smtp/inet/cleanup_service_name = keel-cleanup"),
            ),
            (
                Reason::OtherService,
                with("smtp/inet/milter_macro_daemon_name = keel-submit"),
            ),
            (
                Reason::OtherService,
                with("smtp/inet/milter_macro_daemon_name = keel-webmail"),
            ),
            (
                Reason::OtherService,
                SERVICES.replace("postfix/keel-submission", "postfix/submission"),
            ),
            (
                Reason::OtherService,
                SERVICES.replace("submission/inet/", "submission/unix/"),
            ),
            (
                Reason::OtherService,
                SERVICES.replace("keel-webmail/unix/", "keel-other/unix/"),
            ),
            (
                Reason::OtherService,
                SERVICES.replace("keel-webmail/unix/", "keel-webmail/inet/"),
            ),
            (
                Reason::OtherService,
                SERVICES.replace("postfix/keel-webmail", "postfix/webmail"),
            ),
            (Reason::SenderLine, with("pickup/unix/mail_name = a\u{1}b")),
        ] {
            assert_eq!(seen(MAIN, &services), Some(reason), "{services}");
        }
        for (reason, before, after) in [
            (
                Reason::OwnFilter,
                "non_smtpd_milters =",
                "non_smtpd_milters = inet:a",
            ),
            (
                Reason::OwnFilter,
                "receive_override_options =",
                "header_checks = regexp:/etc/a\nreceive_override_options = no_header_body_checks",
            ),
            (
                Reason::RulesSkipped,
                "receive_override_options =",
                "receive_override_options = no_header_body_checks",
            ),
            (Reason::OwnFilter, "= cleanup\n", "= keel-cleanup\n"),
            (
                Reason::OtherService,
                "mail_name = Postfix",
                "mail_name = Postfix\nmilter_macro_daemon_name = keel-submit",
            ),
            (Reason::SenderLine, "Postfix", "Post\rfix"),
            (Reason::SenderLine, "mail.example.test", "mail example"),
            (Reason::SenderLine, "mail.example.test", ""),
        ] {
            let main = MAIN.replace(before, after);
            assert_ne!(main, MAIN);
            assert_eq!(seen(&main, SERVICES), Some(reason), "{main}");
        }
    }
}
