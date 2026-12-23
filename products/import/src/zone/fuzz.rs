use proptest::prelude::*;
use proptest::test_runner::Config;

use super::normalise::is_owner;
use super::{DISPLAY_MAX, PROBLEMS_MAX, RecordKind, TTL_MAX, TTL_MIN, VALUE_MAX, from_master};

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

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_master_file_never_panics_and_plans_no_more_than_it_holds(bytes in file()) {
        let lines = bytes.iter().filter(|byte| **byte == b'\n').count() + 1;
        let planned = from_master("example.org", &bytes);
        prop_assert!(planned.records.len() <= lines);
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
    }
}
