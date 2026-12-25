use std::iter::once;

use roxmltree::{Document, Node};

use crate::{Kept, Lock, LockMode, xml};

const YEAR: u32 = 365;
const VERSIONING: [&str; 2] = ["MfaDelete", "Status"];
const ACTIONS: [&str; 5] = [
    "AbortIncompleteMultipartUpload",
    "Expiration",
    "NoncurrentVersionExpiration",
    "NoncurrentVersionTransition",
    "Transition",
];
const RULE: [&str; 4] = ["Filter", "ID", "Prefix", "Status"];
const EXPIRATION: [&str; 3] = ["Date", "Days", "ExpiredObjectDeleteMarker"];
const OLD_EXPIRATION: [&str; 2] = ["NewerNoncurrentVersions", "NoncurrentDays"];

pub(crate) fn versions(document: &Document<'_>) -> Option<bool> {
    let root = document.root_element();
    let familiar = xml::is(document, "VersioningConfiguration") && xml::consists(root, &VERSIONING);
    familiar.then(|| xml::child(root, "Status") == Some("Enabled"))
}

pub(crate) fn old_versions(document: &Document<'_>, ours: &str) -> Option<Kept> {
    let root = document.root_element();
    if !xml::is(document, "LifecycleConfiguration") || !xml::consists(root, &["Rule"]) {
        return None;
    }
    let mut shortest: Option<u32> = None;
    for rule in xml::named(root, "Rule").filter(|rule| may_reach(*rule, ours)) {
        let acts = ACTIONS.iter().any(|name| xml::has(rule, name));
        let familiar = acts
            && xml::consists(rule, &[&RULE[..], &ACTIONS].concat())
            && xml::named(rule, "Expiration").all(|part| xml::consists(part, &EXPIRATION));
        if !familiar {
            return None;
        }
        for part in xml::named(rule, "NoncurrentVersionExpiration") {
            if !xml::consists(part, &OLD_EXPIRATION) {
                return None;
            }
            let days = number(part, "NoncurrentDays")?;
            shortest = Some(shortest.map_or(days, |least| least.min(days)));
        }
    }
    Some(shortest.map_or(Kept::Forever, Kept::Days))
}

fn may_reach(rule: Node<'_, '_>, ours: &str) -> bool {
    let status = xml::sole(rule, "Status").and_then(|status| status.text());
    if status == Some("Disabled") {
        return false;
    }
    let filters = || xml::named(rule, "Filter");
    let mut prefixes = once(rule)
        .chain(filters())
        .chain(filters().flat_map(|filter| xml::named(filter, "And")))
        .flat_map(|part| xml::named(part, "Prefix"))
        .map(|prefix| prefix.text().unwrap_or_default())
        .peekable();
    prefixes.peek().is_none()
        || prefixes.any(|prefix| ours.starts_with(prefix) || prefix.starts_with(ours))
}

pub(crate) fn lock(document: &Document<'_>) -> Option<Lock> {
    let rule = xml::sole(document.root_element(), "Rule")?;
    let retention = xml::sole(rule, "DefaultRetention")?;
    let mode = match xml::sole(retention, "Mode")?.text()? {
        "GOVERNANCE" => LockMode::Governance,
        "COMPLIANCE" => LockMode::Compliance,
        _ => return None,
    };
    let days = match (xml::has(retention, "Days"), xml::has(retention, "Years")) {
        (true, false) => number(retention, "Days")?,
        (false, true) => number(retention, "Years")?.checked_mul(YEAR)?,
        _ => return None,
    };
    (days > 0).then_some(Lock::new(mode, days))
}

fn number(node: Node<'_, '_>, name: &str) -> Option<u32> {
    xml::sole(node, name)?.text()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "<NoncurrentVersionExpiration><NoncurrentDays>30</NoncurrentDays></NoncurrentVersionExpiration>";
    const ON: &str = "<Status>Enabled</Status>";

    fn kept(rules: &str, ours: &str) -> Option<Kept> {
        let text = format!("<LifecycleConfiguration>{rules}</LifecycleConfiguration>");
        old_versions(&xml::document(&text).unwrap(), ours)
    }

    #[test]
    fn a_rule_counts_when_it_is_on_and_may_reach_the_prefix() {
        let days = Some(Kept::Days(30));
        for (chosen, expected) in [
            ("", days),
            ("<Filter/>", days),
            ("<Prefix/>", days),
            ("<Prefix>a b</Prefix>", days),
            ("<Prefix>a b/c/</Prefix>", days),
            ("<Prefix>a b/c/d</Prefix>", days),
            ("<Prefix>a b/d/</Prefix>", Some(Kept::Forever)),
            ("<Prefix>/a b/c/</Prefix>", Some(Kept::Forever)),
            (
                "<Filter><Prefix>other/</Prefix></Filter>",
                Some(Kept::Forever),
            ),
            (
                "<Filter><And><Prefix>other/</Prefix><Tag><Key>k</Key><Value>v</Value></Tag></And></Filter>",
                Some(Kept::Forever),
            ),
            (
                "<Filter><And><Prefix>a b/</Prefix><Tag><Key>k</Key><Value>v</Value></Tag></And></Filter>",
                days,
            ),
            (
                "<Filter><Tag><Key>k</Key><Value>v</Value></Tag></Filter>",
                days,
            ),
            (
                "<Filter><ObjectSizeGreaterThan>9</ObjectSizeGreaterThan></Filter>",
                days,
            ),
            ("<Filter><Not><Prefix>a b/</Prefix></Not></Filter>", days),
            ("<Prefix/><Filter><Prefix>other/</Prefix></Filter>", days),
        ] {
            let rule = |status: &str| format!("<Rule>{status}{chosen}{OLD}</Rule>");
            assert_eq!(kept(&rule(ON), "a b/c/"), expected, "{chosen}");
            assert_eq!(kept(&rule(""), "a b/c/"), expected, "{chosen}");
            assert_eq!(kept(&rule(ON), ""), days, "{chosen}");
            let off = rule("<Status>Disabled</Status>");
            assert_eq!(kept(&off, "a b/c/"), Some(Kept::Forever), "{chosen}");
        }
    }

    #[test]
    fn the_shortest_term_of_old_versions_counts_and_a_rule_not_understood_leaves_it_unknown() {
        let old = |parts: &str| {
            format!("<NoncurrentVersionExpiration>{parts}</NoncurrentVersionExpiration>")
        };
        let term = |days: &str| old(&format!("<NoncurrentDays>{days}</NoncurrentDays>"));
        let newer = "<NewerNoncurrentVersions>5</NewerNoncurrentVersions>";
        for (first, second, expected) in [
            (term("30"), term("7"), Some(Kept::Days(7))),
            (term("7"), term("30"), Some(Kept::Days(7))),
            (term("0"), String::new(), Some(Kept::Days(0))),
            (
                "<Expiration><Days>1</Days></Expiration>".to_owned(),
                "<Expiration><ExpiredObjectDeleteMarker>true</ExpiredObjectDeleteMarker></Expiration>".to_owned(),
                Some(Kept::Forever),
            ),
            (
                "<NoncurrentVersionTransition><NoncurrentDays>1</NoncurrentDays><StorageClass>GLACIER</StorageClass></NoncurrentVersionTransition>".to_owned(),
                term("9"),
                Some(Kept::Days(9)),
            ),
            (
                old(&format!("{newer}<NoncurrentDays>30</NoncurrentDays>")),
                String::new(),
                Some(Kept::Days(30)),
            ),
            (old(newer), term("30"), None),
            (old(""), String::new(), None),
            (term(""), String::new(), None),
            (term("-1"), String::new(), None),
            (term("4294967296"), String::new(), None),
            (
                old("<NoncurrentDays>30</NoncurrentDays><NoncurrentDays>1</NoncurrentDays>"),
                String::new(),
                None,
            ),
            (
                old("<NoncurrentDays>30</NoncurrentDays><NoncurrentHours>1</NoncurrentHours>"),
                String::new(),
                None,
            ),
            (
                "<DelMarkerExpiration><Days>1</Days></DelMarkerExpiration>".to_owned(),
                term("30"),
                None,
            ),
            (
                "<Expiration><Days>1</Days></Expiration><DelMarkerExpiration><Days>1</Days></DelMarkerExpiration>".to_owned(),
                String::new(),
                None,
            ),
            (
                "<Expiration><Days>1</Days><ExpiredObjectAllVersions>true</ExpiredObjectAllVersions></Expiration>".to_owned(),
                term("30"),
                None,
            ),
            (
                "<Action><Delete/></Action><Condition><Age>1</Age></Condition>".to_owned(),
                String::new(),
                None,
            ),
        ] {
            let off = format!("<Rule><Status>Disabled</Status>{}</Rule>", term("1"));
            let rule = |parts: &str| match parts {
                "" => off.clone(),
                parts => format!("<Rule>{ON}{parts}</Rule>"),
            };
            let rules = format!("{}{}", rule(&first), rule(&second));
            assert_eq!(kept(&rules, "panel/"), expected, "{rules}");
        }
        assert_eq!(kept("", "panel/"), Some(Kept::Forever));
        for unknown in ["<Rules/>", "<Rule/>", "<Error/>", "no rules"] {
            assert_eq!(kept(unknown, "panel/"), None, "{unknown}");
        }
    }

    #[test]
    fn the_default_lock_has_a_known_mode_and_one_term_in_days() {
        use LockMode::{Compliance, Governance};
        for (parts, expected) in [
            (
                "<Mode>GOVERNANCE</Mode><Days>30</Days>",
                Some((Governance, 30)),
            ),
            (
                "<Mode>COMPLIANCE</Mode><Days>1</Days>",
                Some((Compliance, 1)),
            ),
            (
                "<Years>2</Years><Mode>COMPLIANCE</Mode>",
                Some((Compliance, 730)),
            ),
            ("<Mode>COMPLIANCE</Mode>", None),
            ("<Days>30</Days>", None),
            ("<Mode>LEGAL</Mode><Days>30</Days>", None),
            ("<Mode>COMPLIANCE</Mode><Days>0</Days>", None),
            ("<Mode>COMPLIANCE</Mode><Days>a</Days>", None),
            (
                "<Mode>COMPLIANCE</Mode><Days>1</Days><Years>1</Years>",
                None,
            ),
            ("<Mode>COMPLIANCE</Mode><Years>99999999</Years>", None),
        ] {
            let text = format!(
                "<ObjectLockConfiguration><Rule><DefaultRetention>{parts}</DefaultRetention></Rule></ObjectLockConfiguration>"
            );
            let found = lock(&xml::document(&text).unwrap());
            let expected = expected.map(|(mode, days)| Lock::new(mode, days));
            assert_eq!(found, expected, "{parts}");
        }
    }
}
