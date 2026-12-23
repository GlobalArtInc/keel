use proptest::prelude::*;
use proptest::test_runner::Config;
use serde_json::json;
use tar::EntryType;

use crate::archive::{self, Kind, Limits};
use crate::snapshot::{self, PdnsRecord, STRING, Snapshot, Table, User};
use crate::testing::{Tar, long_header, pax_header, table_json};

const CASES: u32 = 512;
const NAMES: [&str; 12] = [
    "panel/users.json",
    "panel/domain.json",
    "panel/ftp_users.json",
    "dns/pdns/records.json",
    "dns/bind/index.json",
    "dns/bind/1.zone",
    "mail/passwd.json",
    "content/site/1/index.html",
    "content/db/3.sql",
    "content/../x",
    "/etc/passwd",
    "other/file",
];
const KINDS: [EntryType; 6] = [
    EntryType::Regular,
    EntryType::Directory,
    EntryType::Symlink,
    EntryType::Link,
    EntryType::Char,
    EntryType::Fifo,
];
const PAX_KEYS: [&str; 5] = ["path", "linkpath", "size", "mtime", "GNU.sparse.major"];

#[derive(Clone, Debug)]
enum Piece {
    Member(String, EntryType, Vec<u8>),
    Pax(Vec<(&'static str, Vec<u8>)>),
    Long(EntryType, Vec<u8>),
}

fn config() -> Config {
    let from_environment = Config::default();
    Config {
        cases: from_environment.cases.max(CASES),
        failure_persistence: None,
        ..from_environment
    }
}

fn small() -> Limits {
    Limits {
        archive: 1 << 20,
        members: 8,
        metadata_member: 4096,
        metadata_sum: 8192,
        zone_file: 2048,
        zone_line: 64,
        extension: 1024,
        name: 256,
        rows: 16,
        typed: 4096,
    }
}

fn name() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => prop::sample::select(NAMES.to_vec()).prop_map(str::to_owned),
        2 => (0u8..40).prop_map(|n| format!("panel/t{n}.json")),
        2 => (0u8..40).prop_map(|n| format!("dns/bind/{n}.zone")),
        2 => (0u8..40).prop_map(|n| format!("content/site/{n}/f")),
    ]
}

fn value() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        name().prop_map(String::into_bytes),
        "[0-9]{1,6}".prop_map(String::into_bytes),
        prop::collection::vec(any::<u8>(), 0..300),
    ]
}

fn piece() -> impl Strategy<Value = Piece> {
    prop_oneof![
        8 => (
            name(),
            prop_oneof![
                8 => Just(EntryType::Regular),
                1 => prop::sample::select(KINDS.to_vec()),
            ],
            prop_oneof![
                prop::collection::vec(any::<u8>(), 0..5000),
                prop::collection::vec(prop::sample::select(b"a\n{}[]\",:0".to_vec()), 0..3000),
            ],
        )
            .prop_map(|(name, kind, data)| Piece::Member(name, kind, data)),
        1 => prop::collection::vec((prop::sample::select(PAX_KEYS.to_vec()), value()), 0..3)
            .prop_map(Piece::Pax),
        1 => (
            prop::sample::select(vec![EntryType::GNULongName, EntryType::GNULongLink]),
            value(),
        )
            .prop_map(|(kind, data)| Piece::Long(kind, data)),
    ]
}

fn tar_of(pieces: &[Piece]) -> Vec<u8> {
    pieces
        .iter()
        .fold(Tar::new(), |mut tar, piece| match piece {
            Piece::Member(name, kind, data) => tar.raw(name.as_bytes(), *kind, data, true),
            Piece::Pax(records) => {
                let records: Vec<(&str, &[u8])> = records
                    .iter()
                    .map(|(key, value)| (*key, value.as_slice()))
                    .collect();
                tar.push(&pax_header(&records));
                tar
            }
            Piece::Long(kind, data) => {
                tar.push(&long_header(*kind, data));
                tar
            }
        })
        .finish()
}

fn cell() -> impl Strategy<Value = serde_json::Value> {
    prop_oneof![
        Just(json!(null)),
        any::<i64>().prop_map(|n| json!(n)),
        any::<f64>().prop_map(|n| json!(n)),
        "[0-9]{0,22}".prop_map(|s| json!(s)),
        any::<String>().prop_map(|s| json!(s)),
        Just(json!("x".repeat(STRING + 1))),
        Just(json!([1, [2]])),
        Just(json!({"a": 1})),
        any::<bool>().prop_map(|b| json!(b)),
    ]
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn no_input_panics(
        pieces in prop::collection::vec(piece(), 0..6),
        flips in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..8),
        noise in prop::collection::vec(any::<u8>(), 0..2048),
    ) {
        let mut bytes = tar_of(&pieces);
        for (index, byte) in flips {
            let at = index.index(bytes.len());
            bytes[at] = byte;
        }
        let limits = small();
        let _ = snapshot::read(bytes.as_slice(), bytes.len() as u64, &limits);
        let _ = snapshot::read(noise.as_slice(), noise.len() as u64, &limits);
        let _ = snapshot::read(bytes.as_slice(), bytes.len().saturating_sub(700) as u64, &limits);
    }

    #[test]
    fn kept_memory_stays_within_the_limits(pieces in prop::collection::vec(piece(), 0..10)) {
        let bytes = tar_of(&pieces);
        let limits = small();
        if let Ok(archive) = archive::read(bytes.as_slice(), bytes.len() as u64, &limits) {
            prop_assert!(archive.kept() <= limits.metadata_sum);
            prop_assert!(archive.typed() <= limits.typed);
            prop_assert!(archive.members().len() <= limits.members);
            for member in archive.members() {
                let kept = archive.metadata(&member.name).map_or(0, <[u8]>::len) as u64;
                prop_assert!(kept <= limits.metadata_member);
                prop_assert!(member.kind == Kind::File || member.size == 0);
                prop_assert!(member.link.as_ref().is_none_or(|link| link.len() <= limits.name));
            }
            if let Ok(snapshot) = Snapshot::from_archive(archive, &limits) {
                prop_assert_eq!(snapshot.typed(), snapshot.weight());
                prop_assert!(snapshot.weight() <= limits.typed);
            }
        }
    }

    #[test]
    fn a_table_of_any_cells_parses_or_is_refused_within_its_limits(
        columns in prop::collection::vec(prop::sample::select(vec!["id", "name", "level", "home", "id", "x"]), 0..6),
        rows in prop::collection::vec(prop::collection::vec(cell(), 0..7), 0..24),
    ) {
        let users = table_json(&columns, json!(rows));
        let bytes = Tar::new().file("panel/users.json", &users).finish();
        let limits = Limits { rows: 16, typed: 8192, ..Limits::default() };
        if let Ok(snapshot) = snapshot::read(bytes.as_slice(), bytes.len() as u64, &limits) {
            prop_assert_eq!(snapshot.typed(), snapshot.weight());
            prop_assert!(snapshot.weight() <= limits.typed);
            let read = rows.len() as u64;
            prop_assert!(snapshot.dropped.iter().all(|dropped| dropped.table == "users"
                && dropped.count <= read
                && <User as Table>::FIELDS.iter().any(|field| field.column() == dropped.column)));
            let users = snapshot.panel.users.unwrap_or_default();
            prop_assert!(users.len() <= limits.rows);
            prop_assert!(users.iter().all(|user| user.name.len() <= STRING
                && !user.name.contains('\0')
                && user.home.as_ref().is_none_or(|home| home.len() <= STRING)));
        }
    }

    #[test]
    fn damaged_records_are_counted_within_their_limits(
        rows in prop::collection::vec(prop::collection::vec(cell(), 5..6), 0..24),
    ) {
        let records = table_json(&["domain_id", "name", "type", "content", "ttl"], json!(rows));
        let bytes = Tar::new().file("dns/pdns/records.json", &records).finish();
        let limits = Limits { rows: 16, typed: 8192, ..Limits::default() };
        if let Ok(snapshot) = snapshot::read(bytes.as_slice(), bytes.len() as u64, &limits) {
            prop_assert_eq!(snapshot.typed(), snapshot.weight());
            prop_assert!(snapshot.weight() <= limits.typed);
            let read = rows.len() as u64;
            prop_assert!(snapshot.dropped.len() <= <PdnsRecord as Table>::FIELDS.len());
            prop_assert!(snapshot.dropped.iter().all(|dropped| dropped.rows && dropped.count <= read));
            let kept = snapshot.pdns.records.as_ref().map_or(0, Vec::len) as u64;
            let left: u64 = snapshot.dropped.iter().map(|dropped| dropped.count).sum();
            prop_assert!(kept + left <= read);
            prop_assert!(snapshot.records_damaged.values().sum::<u64>() <= left);
            prop_assert!(snapshot.pdns.records.iter().flatten().all(|record| !record.kind.trim().is_empty()));
        }
    }
}
