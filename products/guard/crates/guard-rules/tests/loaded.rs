use std::net::IpAddr;

use keel_guard_rules::loaded::{Opened, Phase, Table, read};
use keel_guard_rules::table::VersionId;

fn opened(address: &str, from: u16, to: u16) -> Opened {
    let address: IpAddr = address.parse().unwrap();
    Opened { address, from, to }
}

fn loaded(phase: Phase, opened: Vec<Opened>) -> Table {
    Table::Loaded {
        id: VersionId::new("01k9").unwrap(),
        phase,
        opened,
    }
}

#[test]
fn the_kernel_says_which_version_it_holds_and_whether_a_trial_lives() {
    let through = || {
        vec![
            opened("192.0.2.10", 40001, 22),
            opened("192.0.2.10", 40000, 1500),
            opened("2001:db8::7", 40002, 443),
        ]
    };
    let kept = read(include_str!("fixtures/kept.json")).unwrap();
    assert_eq!(kept, loaded(Phase::Confirmed, Vec::new()));
    let trial = read(include_str!("fixtures/trial.json")).unwrap();
    assert_eq!(trial, loaded(Phase::Trial { left: 5 }, through()));
    let expired = read(include_str!("fixtures/expired.json")).unwrap();
    assert_eq!(expired, loaded(Phase::Expired, through()));
}

#[test]
fn a_trial_of_one_family_is_over_and_a_table_without_its_heart_is_torn() {
    let trial = include_str!("fixtures/trial.json");
    let one = trial.replacen(
        r#"{"elem": {"val": "ipv6", "timeout": 6, "expires": 5}}"#,
        r#"{"elem": {"val": "arp", "timeout": 6, "expires": 5}}"#,
        1,
    );
    assert!(matches!(
        read(&one).unwrap(),
        Table::Loaded {
            phase: Phase::Expired,
            ..
        }
    ));
    let kept = include_str!("fixtures/kept.json");
    for (whole, damaged) in [
        ("version_01k9", "version-01k9"),
        (r#""hook": "input", "#, ""),
        (r#""chain": "input""#, r#""chain": "now""#),
    ] {
        assert!(kept.contains(whole));
        assert_eq!(read(&kept.replace(whole, damaged)).unwrap(), Table::Torn);
    }
    let silent = trial.replace(r#", "expires": 5"#, "");
    assert!(read(&silent).is_err());
    assert!(read("").is_err());
}
