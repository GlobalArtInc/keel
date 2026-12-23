use proptest::prelude::*;
use proptest::test_runner::{Config, TestCaseError};

use super::normalise::is_owner;
use super::{
    DISPLAY_MAX, PROBLEMS_MAX, PdnsRow, PlannedZone, RecordKind, TTL_MAX, TTL_MIN, VALUE_MAX,
    from_master, from_pdns,
};

const CASES: u32 = 2048;
const PIECES: [&str; 40] = [
    " ",
    "\t",
    "\n",
    "\r\n",
    "\"",
    "\\",
    "\\\"",
    "\\065",
    "\\300",
    "\\.",
    ";",
    "(",
    ")",
    "@",
    ".",
    "$ORIGIN sub.example.org.",
    "$ORIGIN .",
    "$TTL 1h30m",
    "$TTL 99999999999",
    "$INCLUDE /etc/passwd",
    "$GENERATE 1-9 h$ A 192.0.2.$",
    "@ IN SOA ns1 hostmaster 1 2 3 4 5",
    "www",
    "*",
    "IN",
    "CH",
    "3600",
    "1w",
    "A 192.0.2.1",
    "AAAA 2001:db8::1",
    "CNAME web",
    "MX 10 mail",
    "SRV 1 2 3 sip.example.org.",
    "TXT \"v=spf1 -all\"",
    "CAA 0 issue \"ca.example.net\"",
    "NS ns1.example.net.",
    "TYPE65 \\# 0",
    "\u{0}",
    "\u{e9}",
    "caf\u{e9}",
];

fn config() -> Config {
    let from_environment = Config::default();
    Config {
        cases: from_environment.cases.max(CASES),
        failure_persistence: None,
        ..from_environment
    }
}

fn file() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        prop::collection::vec(prop::sample::select(PIECES.to_vec()), 0..64)
            .prop_map(|pieces| pieces.concat().into_bytes()),
        prop::collection::vec(any::<u8>(), 0..512),
    ]
}

const NAMES: [&str; 8] = [
    "example.org",
    "www.example.org",
    "www.example.org.",
    "a.b.example.org..",
    "_sip._tcp.example.org",
    "www.example.net",
    "caf\u{e9}.example.org",
    "",
];
const KINDS: [&str; 13] = [
    "A", "AAAA", "CNAME", "MX", "TXT", "NS", "SRV", "CAA", "SOA", "PTR", "LUA", "mx", "",
];

fn rows() -> impl Strategy<Value = Vec<PdnsRow>> {
    let row = (
        prop::sample::select(NAMES.to_vec()),
        prop::sample::select(KINDS.to_vec()),
        file(),
        any::<Option<i64>>(),
        any::<Option<i64>>(),
        any::<bool>(),
    )
        .prop_map(|(name, kind, content, ttl, prio, disabled)| PdnsRow {
            name: name.to_owned(),
            kind: kind.to_owned(),
            content: String::from_utf8_lossy(&content).into_owned(),
            ttl,
            prio,
            disabled,
        });
    prop::collection::vec(row, 0..16)
}

fn bounded(planned: &PlannedZone, sources: usize) -> Result<(), TestCaseError> {
    prop_assert!(planned.records.len() <= sources);
    prop_assert!(planned.problems.len() <= PROBLEMS_MAX + 1);
    for problem in &planned.problems {
        for value in problem.params.values() {
            prop_assert!(value.len() <= DISPLAY_MAX + 3);
            prop_assert!(value.bytes().all(|byte| (0x20..0x7f).contains(&byte)));
        }
    }
    for record in &planned.records {
        prop_assert!(is_owner(&record.name), "{record:?}");
        prop_assert!(!record.value.is_empty() && record.value.len() <= VALUE_MAX);
        prop_assert!((TTL_MIN..=TTL_MAX).contains(&record.ttl));
        let numbered = matches!(record.kind, RecordKind::Mx | RecordKind::Srv);
        prop_assert_eq!(record.priority.is_some(), numbered);
        prop_assert_eq!(record.weight.is_some(), record.kind == RecordKind::Srv);
        prop_assert_eq!(record.port.is_some(), record.kind == RecordKind::Srv);
    }
    Ok(())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_master_file_never_panics_and_plans_no_more_than_it_holds(bytes in file()) {
        let lines = bytes.iter().filter(|byte| **byte == b'\n').count() + 1;
        bounded(&from_master("example.org", &bytes), lines)?;
    }

    #[test]
    fn rows_never_panic_and_plan_no_more_than_they_hold(rows in rows()) {
        bounded(&from_pdns("example.org", &rows), rows.len())?;
    }
}
