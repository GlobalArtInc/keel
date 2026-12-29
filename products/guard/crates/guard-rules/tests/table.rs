mod support;

use insta::assert_snapshot;
use keel_guard_rules::rules::{Server, Version};
use keel_guard_rules::table::{Entry, Times, Trial, Unwritable, VersionId, confirmed};
use serde_json::json;
use support::{full, port, seconds, service, small, version_on};

fn id() -> VersionId {
    VersionId::new("01k9").unwrap()
}

fn entry(address: &str, number: u16) -> Entry {
    Entry {
        address: address.parse().unwrap(),
        port: port(number),
    }
}

fn trial(
    old: Option<&Version>,
    new: &Version,
    entry: Option<Entry>,
    times: Times,
) -> Result<String, Unwritable> {
    Trial {
        id: &id(),
        old,
        new,
        entry,
        times,
    }
    .text()
}

#[test]
fn a_confirmed_table_holds_the_rules_alone() {
    assert_snapshot!(confirmed(&id(), &full()));
}

#[test]
fn a_trial_of_turning_on_falls_back_to_everything_open() {
    let entry = entry("198.51.100.7", 1500);
    assert_snapshot!(trial(None, &full(), Some(entry), Times::default()).unwrap());
}

#[test]
fn a_trial_of_a_change_falls_back_to_the_former_rules() {
    let entry = entry("2001:db8::7", 443);
    assert_snapshot!(trial(Some(&full()), &small(), Some(entry), Times::default()).unwrap());
}

#[test]
fn a_mapped_address_of_the_entry_is_the_address_packets_come_from() {
    let written = |address| trial(None, &small(), Some(entry(address, 1500)), Times::default());
    assert_eq!(written("::ffff:192.0.2.7"), written("192.0.2.7"));
}

#[test]
fn a_service_without_ports_and_an_absent_entry_write_nothing() {
    let rules = vec![
        service("ssh", json!("everyone")),
        service("panel", json!("everyone")),
        service("nodes", json!("everyone")),
    ];
    let bare = version_on(Server::default(), rules, &["192.0.2.0/24"], &[]);
    let text = trial(None, &bare, None, Times::default()).unwrap();
    for absent in ["tcp dport", "reject", "add @opened", "helper"] {
        assert!(!text.contains(absent), "{absent} in {text}");
    }
}

#[test]
fn an_id_of_a_version_is_short_and_plain() {
    for id in ["", "A", "a-b", "a {", &"a".repeat(33)] {
        assert_eq!(VersionId::new(id), Err(Unwritable::VersionId), "{id}");
    }
    assert_eq!(VersionId::new("a".repeat(32)).unwrap().as_str().len(), 32);
}

#[test]
fn a_trial_that_could_not_be_confirmed_or_would_reset_ssh_is_refused() {
    let new = small();
    let times = |trial, grace, opened| Times {
        trial: seconds(trial),
        grace: seconds(grace),
        opened: seconds(opened),
    };
    for (times, refused) in [
        (times(120, 3, 120), false),
        (times(120, 120, 600), true),
        (times(120, 3, 119), true),
    ] {
        let text = trial(None, &new, None, times);
        assert_eq!(text == Err(Unwritable::Times), refused, "{times:?}");
    }
    assert_eq!(
        trial(None, &new, Some(entry("192.0.2.7", 22)), Times::default()),
        Err(Unwritable::EntryIsSsh)
    );
}
