use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::slice;
use std::time::SystemTime;

use keel_containers_agent::{
    ContainerRecord, Content, Error, FILE_LIMIT, FILES_PER_OWNER, HeldFile, Number, Owner,
};
use keel_containers_rules::names::{AdoptedName, Name};
use serde_json::json;

use crate::support::{Room, container, file_name, guard, set_mode, stack};

fn content(text: &str) -> Content {
    Content::new(text).unwrap()
}

fn place(room: &Room, number: Number, file: &HeldFile) -> PathBuf {
    room.at(&format!("files/{number}/{}", file.mark.as_str()))
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

#[test]
fn a_file_is_kept_by_its_content_and_goes_when_nothing_names_it() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let number = store.containers().add(&lock, &container()).unwrap();
    let owner = Owner::Container(number);
    let put = |text: &str| {
        let content = content(text);
        store
            .files()
            .put(&lock, &owner, &file_name("app.conf"), &content, false)
            .unwrap()
    };
    let first = put("one");
    assert_eq!(fs::read(place(&room, number, &first)).unwrap(), b"one");
    assert_eq!(mode(&place(&room, number, &first)), 0o444);
    assert_eq!(mode(&room.at(&format!("files/{number}"))), 0o700);
    let stored = store.files().verify(slice::from_ref(&first)).unwrap();
    assert_eq!(
        stored[0].path(),
        format!(
            "/var/lib/keel-containers/files/{number}/{}",
            first.mark.as_str()
        )
    );

    let mut record = container();
    record.current.files = vec![first.clone()];
    store.containers().save(&lock, number, &record).unwrap();
    let second = put("two");
    assert_eq!(
        store.files().list(&owner).unwrap(),
        slice::from_ref(&second)
    );
    assert!(
        store
            .files()
            .verify(&[first.clone(), second.clone()])
            .is_ok()
    );

    record.previous = Some(record.current.clone());
    record.current.files = vec![second.clone()];
    store.containers().save(&lock, number, &record).unwrap();
    store.clean(&lock, SystemTime::now()).unwrap();
    assert!(place(&room, number, &first).exists());

    record.previous = None;
    store.containers().save(&lock, number, &record).unwrap();
    let cleaned = store.clean(&lock, SystemTime::now()).unwrap();
    assert_eq!(cleaned.files, 1);
    assert!(!place(&room, number, &first).exists());

    let removed = store.files().remove(&lock, &owner, &file_name("app.conf"));
    assert!(removed.unwrap());
    assert!(store.files().list(&owner).unwrap().is_empty());
    assert!(place(&room, number, &second).exists());
    assert!(store.containers().remove(&lock, number).unwrap());
    assert!(!room.at(&format!("files/{number}")).exists());

    let elsewhere = Room::new();
    assert_ne!(first.mark, elsewhere.open().mark(b"one").unwrap());
}

#[test]
fn a_lost_key_is_an_error_and_not_a_new_key() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let number = store.containers().add(&lock, &container()).unwrap();
    let owner = Owner::Container(number);
    let put = || {
        let (name, content) = (file_name("app.conf"), content("one"));
        store.files().put(&lock, &owner, &name, &content, false)
    };
    let held = put().unwrap();
    assert_eq!(mode(&room.at("key")), 0o600);
    let key = fs::read(room.at("key")).unwrap();
    fs::write(room.at("key"), &key[1..]).unwrap();
    assert!(matches!(put(), Err(Error::BadKey { .. })));
    fs::remove_file(room.at("key")).unwrap();
    drop(room.open());
    assert!(!room.at("key").exists());
    assert!(matches!(put(), Err(Error::Missing { .. })));
    let verified = store.files().verify(&[held]);
    assert!(matches!(verified, Err(Error::Missing { .. })));
}

#[test]
fn the_files_of_a_stack_go_with_its_last_container() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let of_stack = ContainerRecord {
        stack: Some(stack("shop")),
        ..container()
    };
    let numbers = [0, 1].map(|_| store.containers().add(&lock, &of_stack).unwrap());
    let owner = Owner::Stack(stack("shop"));
    let put = store.files().put(
        &lock,
        &owner,
        &file_name("app.conf"),
        &content("one"),
        false,
    );
    put.unwrap();
    let shelves = || fs::read_dir(room.at("files")).unwrap().count();
    assert!(store.containers().remove(&lock, numbers[0]).unwrap());
    assert_eq!(shelves(), 1);
    assert!(store.containers().remove(&lock, numbers[1]).unwrap());
    assert_eq!(shelves(), 0);
}

#[test]
fn nothing_is_dropped_while_a_record_cannot_be_read() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let shared = ContainerRecord {
        stack: Some(stack("shop")),
        ..container()
    };
    store.containers().add(&lock, &shared).unwrap();
    let broken = store.containers().add(&lock, &shared).unwrap();
    let owner = Owner::Stack(stack("shop"));
    let put = |text: &str| {
        store
            .files()
            .put(&lock, &owner, &file_name("app.conf"), &content(text), false)
            .unwrap()
    };
    let first = put("one");
    let record = room.at(&format!("containers/{broken}.json"));
    let written = fs::read(&record).unwrap();
    fs::write(&record, "{").unwrap();
    put("two");
    store.clean(&lock, SystemTime::now()).unwrap();
    assert!(store.files().verify(slice::from_ref(&first)).is_ok());
    fs::write(&record, written).unwrap();
    let stray = room.at("containers/2.json.bak");
    fs::write(&stray, "{").unwrap();
    store.clean(&lock, SystemTime::now()).unwrap();
    assert!(store.files().verify(slice::from_ref(&first)).is_ok());
    fs::remove_file(&stray).unwrap();
    store.clean(&lock, SystemTime::now()).unwrap();
    let gone = store.files().verify(&[first]);
    assert!(matches!(gone, Err(Error::FileMissing { .. })));
}

#[test]
fn a_changed_file_or_a_link_in_its_place_reaches_no_container() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let number = store.containers().add(&lock, &container()).unwrap();
    let owner = Owner::Container(number);
    let put = |text: &str| {
        let content = content(text);
        store
            .files()
            .put(&lock, &owner, &file_name("app.conf"), &content, false)
    };
    let held = put("ours").unwrap();
    let path = place(&room, number, &held);
    set_mode(&path, 0o644);
    let open = store.files().verify(slice::from_ref(&held));
    assert!(matches!(open, Err(Error::Open { mode: 0o644, .. })));
    fs::write(&path, "theirs").unwrap();
    set_mode(&path, 0o444);
    let changed = store.files().verify(slice::from_ref(&held));
    assert!(matches!(changed, Err(Error::FileChanged { .. })));

    let foreign = room.top().join("foreign");
    fs::write(&foreign, "ours").unwrap();
    set_mode(&foreign, 0o444);
    fs::remove_file(&path).unwrap();
    symlink(&foreign, &path).unwrap();
    let linked = store.files().verify(slice::from_ref(&held));
    assert!(matches!(linked, Err(Error::Kind { .. })));
    assert!(matches!(put("ours"), Err(Error::Kind { .. })));
    assert_eq!(fs::read(&foreign).unwrap(), b"ours");

    let shelf = room.at(&format!("files/{number}"));
    let elsewhere = room.top().join("elsewhere");
    fs::rename(&shelf, &elsewhere).unwrap();
    let before = fs::read_dir(&elsewhere).unwrap().count();
    symlink(&elsewhere, &shelf).unwrap();
    assert!(matches!(put("more"), Err(Error::Kind { .. })));
    assert!(store.containers().remove(&lock, number).is_err());
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), before);
}

#[test]
fn an_owner_is_known_and_has_so_many_files_of_such_a_size() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let of_stack = ContainerRecord {
        stack: Some(stack("1")),
        ..container()
    };
    let number = store.containers().add(&lock, &of_stack).unwrap();
    let put = |owner: &Owner, file: &str| {
        store
            .files()
            .put(&lock, owner, &file_name(file), &content(file), false)
    };
    let unknown: Number = serde_json::from_value(json!(5)).unwrap();
    for owner in [Owner::Container(unknown), Owner::Stack(stack("shop"))] {
        assert!(matches!(put(&owner, "a"), Err(Error::UnknownOwner(_))));
    }
    let owner = Owner::Container(number);
    for place in 0..FILES_PER_OWNER {
        put(&owner, &format!("file-{place}")).unwrap();
    }
    assert!(matches!(
        put(&owner, "one-more"),
        Err(Error::TooManyFiles { .. })
    ));
    put(&owner, "file-0").unwrap();
    let stack = Owner::Stack(stack("1"));
    put(&stack, "one-more").unwrap();
    assert_eq!(store.files().list(&stack).unwrap().len(), 1);
    assert_eq!(store.files().list(&owner).unwrap().len(), FILES_PER_OWNER);

    let most = usize::try_from(FILE_LIMIT).unwrap();
    assert!(Content::new(vec![0; most]).is_ok());
    let over = Content::new(vec![0; most + 1]);
    assert!(matches!(over, Err(Error::FileTooLarge { .. })));
    for bad in ["", "..", "a/b", ".new", &"a".repeat(300)] {
        assert!(Name::new(bad).is_err(), "{bad:?}");
        assert!(AdoptedName::new(bad).is_err(), "{bad:?}");
    }
}
