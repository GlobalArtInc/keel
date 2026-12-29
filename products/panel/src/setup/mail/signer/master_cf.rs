use std::ops::Range;

use keel::setup::Fault;

use super::super::{Line, value_of};
use super::own_milter;

pub(super) const FILE: &str = "/etc/postfix/master.cf";
pub(super) const CLEANUP: &str = "cleanup";
pub(super) const CLEANUP_NAME: &str = "cleanup_service_name";
const PICKUP: &str = "pickup";
const OURS: &str = "keel-cleanup";
const PICKED_UP: &str = "  -o cleanup_service_name=keel-cleanup\n";
const SERVICE: &str = include_str!("master.cf");
const ORIGIN: &str = "regexp:/etc/keel-mail-filter/origin";
const HEADER_CHECKS: &str = "header_checks";
const OF_THE_PARTS: [&str; 2] = ["mime_header_checks", "nested_header_checks"];
const FIELDS: usize = 8;

struct Entry {
    name: String,
    kind: String,
    options: Vec<(String, String)>,
    place: Range<usize>,
}

impl Entry {
    fn option(&self, name: &str) -> Option<&str> {
        let mut options = self.options.iter().rev();
        let found = options.find(|(known, _)| known == name)?;
        Some(&found.1)
    }
}

pub(super) fn service_of(main: &[Line<'_>]) -> String {
    let foreign = value_of(main, HEADER_CHECKS);
    let whole = match foreign.as_str() {
        "" => ORIGIN.to_owned(),
        foreign => format!("{ORIGIN}, {foreign}"),
    };
    let mut service = SERVICE.replace(&place_of(HEADER_CHECKS), &whole);
    for name in OF_THE_PARTS {
        let is_set = main.iter().any(|(known, _)| *known == name.as_bytes());
        let value = match is_set {
            true => with_foreign(&value_of(main, name), &foreign),
            false => foreign.clone(),
        };
        service = service.replace(&place_of(name), &value);
    }
    service
}

fn place_of(name: &str) -> String {
    format!("@{name}@")
}

fn with_foreign(value: &str, foreign: &str) -> String {
    let value = value
        .replace("${header_checks}", foreign)
        .replace("$(header_checks)", foreign);
    let mut parts = value.split("$header_checks");
    let mut whole = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let is_longer = part.starts_with(|c: char| c == '_' || c.is_ascii_alphanumeric());
        whole.push_str(match is_longer {
            true => "$header_checks",
            false => foreign,
        });
        whole.push_str(part);
    }
    whole
}

pub(super) fn wired(before: &[u8], service: &str) -> Result<(Vec<u8>, bool), Fault> {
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
    let mut cleanups = named(CLEANUP).into_iter();
    if let Some((name, _)) = cleanups.find_map(|entry| entry.options.first()) {
        return Err(own_milter(&format!(
            "{FILE} gives the service {CLEANUP} its own {name}"
        )));
    }
    let is_wired = match pickup.option(CLEANUP_NAME) {
        None => false,
        Some(OURS) => true,
        Some(other) => {
            return Err(own_milter(&format!(
                "{FILE} gives the service {PICKUP}/{} {CLEANUP_NAME}={other}",
                pickup.kind
            )));
        }
    };
    let mut edits = Vec::new();
    if !is_wired {
        let end = pickup.place.end;
        edits.push((end..end, PICKED_UP));
    }
    let mut text = service;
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

fn entries_of(text: &[u8]) -> Vec<Entry> {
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

    fn service(main: &str) -> String {
        service_of(&lines_of(main.as_bytes()))
    }

    fn through(master: &str) -> Result<(String, bool), Fault> {
        let (after, is_wired) = wired(master.as_bytes(), &service(""))?;
        Ok((String::from_utf8(after).unwrap(), is_wired))
    }

    fn checks(main: &str) -> Vec<String> {
        let service = service(main);
        let lines = service
            .lines()
            .filter(|line| line.contains("header_checks"));
        lines
            .map(|line| {
                let (_, value) = line.split_once(" = ").unwrap();
                value.trim_end_matches('}').trim().to_owned()
            })
            .collect()
    }

    #[test]
    fn local_mail_is_led_to_our_service_and_every_other_byte_stays() {
        let line = "pickup    unix  n       -       y       60      1       pickup\n";
        let pickup = [line, PICKED_UP].concat();
        let (after, is_wired) = through(STOCK).unwrap();
        assert!(!is_wired);
        assert_eq!(after, STOCK.replace(line, &pickup) + &service(""));
        assert_eq!(through(&after).unwrap(), (after.clone(), true));

        let older = after.replace("  -o milter_macro_daemon_name=keel-local\n", "");
        assert_ne!(older, after);
        let doubled = older + "# kept\nkeel-cleanup unix n - n - 0 cleanup\n  -v\n";
        assert_eq!(through(&doubled).unwrap(), (after + "# kept\n", true));

        let last = "cleanup unix n - y - 0 cleanup\npickup fifo n - - 60 1 pickup\n  # a\n  -v";
        let (after, _) = through(last).unwrap();
        assert_eq!(after, format!("{last}\n{PICKED_UP}{}", service("")));
    }

    #[test]
    fn a_way_of_its_own_for_local_mail_is_refused() {
        let pickup = "pickup unix n - y 60 1 pickup\n";
        for (key, master) in [
            (
                "own_milter",
                format!("{pickup}  -o cleanup_service_name=pre\n"),
            ),
            (
                "own_milter",
                format!("{pickup}  -v\n# a\n  -ocleanup_service_name=pre\n"),
            ),
            (
                "own_milter",
                format!("{pickup}  -o {{ cleanup_service_name = pre }}\n"),
            ),
            (
                "own_milter",
                format!(
                    "{pickup}  -o cleanup_service_name=keel-cleanup -o cleanup_service_name=pre\n"
                ),
            ),
            (
                "own_milter",
                format!("{pickup}cleanup unix n - y - 0 cleanup\n  -o body_checks=regexp:/a\n"),
            ),
            ("own_master_cf", STOCK.replace("pickup  ", "#pickup ")),
            ("own_master_cf", [pickup, pickup].concat()),
        ] {
            let refused = through(&master);
            assert!(
                matches!(refused, Err(Fault::Refused { key: found, .. }) if found == key),
                "{master} {refused:?}"
            );
        }
    }

    #[test]
    fn checks_of_headers_of_the_server_go_on_after_ours_and_ours_never_reach_the_parts() {
        let ours = "regexp:/etc/keel-mail-filter/origin";
        assert_eq!(checks(""), [ours, "", ""]);
        assert_eq!(checks("header_checks =\n"), [ours, "", ""]);
        let after = format!("{ours}, regexp:/etc/a, pcre:/etc/b");
        assert_eq!(
            checks("header_checks = regexp:/etc/a,\n  pcre:/etc/b\n"),
            [
                after.as_str(),
                "regexp:/etc/a, pcre:/etc/b",
                "regexp:/etc/a, pcre:/etc/b"
            ]
        );
        assert_eq!(
            checks(
                "header_checks = regexp:/etc/a\nmime_header_checks = ${header_checks} $header_checks $header_checks_x\nnested_header_checks =\n"
            ),
            [
                format!("{ours}, regexp:/etc/a").as_str(),
                "regexp:/etc/a regexp:/etc/a $header_checks_x",
                ""
            ]
        );
    }
}
