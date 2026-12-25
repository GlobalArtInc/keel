use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};

use keel_containers_agent::{ContainerRecord, Entry, Error, Made, Number, Store};
use keel_containers_rules::taint::{HostPath, Uses};
use serde_json::{Value, json};

use crate::support::{Room, bound, container, guard, id, made, set_mode};

fn numbers(store: &Store) -> Vec<u64> {
    let entries = store.containers().list().unwrap();
    entries
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Whole(numbered) => Some(numbered.number.get()),
            Entry::Broken(_) => None,
        })
        .collect()
}

fn number(value: u64) -> Number {
    serde_json::from_value(json!(value)).unwrap()
}

#[test]
fn a_record_comes_back_as_it_was_and_its_number_is_never_given_again() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let mut record = container();
    record.current.bound = bound('a');
    record.first_id = Some(700_000_000);
    let first = store.containers().add(&lock, &record).unwrap();
    let second = store.containers().add(&lock, &container()).unwrap();
    assert_eq!((first.get(), second.get()), (1, 2));
    assert_eq!(store.containers().get(first).unwrap(), Some(record.clone()));
    let found = store.containers().find(&id('a')).unwrap().unwrap();
    assert_eq!((found.number, found.container), (first, record));
    assert!(store.containers().find(&id('b')).unwrap().is_none());
    assert!(store.containers().remove(&lock, second).unwrap());
    assert!(!store.containers().remove(&lock, second).unwrap());
    drop(lock);
    drop(store);

    let store = room.open();
    let lock = guard(&store);
    let third = store.containers().add(&lock, &container()).unwrap();
    assert_eq!(third.get(), 3);
    assert_eq!(numbers(&store), [1, 3]);
    let gone = store.containers().save(&lock, second, &container());
    assert!(matches!(gone, Err(Error::UnknownContainer(gone)) if gone == second));
}

#[test]
fn a_file_that_is_not_a_record_is_shown_and_neither_changed_nor_replaced() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    for _ in 0..7 {
        store.containers().add(&lock, &container()).unwrap();
    }
    let at = |number: u64| room.at(&format!("containers/{number}.json"));
    let written = fs::read_to_string(at(7)).unwrap();
    fs::write(at(1), "{").unwrap();
    fs::write(
        at(2),
        written.replace("\"version\":1,\"file\"", "\"version\":2,\"file\""),
    )
    .unwrap();
    fs::write(at(3), &written).unwrap();
    let foreign = room.top().join("foreign");
    fs::write(&foreign, &written).unwrap();
    fs::remove_file(at(4)).unwrap();
    symlink(&foreign, at(4)).unwrap();
    fs::remove_file(at(5)).unwrap();
    fs::create_dir(at(5)).unwrap();
    set_mode(&at(6), 0o644);
    fs::write(room.at("containers/7.json.bak"), &written).unwrap();

    let broken: Vec<(String, Error)> = store
        .containers()
        .list()
        .unwrap()
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Whole(_) => None,
            Entry::Broken(broken) => Some((broken.file, broken.reason)),
        })
        .collect();
    assert_eq!(numbers(&store), [7]);
    let reason = |file: &str| {
        let found = broken.iter().find(|(name, _)| name == file);
        &found.unwrap_or_else(|| panic!("{file} is not shown")).1
    };
    assert!(matches!(reason("1.json"), Error::Format { .. }));
    assert!(matches!(reason("2.json"), Error::Version { found: 2, .. }));
    assert!(matches!(reason("3.json"), Error::Misplaced { .. }));
    assert!(matches!(reason("4.json"), Error::Kind { .. }));
    assert!(matches!(reason("5.json"), Error::Kind { .. }));
    assert!(matches!(reason("6.json"), Error::Open { mode: 0o644, .. }));
    assert!(matches!(reason("7.json.bak"), Error::Stray { .. }));

    for broken in 1..=6 {
        let number = number(broken);
        assert!(
            store
                .containers()
                .save(&lock, number, &container())
                .is_err()
        );
        assert!(store.containers().remove(&lock, number).is_err());
        assert!(at(broken).symlink_metadata().is_ok());
    }
    assert_eq!(fs::read_to_string(&foreign).unwrap(), written);
    assert_eq!(fs::read_to_string(at(1)).unwrap(), "{");
}

#[test]
fn nothing_is_added_or_said_to_be_unknown_while_a_record_cannot_be_read() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let mut record = container();
    record.current.bound = bound('a');
    store.containers().add(&lock, &record).unwrap();
    let broken = store.containers().add(&lock, &container()).unwrap();
    fs::write(room.at(&format!("containers/{broken}.json")), "{").unwrap();
    let named =
        |error: Error| matches!(error, Error::BrokenRecord { file, .. } if file == "2.json");
    assert!(named(
        store.containers().add(&lock, &container()).unwrap_err()
    ));
    assert!(named(store.containers().find(&id('b')).unwrap_err()));
    assert!(store.containers().find(&id('a')).unwrap().is_some());
}

#[test]
fn a_record_of_the_first_version_is_read_and_written_as_it_was() {
    let sample = include_str!("samples/container-1.json");
    let room = Room::new();
    let store = room.open();
    let at = room.at("containers/1.json");
    fs::write(&at, sample).unwrap();
    set_mode(&at, 0o600);
    let first = store.containers().get(number(1)).unwrap().unwrap();
    store
        .containers()
        .save(&guard(&store), number(1), &first)
        .unwrap();
    let written: Value = serde_json::from_slice(&fs::read(&at).unwrap()).unwrap();
    assert_eq!(written, serde_json::from_str::<Value>(sample).unwrap());
}

#[test]
fn two_records_never_share_a_container_or_a_range_of_numbers() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let of = |bound_to: char, first_id: u32| ContainerRecord {
        first_id: Some(first_id),
        current: Made {
            bound: bound(bound_to),
            ..made()
        },
        ..container()
    };
    let first = of('a', 700_000_000);
    let kept = store.containers().add(&lock, &first).unwrap();
    for other in [of('a', 700_065_536), of('b', 700_000_000)] {
        let taken = store.containers().add(&lock, &other);
        assert!(matches!(taken, Err(Error::Taken { other }) if other == kept));
    }
    let second = of('b', 700_065_536);
    let number = store.containers().add(&lock, &second).unwrap();
    let mut updated = ContainerRecord {
        previous: Some(second.current.clone()),
        ..of('c', 700_065_536)
    };
    store.containers().save(&lock, number, &updated).unwrap();
    updated.previous = Some(first.current.clone());
    let taken = store.containers().save(&lock, number, &updated);
    assert!(matches!(taken, Err(Error::Taken { other }) if other == kept));
    updated.previous = Some(updated.current.clone());
    let twice = store.containers().save(&lock, number, &updated);
    assert!(matches!(twice, Err(Error::RepeatedId)));
}

#[test]
fn a_state_directory_with_a_link_or_foreign_rights_is_refused_and_not_mended() {
    let room = Room::new();
    let elsewhere = room.top().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    set_mode(&elsewhere, 0o700);
    symlink(&elsewhere, room.root()).unwrap();
    assert!(matches!(room.try_open(), Err(Error::Kind { .. })));
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    let through = Store::open(&room.root().join("deeper"), crate::support::owner());
    assert!(matches!(through, Err(Error::Kind { .. })));
    fs::remove_file(room.root()).unwrap();

    fs::create_dir(room.root()).unwrap();
    set_mode(&room.root(), 0o750);
    assert!(matches!(
        room.try_open(),
        Err(Error::Open { mode: 0o750, .. })
    ));
    assert_eq!(fs::metadata(room.root()).unwrap().mode() & 0o777, 0o750);
    set_mode(&room.root(), 0o700);

    symlink(&elsewhere, room.at("files")).unwrap();
    assert!(matches!(room.try_open(), Err(Error::Kind { .. })));
    fs::remove_file(room.at("files")).unwrap();
    drop(room.open());

    set_mode(&room.top(), 0o777);
    assert!(matches!(
        room.try_open(),
        Err(Error::Open { mode: 0o777, .. })
    ));
}

#[test]
fn what_was_touched_stays_until_the_volume_is_gone() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let mut uses = Uses::default();
    uses.volumes.extend(["data".to_owned(), "cache".to_owned()]);
    uses.folders
        .insert(HostPath::parse("/srv/containers/shop/data").unwrap());
    let touched = store.touched().add(&lock, &uses).unwrap();
    assert!(touched.volumes.contains("data"));
    assert!(store.touched().forget_volume(&lock, "cache").unwrap());
    assert!(!store.touched().forget_volume(&lock, "cache").unwrap());
    drop(lock);
    drop(store);

    let store = room.open();
    let kept = store.touched().get().unwrap();
    assert_eq!(kept.volumes.iter().collect::<Vec<_>>(), ["data"]);
    assert_eq!(kept.folders.len(), 1);
}

#[test]
fn a_lost_list_or_counter_is_an_error_and_not_an_empty_one() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    fs::remove_file(room.at("touched.json")).unwrap();
    fs::remove_file(room.at("next.json")).unwrap();
    assert!(matches!(store.touched().get(), Err(Error::Missing { .. })));
    let touched = store.touched().add(&lock, &Uses::default());
    assert!(matches!(touched, Err(Error::Missing { .. })));
    let added = store.containers().add(&lock, &container());
    assert!(matches!(added, Err(Error::Missing { .. })));
}
