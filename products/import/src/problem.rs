use std::collections::BTreeMap;

use keel::sdk::serde::Serialize;

use crate::zone::{Problem, Severity};

pub(crate) const ZONE_PREFIX: &str = "import.zone";
pub(crate) const SOURCE_ABSENT: &str = "import.zone.source_absent";
pub(crate) const KIND_UNKNOWN: &str = "import.zone.kind_unknown";
pub(crate) const RECORDS_UNREAD: &str = "import.zone.records_unread";
pub(crate) const ZONE_DUPLICATE: &str = "import.zone.duplicate";
pub(crate) const BOTH_ROLES: &str = "import.zone.both_roles";
pub(crate) const MASTERS_MISSING: &str = "import.zone.masters_missing";
pub(crate) const ZONE_NAME_TOO_LONG: &str = "import.zone.name_too_long";
pub(crate) const ZONE_NAME_INVALID: &str = "import.zone.zone_name_invalid";
pub(crate) const PARENT_CYCLE: &str = "import.user.parent_cycle";
pub(crate) const USER_DUPLICATE: &str = "import.user.duplicate";
pub(crate) const USER_NAME_TOO_LONG: &str = "import.user.name_too_long";
pub(crate) const ZONE_SIGNED: &str = "import.zone.signed";
pub(crate) const RECORDS_UNREADABLE: &str = "import.zone.records_unreadable";
pub(crate) const MASTERS_TRUNCATED: &str = "import.zone.masters_truncated";
pub(crate) const MASTERS_UNREADABLE: &str = "import.zone.masters_unreadable";
pub(crate) const OWNER_UNREADABLE: &str = "import.zone.owner_unreadable";
pub(crate) const LOSSES_ALL: [&str; 2] = [RECORDS_UNREADABLE, "import.zone.problems_truncated"];
pub(crate) const CELLS_UNREADABLE: &str = "import.user.cells_unreadable";
pub(crate) const CELLS_ACTIVE_UNREADABLE: &str = "import.user.cells_active_unreadable";
pub(crate) const DROPPED_ROWS: &str = "import.dropped.rows";
pub(crate) const DROPPED_VALUES: &str = "import.dropped.values";
const RECORD_VALUE_MAX: usize = 1024;
const RECORD_PROBLEMS: [&str; 7] = [
    "record_type_unsupported",
    "record_disabled",
    "record_name_invalid",
    "record_value_invalid",
    "record_outside_zone",
    "cname_beside_data",
    "txt_not_printable",
];

#[cfg(test)]
const OWN: [&str; 20] = [
    SOURCE_ABSENT,
    KIND_UNKNOWN,
    RECORDS_UNREAD,
    ZONE_DUPLICATE,
    BOTH_ROLES,
    MASTERS_MISSING,
    ZONE_NAME_TOO_LONG,
    ZONE_NAME_INVALID,
    PARENT_CYCLE,
    USER_DUPLICATE,
    USER_NAME_TOO_LONG,
    ZONE_SIGNED,
    RECORDS_UNREADABLE,
    MASTERS_TRUNCATED,
    MASTERS_UNREADABLE,
    OWNER_UNREADABLE,
    CELLS_UNREADABLE,
    CELLS_ACTIVE_UNREADABLE,
    DROPPED_ROWS,
    DROPPED_VALUES,
];

#[derive(Debug, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Record {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    value: String,
}

#[derive(Debug, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Stored {
    severity: Severity,
    key: String,
    params: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    record: Option<Record>,
}

fn cut(text: &str) -> String {
    if text.len() <= RECORD_VALUE_MAX {
        return text.to_owned();
    }
    let mut end = RECORD_VALUE_MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\u{2026}", text.get(..end).unwrap_or_default())
}

pub(crate) fn full_name(relative: &str, zone: &str) -> String {
    if relative == "@" || relative.is_empty() {
        return zone.to_owned();
    }
    let labels: Vec<String> = relative
        .split('.')
        .map(|label| {
            if label.len() > 4 && label[..4].eq_ignore_ascii_case("xn--") {
                idna::domain_to_unicode(label).0
            } else {
                label.to_owned()
            }
        })
        .collect();
    format!("{}.{zone}", labels.join("."))
}

fn record_of(found: &Problem, zone: &str) -> Option<Record> {
    if !RECORD_PROBLEMS.contains(&found.key) {
        return None;
    }
    let param = |name: &str| {
        found
            .params
            .get(name)
            .map(String::as_str)
            .unwrap_or_default()
    };
    let kind = match found.key {
        "cname_beside_data" => "CNAME",
        "txt_not_printable" => "TXT",
        _ => param("type"),
    };
    Some(Record {
        name: full_name(param("name"), zone),
        kind: kind.to_owned(),
        value: cut(param("value")),
    })
}

impl Stored {
    pub(crate) fn new(severity: Severity, key: &str) -> Self {
        Self {
            severity,
            key: key.to_owned(),
            params: BTreeMap::new(),
            record: None,
        }
    }

    pub(crate) fn param(mut self, name: &str, value: impl ToString) -> Self {
        self.params.insert(name.to_owned(), value.to_string());
        self
    }

    pub(crate) fn of_zone(found: &Problem, zone: &str) -> Self {
        Self {
            severity: found.severity,
            key: format!("{ZONE_PREFIX}.{}", found.key),
            params: found
                .params
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
            record: record_of(found, zone),
        }
    }

    pub(crate) fn with_record(mut self, zone: &str, name: &str, kind: &str, value: &str) -> Self {
        self.record = Some(Record {
            name: full_name(name, zone),
            kind: kind.to_owned(),
            value: cut(value),
        });
        self
    }
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json::{self, Value};

    use super::*;

    const NORMALISER: [&str; 4] = [
        include_str!("zone/master.rs"),
        include_str!("zone/normalise.rs"),
        include_str!("zone/pdns.rs"),
        include_str!("zone/mod.rs"),
    ];
    const NOT_KEYS: [&str; 3] = ["too_long", "too_many_tokens", "soa_minimum"];

    fn emitted() -> Vec<String> {
        let mut keys: Vec<String> = NORMALISER
            .iter()
            .flat_map(|source| {
                let code = source.split("#[cfg(test)]").next().unwrap_or_default();
                code.split('"').skip(1).step_by(2)
            })
            .filter(|literal| {
                literal.contains('_')
                    && literal
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
                    && !NOT_KEYS.contains(literal)
            })
            .map(|key| format!("{ZONE_PREFIX}.{key}"))
            .chain(OWN.iter().map(|key| (*key).to_owned()))
            .chain(crate::plan::KEYS.iter().map(|key| (*key).to_owned()))
            .chain(crate::apply::KEYS.iter().map(|key| (*key).to_owned()))
            .chain(crate::run::KEYS.iter().map(|key| (*key).to_owned()))
            .chain(crate::runs::KEYS.iter().map(|key| (*key).to_owned()))
            .chain([
                crate::store::ERROR_INTERRUPTED.to_owned(),
                crate::objects::ERROR_RENAME_LOGIN_EXISTS.to_owned(),
            ])
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }

    fn text<'a>(catalogue: &'a Value, key: &str) -> Option<&'a str> {
        key.split('.')
            .try_fold(catalogue, |node, segment| node.get(segment))
            .and_then(Value::as_str)
    }

    #[test]
    fn every_problem_the_intake_or_the_normaliser_can_store_has_a_text_in_en_and_ru() {
        let keys = emitted();
        assert!(keys.len() > 30, "{keys:?}");
        for raw in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let catalogue: Value = serde_json::from_str(raw).expect("a catalogue");
            let missing: Vec<&String> = keys
                .iter()
                .filter(|key| text(&catalogue, key).is_none_or(str::is_empty))
                .collect();
            assert!(missing.is_empty(), "{missing:?}");
        }
    }
}
