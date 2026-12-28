use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use proptest::prelude::*;
use proptest::test_runner::Config;
use tar::Header;

use super::tests::{ARCHIVE, Scope, args, arrived, site};
use super::{pack, unpack};

const CASES: u32 = 256;
const BLOCK: usize = 512;
const SECRET: &str = "www/keel-panel-bob/public_html/config.php";
const TOUCHED: [&str; 7] = [
    "www/keel-panel-alice/public_html",
    "maildirs/keel-panel-m1",
    "maildirs/keel-panel-m2",
    "dumps/keel-panel-b1-0.sql",
    "dumps/.keel-panel-b1-0.sql.sha256",
    "dumps/keel-panel-b1-pg0.dump",
    "dumps/.keel-panel-b1-pg0.dump.sha256",
];

static HONEST: LazyLock<(Vec<u8>, Vec<usize>)> = LazyLock::new(honest);

fn config() -> Config {
    let from_environment = Config::default();
    Config {
        cases: from_environment.cases.max(CASES),
        failure_persistence: None,
        ..from_environment
    }
}

fn honest() -> (Vec<u8>, Vec<usize>) {
    let scope = Scope::new();
    site(&scope);
    pack(&scope, args()).unwrap();
    let packed = fs::File::open(scope.path("backups").join(ARCHIVE)).unwrap();
    let tar = zstd::decode_all(packed).unwrap();
    let headers = tar::Archive::new(tar.as_slice())
        .entries()
        .unwrap()
        .map(|entry| usize::try_from(entry.unwrap().raw_header_position()).unwrap())
        .collect();
    (tar, headers)
}

fn spoilt(mut tar: Vec<u8>, headers: &[usize], changes: &[(usize, usize, u8)]) -> Vec<u8> {
    for (entry, offset, value) in changes {
        let start = headers[entry % headers.len()];
        let block = &mut tar[start..start + BLOCK];
        block[*offset] = *value;
        let mut header = Header::new_old();
        header.as_mut_bytes().copy_from_slice(block);
        header.set_cksum();
        block.copy_from_slice(header.as_bytes());
    }
    tar
}

fn others(scope: &Scope, relative: &str, found: &mut Vec<(PathBuf, Vec<u8>)>) {
    let mut names: Vec<String> = fs::read_dir(scope.path(relative))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    for name in names {
        let path = Path::new(relative).join(name);
        let relative = path.to_str().unwrap();
        if TOUCHED.contains(&relative) {
            continue;
        }
        let kind = fs::symlink_metadata(scope.path(relative))
            .unwrap()
            .file_type();
        if kind.is_dir() {
            found.push((path.clone(), Vec::new()));
            others(scope, relative, found);
        } else {
            assert!(kind.is_file(), "{relative}");
            found.push((path.clone(), fs::read(scope.path(relative)).unwrap()));
        }
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_spoilt_archive_neither_panics_nor_writes_past_its_home(
        changes in prop::collection::vec((any::<usize>(), 0..BLOCK, any::<u8>()), 1..6),
        climbing in proptest::option::of(proptest::sample::select(vec!["../x", "/x", "files/../../x", "files/./x"])),
    ) {
        let (tar, headers) = &*HONEST;
        let mut tar = spoilt(tar.clone(), headers, &changes);
        if let Some(path) = climbing {
            let block = &mut tar[..BLOCK];
            block[..100].fill(0);
            block[..path.len()].copy_from_slice(path.as_bytes());
            tar = spoilt(tar, &headers[..1], &[(0, 99, 0)]);
        }
        let scope = Scope::new();
        fs::create_dir_all(scope.path("www/keel-panel-alice")).unwrap();
        fs::create_dir_all(scope.path(SECRET).parent().unwrap()).unwrap();
        fs::write(scope.path(SECRET), "secret").unwrap();
        let coming = arrived(&scope, &tar);
        let mut before = Vec::new();
        others(&scope, "", &mut before);
        let unpacked = unpack(&scope, coming);
        if let Ok(contents) = &unpacked {
            prop_assert!(contents.foreign);
        }
        let mut after = Vec::new();
        others(&scope, "", &mut after);
        prop_assert_eq!(before, after);
    }
}
