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

#[cfg(test)]
const OWN: [&str; 11] = [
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
];

#[derive(Debug, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Stored {
    severity: Severity,
    key: String,
    params: BTreeMap<&'static str, String>,
}

impl Stored {
    pub(crate) fn new(severity: Severity, key: &str) -> Self {
        Self {
            severity,
            key: key.to_owned(),
            params: BTreeMap::new(),
        }
    }

    pub(crate) fn param(mut self, name: &'static str, value: impl ToString) -> Self {
        self.params.insert(name, value.to_string());
        self
    }

    pub(crate) fn of_zone(found: &Problem) -> Self {
        Self {
            severity: found.severity,
            key: format!("{ZONE_PREFIX}.{}", found.key),
            params: found.params.clone(),
        }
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
