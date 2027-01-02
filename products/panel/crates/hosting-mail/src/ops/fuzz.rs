use std::fs;
use std::path::Path;

use proptest::prelude::*;
use proptest::test_runner::Config;

use super::tests::Room;
use super::*;
use crate::wiring::KEYS;

const CASES: u32 = 256;
const NAMES: &str = "[a-z0-9_./\n -]{0,12}";

fn config() -> Config {
    let from_environment = Config::default();
    Config {
        cases: from_environment.cases.max(CASES),
        failure_persistence: None,
        ..from_environment
    }
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>(),
        NAMES,
        Just("a.test".to_owned()),
        Just("one".to_owned()),
        "[a-z0-9-]{1,8}\\.[a-z0-9-]{1,8}",
    ]
}

fn uid() -> impl Strategy<Value = u32> {
    prop_oneof![any::<u32>(), Just(0), 990..1010u32, 65530..65540u32]
}

fn uids() -> impl Strategy<Value = Vec<u32>> {
    prop::collection::vec(uid(), 0..3)
}

fn files(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn no_arguments_panic_reach_past_the_folder_or_add_a_line(
        rows in prop::collection::vec((uids(), text(), text()), 0..5),
        sealed in prop_oneof![any::<String>(), "[A-Za-z0-9+/]{0,80}={0,2}"],
    ) {
        let room = Room::new();
        room.hold("a.test", "one");
        let before = files(&room.path("/"));
        let mut signers = Vec::new();
        for (uids, domain, selector) in rows {
            if let Ok(name) = Name::of(&domain, &selector) {
                let file = name.file();
                prop_assert_eq!(&file, &format!("{domain}_{selector}.key"));
                prop_assert!(!file.contains(['/', '\n', ' ', '\0']) && file.len() < 256);
                prop_assert_eq!(file.matches('_').count(), 1);
            }
            let asked = SealedKey { domain: domain.clone(), selector: selector.clone(), sealed: sealed.clone() };
            prop_assert!(room.server().place(asked).is_err());
            signers.push(Signer { domain, selector, uids });
        }
        if let Ok(rows) = rows_of(signers.clone()) {
            let skipped = write(&room.keys(), &rows, true).unwrap();
            let table = fs::read_to_string(room.path(KEYS).join(TABLE)).unwrap();
            let is_kept = |signer: &&Signer| !skipped.iter().any(|name| name.domain == signer.domain);
            let kept: usize = signers.iter().filter(is_kept).map(|signer| signer.uids.len() + 1).sum();
            prop_assert_eq!(table.lines().count(), kept);
            for line in table.lines() {
                let (uid, name) = line.split_once(':').unwrap();
                prop_assert_eq!(name, "a.test one");
                if uid == BOX {
                    continue;
                }
                let uid: u32 = uid.parse().unwrap();
                prop_assert!(signers.iter().any(|signer| signer.uids.contains(&uid)));
                prop_assert!(uid == 0 || (uid >= 1000 && uid != 65534 && uid != 65535));
            }
        }
        for Signer { domain, selector, .. } in signers {
            let removed = room.server().remove(KeyName { domain, selector });
            prop_assert!(!matches!(removed, Err(error) if error.key() != ERROR_ARGS));
        }
        prop_assert_eq!(files(&room.path("/")), before);
        let left = files(&room.path(KEYS));
        prop_assert!(left.iter().all(|file| [TABLE, "a.test_one.key"].contains(&file.as_str())));
    }
}
