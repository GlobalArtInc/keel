use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use keel_containers_agent::{Content, Entry, Failure, Outcome, Owner, Secrets};
use keel_containers_rules::names::{Digest, OperationId};

use crate::support::{Room, SECRET, container, file_name, guard, name, spec};

fn holders(directory: &Path, text: &str, found: &mut Vec<String>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if path.is_dir() {
            holders(&path, text, found);
        } else {
            let bytes = fs::read(&path).unwrap();
            if name.contains(text) || String::from_utf8_lossy(&bytes).contains(text) {
                found.push(name);
            }
        }
    }
}

#[test]
fn the_value_of_a_secret_stands_in_its_own_file_and_nowhere_else() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let mut said = Vec::new();
    let mut record = container();
    let number = store.containers().add(&lock, &record).unwrap();
    let owner = Owner::Container(number);
    let content = Content::new(SECRET).unwrap();
    let put = |file: &str| {
        store
            .files()
            .put(&lock, &owner, &file_name(file), &content, true)
    };
    let held = put("password").unwrap();
    record.current.files = vec![held.clone()];
    store.containers().save(&lock, number, &record).unwrap();
    said.push(format!("{content:?} {held:?} {record:?} {store:?}"));

    let secrets = Secrets::of(&spec());
    let params = BTreeMap::from([("reason", format!("{SECRET} is wrong: {}", &SECRET[..9]))]);
    let failure = Failure::new("containers.failed.start", &params, &secrets);
    assert_eq!(failure.params()["reason"], "*** is wrong: ***");
    said.push(format!("{secrets:?} {failure:?}"));
    let op = OperationId::new("01JFZ3QK5V8N2M4R6T7W9XYZAB").unwrap();
    let (kind, now) = (name("create"), SystemTime::now());
    let operations = store.operations();
    operations
        .begin(
            &lock,
            &op,
            &kind,
            &store.mark(SECRET.as_bytes()).unwrap(),
            now,
        )
        .unwrap();
    operations
        .finish(&lock, &op, Outcome::Failed(failure), now)
        .unwrap();
    let mut found = Vec::new();
    holders(&room.root(), SECRET, &mut found);
    assert_eq!(found, [held.mark.as_str()]);
    found.clear();
    let guess = Digest::of(SECRET.as_bytes());
    holders(&room.root(), guess.hex(), &mut found);
    assert!(found.is_empty(), "a short secret is guessed by its digest");

    let path = room.at(&format!("containers/{number}.json"));
    let written = fs::read_to_string(&path).unwrap();
    let foreign = written.replacen("\"want\":", &format!("\"{SECRET}\":1,\"want\":"), 1);
    assert_ne!(foreign, written);
    let wrong = written.replacen("\"running\"", &format!("\"{SECRET}\""), 1);
    assert_ne!(wrong, written);
    for broken in [foreign, wrong] {
        fs::write(&path, broken).unwrap();
        for entry in store.containers().list().unwrap() {
            let Entry::Broken(broken) = entry else {
                panic!("the record cannot be read");
            };
            said.push(format!("{broken:?} {}", broken.reason));
        }
        said.push(format!("{:?}", put("password").unwrap_err()));
    }
    fs::write(&path, written).unwrap();
    fs::remove_file(room.at(&format!("files/{number}/{}", held.mark.as_str()))).unwrap();
    let missing = store.files().verify(&[held]).unwrap_err();
    said.push(format!("{missing:?} {missing}"));
    assert_eq!(said.len(), 7);
    for text in said {
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains(guess.hex()), "{text}");
    }
}
