use std::ops::Range;

use keel::setup::Fault;

use super::super::{Line, MAIN_CF, value_of};

pub(super) const FILE: &str = "/etc/postfix/master.cf";
pub(super) const CLEANUP: &str = "cleanup";
pub(super) const CLEANUP_NAME: &str = "cleanup_service_name";
pub(super) const PICKUP: &str = "pickup";
pub(super) const OURS: &str = "keel-cleanup";
const PICKED_UP: &str = "  -o cleanup_service_name=keel-cleanup\n";
const LEADS_TO_OURS: &str = "cleanup_service_name=keel-cleanup";
pub(super) const SERVICE: &str = include_str!("master.cf");
pub(super) const LOCAL_MILTERS: &str = "non_smtpd_milters";
pub(super) const MILTER: &str = "unix:/run/keel-mail-filter/milter.sock";
pub(super) const HEADER_CHECKS: &str = "header_checks";
pub(super) const ORIGIN: &str = "regexp:/etc/keel-mail-filter/origin";
const MIME_CHECKS: &str = "mime_header_checks";
const NESTED_CHECKS: &str = "nested_header_checks";
const OVERRIDES: &str = "receive_override_options";
pub(super) const FILTERS: [&str; 6] = [
    LOCAL_MILTERS,
    CLEANUP_NAME,
    HEADER_CHECKS,
    MIME_CHECKS,
    NESTED_CHECKS,
    OVERRIDES,
];
const FIELDS: usize = 8;

pub(super) struct Entry {
    pub(super) name: String,
    kind: String,
    options: Vec<(String, String)>,
    place: Range<usize>,
}

impl Entry {
    pub(super) fn option(&self, name: &str) -> Option<&str> {
        let mut options = self.options.iter().rev();
        let found = options.find(|(known, _)| known == name)?;
        Some(&found.1)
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

pub(super) fn other_filter(main: &[Line<'_>], entries: &[Entry]) -> Option<String> {
    let named =
        |name: &str| -> Vec<&Entry> { entries.iter().filter(|entry| entry.name == name).collect() };
    let pickups = named(PICKUP);
    let sets_its_own = |pickup: &&Entry| pickup.option(OVERRIDES).is_some();
    let is_overridden = !pickups.is_empty() && pickups.iter().all(sets_its_own);
    for name in FILTERS {
        let value = value_of(main, name);
        if !is_free(name, &value) && !(name == OVERRIDES && is_overridden) {
            return Some(reason(&format!("{MAIN_CF} sets {name} = {value}"), name));
        }
    }
    let cleanups = named(CLEANUP);
    if let Some((name, _)) = cleanups.iter().find_map(|entry| entry.options.first()) {
        let found = format!("{FILE} gives the service {CLEANUP} its own {name}");
        return Some(reason(&found, name));
    }
    for pickup in pickups {
        for name in FILTERS.into_iter().filter(|name| *name != LOCAL_MILTERS) {
            let is_fine = |value: &str| match name {
                CLEANUP_NAME => value == OURS,
                _ => is_free(name, value),
            };
            if let Some(value) = pickup.option(name)
                && !is_fine(value)
            {
                let found = format!(
                    "{FILE} gives the service {PICKUP}/{} {name}={value}",
                    pickup.kind
                );
                return Some(reason(&found, name));
            }
        }
    }
    None
}

pub(super) fn wired(before: &[u8]) -> Result<(Vec<u8>, bool), Fault> {
    let entries = entries_of(before);
    let named =
        |name: &str| -> Vec<&Entry> { entries.iter().filter(|entry| entry.name == name).collect() };
    let pickups = named(PICKUP);
    let [pickup] = pickups[..] else {
        return Err(Fault::refused(
            "own_master_cf",
            format!(
                "{FILE} has {} services named {PICKUP} instead of one, so it is not known how the programs of this server send their mail; the setup changes nothing",
                pickups.len()
            ),
        ));
    };
    let is_wired = pickup.option(CLEANUP_NAME) == Some(OURS);
    let mut edits = Vec::new();
    if !is_wired {
        let end = pickup.place.end;
        edits.push((end..end, PICKED_UP));
    }
    let mut text = SERVICE;
    for entry in named(OURS) {
        edits.push((entry.place.clone(), text));
        text = "";
    }
    if !text.is_empty() {
        edits.push((before.len()..before.len(), text));
    }
    edits.sort_by_key(|(place, _)| place.start);
    let (mut after, mut at) = (Vec::new(), 0);
    for (place, text) in edits {
        after.extend_from_slice(&before[at..place.start]);
        if !matches!(after.last(), None | Some(b'\n')) {
            after.push(b'\n');
        }
        after.extend_from_slice(text.as_bytes());
        at = place.end;
    }
    after.extend_from_slice(&before[at..]);
    Ok((after, is_wired))
}

pub(super) fn unwired(before: &[u8], main: &[u8]) -> Result<Vec<u8>, Fault> {
    let entries = entries_of(before);
    let (mut after, mut at) = (Vec::with_capacity(before.len()), 0);
    for entry in &entries {
        let place = entry.place.clone();
        after.extend_from_slice(&before[at..place.start]);
        at = place.end;
        match entry.name.as_str() {
            OURS => {}
            PICKUP => after.extend(without_ours(&before[place])),
            _ => after.extend_from_slice(&before[place]),
        }
    }
    after.extend_from_slice(&before[at..]);
    let left = |entry: &Entry| {
        let mut options = entry.options.clone();
        if entry.name == PICKUP {
            options.retain(|(name, value)| name != CLEANUP_NAME || value != OURS);
        }
        (entry.name.clone(), entry.kind.clone(), options)
    };
    let wanted = entries.iter().filter(|entry| entry.name != OURS).map(left);
    let found = entries_of(&after);
    let found = found
        .into_iter()
        .map(|entry| (entry.name, entry.kind, entry.options));
    if !wanted.eq(found) {
        return Err(Fault::refused(
            "own_master_cf",
            format!(
                "the setup cannot take the signer of keel out of {FILE} by itself; take {CLEANUP_NAME}={OURS} of the service {PICKUP} and the service {OURS} out of the file, run postfix reload and the setup again"
            ),
        ));
    }
    let entries = entries_of(&after);
    let namer = entries
        .iter()
        .find(|entry| names_ours(&after[entry.place.clone()]))
        .map(|entry| format!("the service {}/{} of {FILE}", entry.name, entry.kind))
        .or_else(|| names_ours(main).then(|| MAIN_CF.to_owned()));
    match namer {
        None => Ok(after),
        Some(namer) => Err(Fault::refused(
            "own_master_cf",
            format!(
                "{namer} names {OURS} as well, and its mail would be stuck without that service, so the setup does not take the signer of keel out of {FILE} and changes nothing; take {OURS} out of {namer}, run postfix reload and the setup again"
            ),
        )),
    }
}

fn names_ours(text: &[u8]) -> bool {
    let is_between = |c: char| !c.is_ascii_alphanumeric() && !"-_./".contains(c);
    String::from_utf8_lossy(text)
        .lines()
        .filter(|line| !line.trim_ascii_start().starts_with('#'))
        .any(|line| line.split(is_between).any(|word| word == OURS))
}

fn without_ours(entry: &[u8]) -> Vec<u8> {
    let mut left = Vec::with_capacity(entry.len());
    for line in entry.split_inclusive(|byte| *byte == b'\n') {
        let is_comment = line.trim_ascii_start().starts_with(b"#");
        match std::str::from_utf8(line) {
            Ok(text) if !is_comment && words_of(text).contains(&LEADS_TO_OURS) => {
                let text = text.replace(PICKED_UP.trim(), "");
                if !text.trim().is_empty() {
                    left.extend_from_slice(text.as_bytes());
                }
            }
            _ => left.extend_from_slice(line),
        }
    }
    left
}

pub(super) fn entries_read(services: &str) -> Vec<Entry> {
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

pub(super) fn entries_of(text: &[u8]) -> Vec<Entry> {
    let mut whole: Vec<(Range<usize>, String)> = Vec::new();
    let mut end = 0;
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        let start = end;
        end += line.len();
        if matches!(line.trim_ascii_start().first(), None | Some(b'#')) {
            continue;
        }
        let words = String::from_utf8_lossy(line);
        match whole.last_mut() {
            Some((place, said)) if line[0].is_ascii_whitespace() => {
                place.end = end;
                said.push_str(&words);
            }
            _ => whole.push((start..end, words.into_owned())),
        }
    }
    whole
        .into_iter()
        .map(|(place, said)| {
            let words = words_of(&said);
            let word = |at: usize| words.get(at).copied().unwrap_or_default().to_owned();
            Entry {
                name: word(0),
                kind: word(1),
                options: options_of(words.get(FIELDS..).unwrap_or_default()),
                place,
            }
        })
        .collect()
}

fn words_of(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let end = match rest.starts_with('{') {
            true => end_of_braces(rest),
            false => rest.find(char::is_whitespace),
        };
        let (word, left) = rest.split_at(end.unwrap_or(rest.len()));
        words.push(word);
        rest = left.trim_start();
    }
    words
}

fn end_of_braces(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (at, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(at + c.len_utf8());
        }
    }
    None
}

fn options_of(words: &[&str]) -> Vec<(String, String)> {
    let mut options = Vec::new();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let setting = match word.strip_prefix("-o") {
            Some("") => words.next().copied(),
            joined => joined,
        };
        let Some(setting) = setting else {
            continue;
        };
        let bare = setting
            .strip_prefix('{')
            .and_then(|inside| inside.strip_suffix('}'))
            .unwrap_or(setting);
        let (name, value) = bare.split_once('=').unwrap_or((bare, ""));
        options.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    options
}

#[cfg(test)]
mod tests {
    use super::super::super::lines_of;
    use super::*;

    const STOCK: &str = "\
# service type  private unpriv  chroot  wakeup  maxproc command + args
smtp      inet  n       -       y       -       -       smtpd
#smtp      inet  n       -       y       -       1       postscreen
pickup    unix  n       -       y       60      1       pickup
cleanup   unix  n       -       y       -       0       cleanup
maildrop  unix  -       n       n       -       -       pipe
  flags=DRXhu user=vmail argv=/usr/bin/maildrop -d ${recipient}
";

    fn through(master: &str) -> (String, bool) {
        let (after, is_wired) = wired(master.as_bytes()).unwrap();
        (String::from_utf8(after).unwrap(), is_wired)
    }

    fn back(master: &str) -> Result<String, Fault> {
        unwired(master.as_bytes(), b"").map(|after| String::from_utf8(after).unwrap())
    }

    #[test]
    fn local_mail_is_led_to_our_service_and_every_other_byte_stays() {
        let line = "pickup    unix  n       -       y       60      1       pickup\n";
        let pickup = [line, PICKED_UP].concat();
        let (after, is_wired) = through(STOCK);
        assert!(!is_wired);
        assert_eq!(after, STOCK.replace(line, &pickup) + SERVICE);
        assert_eq!(through(&after), (after.clone(), true));

        let older = after.replace("  -o milter_macro_daemon_name=keel-local\n", "");
        assert_ne!(older, after);
        let doubled = older + "# kept\nkeel-cleanup unix n - n - 0 cleanup\n  -v\n";
        assert_eq!(through(&doubled), (after + "# kept\n", true));

        let last = "cleanup unix n - y - 0 cleanup\npickup fifo n - - 60 1 pickup\n  # a\n  -v";
        let (after, _) = through(last);
        assert_eq!(after, format!("{last}\n{PICKED_UP}{SERVICE}"));
    }

    #[test]
    fn ours_is_taken_out_and_every_other_byte_stays() {
        let (whole, _) = through(STOCK);
        assert_eq!(back(&whole).unwrap(), STOCK);
        assert_eq!(back(STOCK).unwrap(), STOCK);

        let rest = "# of root\nsmtps inet n - y - - smtpd\n  -o a=b\n";
        let own = "pickup unix n - y 60 1 pickup\n    # of root\n    -o a=caf\u{e9}\n";
        let ours = "    -o cleanup_service_name=keel-cleanup\n";
        let text = [own, ours, "    -v\n", SERVICE, rest].concat();
        assert_eq!(back(&text).unwrap(), [own, "    -v\n", rest].concat());
        let joined = "pickup unix n - y 60 1 pickup -o cleanup_service_name=keel-cleanup -v\n";
        assert_eq!(back(joined).unwrap(), "pickup unix n - y 60 1 pickup  -v\n");

        let other = own.to_owned() + "  -o cleanup_service_name=keel-cleanup2\n";
        assert_eq!(back(&other).unwrap(), other);
        let refused = back(&(own.to_owned() + "  -o { cleanup_service_name = keel-cleanup }\n"));
        assert!(
            matches!(
                refused,
                Err(Fault::Refused {
                    key: "own_master_cf",
                    ..
                })
            ),
            "{refused:?}"
        );
    }

    #[test]
    fn a_way_of_its_own_for_local_mail_is_seen() {
        let pickup = "pickup unix n - y 60 1 pickup\n";
        let ours = [pickup, PICKED_UP].concat();
        let seen = |main: &str, master: &str| {
            other_filter(&lines_of(main.as_bytes()), &entries_of(master.as_bytes()))
        };
        let skips = "receive_override_options = no_address_mappings,\n no_header_body_checks\n";
        for (named, main, master) in [
            (
                "cleanup_service_name=pre",
                "",
                format!("{pickup}  -o cleanup_service_name=pre\n"),
            ),
            (
                "cleanup_service_name=pre",
                "",
                format!("{pickup}  -v\n# a\n  -ocleanup_service_name=pre\n"),
            ),
            (
                "cleanup_service_name=pre",
                "",
                format!("{ours}  -o {{ cleanup_service_name = pre }}\n"),
            ),
            (
                "its own body_checks",
                "",
                format!("{pickup}cleanup unix n - y - 0 cleanup\n  -o body_checks=regexp:/a\n"),
            ),
            (
                "header_checks=pcre:/a",
                "",
                format!("{ours}  -o header_checks=pcre:/a\n"),
            ),
            (
                "non_smtpd_milters = inet:a",
                "non_smtpd_milters = inet:a\n",
                ours.clone(),
            ),
            (
                "main.cf sets header_checks",
                "header_checks = pcre:/a\n",
                ours.clone(),
            ),
            (
                "mime_header_checks",
                "mime_header_checks = pcre:/a\n",
                ours.clone(),
            ),
            (
                "nested_header_checks",
                "nested_header_checks = $header_checks pcre:/a\n",
                ours.clone(),
            ),
            (
                "no_header_body_checks, so postfix skips",
                skips,
                ours.clone(),
            ),
            (
                "receive_override_options = $own",
                "receive_override_options = $own\n",
                ours.clone(),
            ),
            (
                "receive_override_options=no_header_body_checks, so postfix skips",
                "",
                format!("{ours}  -o receive_override_options=no_header_body_checks\n"),
            ),
        ] {
            let found = seen(main, &master);
            assert!(
                found.as_ref().is_some_and(|found| found.contains(named)),
                "{named}: {found:?}"
            );
        }
        let defaults = "header_checks =\nmime_header_checks = $header_checks\nnested_header_checks = ${header_checks}\nreceive_override_options = no_address_mappings\nnon_smtpd_milters =\n";
        for (main, master) in [
            ("", STOCK.to_owned()),
            (defaults, ours.clone()),
            (skips, format!("{ours}  -o receive_override_options=\n")),
        ] {
            assert_eq!(seen(main, &master), None);
        }
    }

    #[test]
    fn a_server_without_one_way_for_local_mail_is_refused() {
        let pickup = "pickup unix n - y 60 1 pickup\n";
        for master in [
            STOCK.replace("pickup  ", "#pickup "),
            [pickup, pickup].concat(),
        ] {
            let refused = wired(master.as_bytes());
            assert!(
                matches!(
                    refused,
                    Err(Fault::Refused {
                        key: "own_master_cf",
                        ..
                    })
                ),
                "{refused:?}"
            );
        }
    }
}
