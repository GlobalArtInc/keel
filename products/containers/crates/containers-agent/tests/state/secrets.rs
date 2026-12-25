use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use keel_containers_agent::{Content, Entry, Failure, OpId, Outcome, Owner, Secrets};
use keel_containers_rules::names::Digest;

use crate::support::{Room, SECRET, container, guard, name, spec};

fn holders(directory: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            holders(&path, found);
        } else {
            let bytes = fs::read(&path).unwrap();
            if String::from_utf8_lossy(&bytes).contains(SECRET) {
                found.push(path.file_name().unwrap().to_str().unwrap().to_owned());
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
            .put(&lock, &owner, &name(file), &content, true)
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
    let op = OpId::new("01JFZ3QK5V8N2M4R6T7W9XYZAB").unwrap();
    let (kind, now) = (name("create"), SystemTime::now());
    let operations = store.operations();
    operations
        .begin(&lock, &op, &kind, &Digest::of(b"args"), now)
        .unwrap();
    operations
        .finish(&lock, &op, Outcome::Failed(failure), now)
        .unwrap();
    let mut found = Vec::new();
    holders(&room.root(), &mut found);
    assert_eq!(found, [held.content.hex()]);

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
    fs::remove_file(room.at(&format!("files/{number}/{}", held.content.hex()))).unwrap();
    let missing = store.files().verify(&[held]).unwrap_err();
    said.push(format!("{missing:?} {missing}"));
    assert_eq!(said.len(), 7);
    for text in said {
        assert!(!text.contains(SECRET), "{text}");
    }
}
