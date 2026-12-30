use keel::prelude::*;
use keel::sdk::serde_json::{self, Map};
use keel::types::ErrorCode;
use keel_guard_rules::foreign::{Conflict, Place};

use crate::ops::BAD_ANSWER;

pub(super) const CHANGED: &str = "guard.refused.changed";
pub(super) const NO_ENTRY: &str = "guard.refused.no_entry";
pub(super) const PENDING: &str = "guard.refused.pending";
const PREFIX: &str = "guard.refused.";
const DETAIL: &str = "detail";
const CONFLICTS: &str = "conflicts";
const NAMES: &str = "names";
const NUMBERS: [&str; 2] = ["left", "port"];

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Detail {
    params: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardForeign")]
pub(super) struct Foreign {
    found: &'static str,
    place: Option<String>,
}

impl From<&Conflict> for Foreign {
    fn from(conflict: &Conflict) -> Self {
        let (found, place) = match conflict {
            Conflict::Ufw => ("ufw", None),
            Conflict::Firewalld => ("firewalld", None),
            Conflict::OldTables => ("old_tables", None),
            Conflict::Cluster(place) => ("cluster", Some(place)),
            Conflict::Drops(place) => ("drops", Some(place)),
            Conflict::Untracked(place) => ("untracked", Some(place)),
            Conflict::Unknown(place) => ("unknown", Some(place)),
        };
        let line = |place: &Place| format!("{} {} {}", place.family, place.table, place.chain);
        Self {
            found,
            place: place.map(line),
        }
    }
}

impl Foreign {
    fn name(&self) -> &str {
        self.place.as_deref().unwrap_or(self.found)
    }
}

pub(super) fn told(error: KeelError) -> KeelError {
    if !error.key().starts_with(PREFIX) {
        return error;
    }
    let detail = error.params().get(DETAIL).and_then(Value::as_str);
    let detail = detail.unwrap_or_default();
    match serde_json::from_str::<Detail>(detail) {
        Ok(Detail { params }) => refused(error.key(), params),
        Err(_) => unread(detail),
    }
}

pub(super) fn refused(key: &str, params: Map<String, Value>) -> KeelError {
    let mut error = KeelError::with_key(code(key), key);
    for (name, value) in params {
        if name == CONFLICTS {
            let Ok(conflicts) = serde_json::from_value::<Vec<Conflict>>(value) else {
                return unread("the other firewalls are not understood");
            };
            let foreign: Vec<Foreign> = conflicts.iter().map(Foreign::from).collect();
            let names = foreign.iter().map(Foreign::name);
            let names: Vec<&str> = names.collect();
            error = error.param(NAMES, names.join(", "));
            error = error.param(CONFLICTS, json!(foreign));
            continue;
        }
        let number = value.as_str().and_then(|text| text.parse::<u64>().ok());
        let number = number.filter(|_| NUMBERS.contains(&name.as_str()));
        error = error.param(name, number.map_or(value, Value::from));
    }
    error
}

pub(super) fn unread(detail: &str) -> KeelError {
    tracing::error!(
        detail,
        "what the agent says about the firewall is not understood"
    );
    KeelError::internal(BAD_ANSWER)
}

fn code(key: &str) -> ErrorCode {
    match key.strip_prefix(PREFIX).unwrap_or_default() {
        "policy" | "watch_only" => ErrorCode::Forbidden,
        "rules" => ErrorCode::Validation,
        "system" | "busy" | "pending" | "no_trial" | "rolled_back" | "id_taken" | "changed"
        | "conflict" | "published" | "panel_unknown" | "ssh_unknown" | "no_entry"
        | "not_entered" | "locks_out" => ErrorCode::Conflict,
        "unknown" | "broken" | "disk" | "not_loaded" => ErrorCode::Unavailable,
        _ => ErrorCode::Internal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(key: &str, detail: &str) -> KeelError {
        told(KeelError::internal(key).param(DETAIL, detail))
    }

    #[test]
    fn a_refusal_of_the_agent_gets_a_code_of_its_own_and_every_word_it_names() {
        let place = r#"{"found":"drops","family":"inet","table":"filter","chain":"input"}"#;
        let conflicts = format!(r#"{{"params":{{"conflicts":[{{"found":"ufw"}},{place}]}}}}"#);
        let reason = r#"{"params":{"reason":"no room"}}"#;
        let foreign = json!([
            { "found": "ufw", "place": null },
            { "found": "drops", "place": "inet filter input" },
        ]);
        for (key, detail, code, params) in [
            (
                "guard.refused.conflict",
                conflicts.as_str(),
                ErrorCode::Conflict,
                json!({ "conflicts": foreign, "names": "ufw, inet filter input" }),
            ),
            (
                "guard.refused.published",
                r#"{"params":{"port":"8080","protocol":"tcp"}}"#,
                ErrorCode::Conflict,
                json!({ "port": 8080, "protocol": "tcp" }),
            ),
            (
                "guard.refused.rolled_back",
                r#"{"params":{"why":"rebooted"}}"#,
                ErrorCode::Conflict,
                json!({ "why": "rebooted" }),
            ),
            (
                "guard.refused.rules",
                reason,
                ErrorCode::Validation,
                json!({ "reason": "no room" }),
            ),
            (
                "guard.refused.disk",
                reason,
                ErrorCode::Unavailable,
                json!({ "reason": "no room" }),
            ),
            (
                "guard.refused.policy",
                reason,
                ErrorCode::Forbidden,
                json!({ "reason": "no room" }),
            ),
            (
                "guard.refused.later",
                r#"{"params":{}}"#,
                ErrorCode::Internal,
                json!({}),
            ),
        ] {
            let error = heard(key, detail);
            assert_eq!((error.key(), error.code()), (key, code));
            assert_eq!(json!(error.params()), params, "{key}");
        }
    }

    #[test]
    fn what_is_not_understood_is_a_failure_and_says_nothing_else() {
        for detail in [
            "",
            "not json",
            r#"{"params":{"conflicts":[{"found":"new"}]}}"#,
        ] {
            let error = heard("guard.refused.conflict", detail);
            assert_eq!(
                (error.key(), error.code()),
                (BAD_ANSWER, ErrorCode::Internal)
            );
            assert!(error.params().is_empty(), "{detail}");
        }
        let other = KeelError::unavailable("host.error.unavailable").param(DETAIL, "gone");
        let passed = told(other);
        assert_eq!(passed.key(), "host.error.unavailable");
        assert_eq!(passed.params()[DETAIL], "gone");
    }
}
