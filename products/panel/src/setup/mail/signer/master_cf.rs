use keel::setup::Fault;
use keel_hosting_mail::wiring::{
    CLEANUP_NAME, Entry, MAIN_CF, MASTER_CF, OURS, PICKUP, names_ours,
};

use crate::setup::mail::master_cf::{edited, entries_of, placing, words_of};

const PICKED_UP: &str = "  -o cleanup_service_name=keel-cleanup\n";
const LEADS_TO_OURS: &str = "cleanup_service_name=keel-cleanup";
pub(super) const SERVICE: &str = include_str!("master.cf");

pub(super) fn wired(before: &[u8]) -> Result<(Vec<u8>, bool), Fault> {
    let entries = entries_of(before);
    let named =
        |name: &str| -> Vec<&Entry> { entries.iter().filter(|entry| entry.name == name).collect() };
    let pickups = named(PICKUP);
    let [pickup] = pickups[..] else {
        return Err(Fault::refused(
            "own_master_cf",
            format!(
                "{MASTER_CF} has {} services named {PICKUP} instead of one, so it is not known how the programs of this server send their mail; the setup changes nothing",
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
    edits.extend(placing(before, &named(OURS), SERVICE));
    let after = edited(before, edits);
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
                "the setup cannot take the signer of keel out of {MASTER_CF} by itself; take {CLEANUP_NAME}={OURS} of the service {PICKUP} and the service {OURS} out of the file, run postfix reload and the setup again"
            ),
        ));
    }
    let entries = entries_of(&after);
    let namer = entries
        .iter()
        .find(|entry| names_ours(&after[entry.place.clone()]))
        .map(|entry| format!("the service {}/{} of {MASTER_CF}", entry.name, entry.kind))
        .or_else(|| names_ours(main).then(|| MAIN_CF.to_owned()));
    match namer {
        None => Ok(after),
        Some(namer) => Err(Fault::refused(
            "own_master_cf",
            format!(
                "{namer} names {OURS} as well, and its mail would be stuck without that service, so the setup does not take the signer of keel out of {MASTER_CF} and changes nothing; take {OURS} out of {namer}, run postfix reload and the setup again"
            ),
        )),
    }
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

#[cfg(test)]
mod tests {
    use keel_hosting_mail::wiring::{lines_of, other_filter};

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
                found
                    .as_ref()
                    .is_some_and(|other| other.found.contains(named)),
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
