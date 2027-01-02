use keel::prelude::*;
use keel::sdk::{ProgramOffer, ProgramRefusal};

const LONGEST_REASON: usize = 1_000;
const SILENT: &str = "the host agent did not say whether the rules are in place";
const BROKEN: [&str; 8] = [
    "own_drop_in",
    "no_include",
    "ssh_closed",
    "ssh_changes_others",
    "sshd_check",
    "shells_undecided",
    "foreign_member",
    "administrator_in_range",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Unprepared,
    Kept,
    Broken(String),
    Unknown(String),
}

impl Verdict {
    pub(crate) fn of(offer: &ProgramOffer) -> Self {
        if let Some(refusal) = &offer.refusal {
            let told = told(refusal);
            return if BROKEN.contains(&refusal.key.as_str()) {
                Self::Broken(told)
            } else {
                Self::Unknown(told)
            };
        }
        if !offer.allowed {
            let policy = offer.missing.as_ref().map(|missing| missing.key.as_str());
            let policy = policy.unwrap_or("agent.yaml");
            return Self::Unknown(format!(
                "{policy} of the host agent does not allow the panel to check SSH"
            ));
        }
        match changes(offer) {
            None => Self::Unknown(SILENT.to_owned()),
            Some(changes) if changes.is_empty() => Self::Kept,
            Some(changes) => Self::Broken(shortened(&format!(
                "the setup would have to do this again: {}",
                changes.join("; ")
            ))),
        }
    }

    pub(crate) fn unread(error: &KeelError) -> Self {
        let detail = error.params().get("detail").and_then(Value::as_str);
        let detail = detail.filter(|detail| !detail.is_empty());
        Self::Unknown(shortened(detail.unwrap_or(SILENT)))
    }
}

fn changes(offer: &ProgramOffer) -> Option<Vec<&str>> {
    let changes = offer.facts.as_ref()?.get("changes")?.as_array()?;
    changes.iter().map(Value::as_str).collect()
}

fn told(refusal: &ProgramRefusal) -> String {
    let detail = refusal.detail.as_deref();
    let detail = detail.filter(|detail| !detail.is_empty());
    shortened(detail.unwrap_or(&refusal.key))
}

fn shortened(reason: &str) -> String {
    match reason.char_indices().nth(LONGEST_REASON) {
        Some((end, _)) => format!("{}…", &reason[..end]),
        None => reason.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(part: Value) -> ProgramOffer {
        let mut whole = json!({
            "program": "ssh", "state": "installed", "allowed": true, "missing": null,
            "system": { "id": "debian", "version": "13", "fits": true },
            "packages": [], "download": 0, "disk": 0, "facts": null, "refusal": null,
        });
        for (key, value) in part.as_object().unwrap() {
            whole[key] = value.clone();
        }
        keel::sdk::serde_json::from_value(whole).unwrap()
    }

    #[test]
    fn rules_are_whole_only_when_the_setup_itself_says_it_has_nothing_to_do() {
        let facts = |changes: Value| json!({ "facts": { "changes": changes } });
        assert_eq!(Verdict::of(&offer(facts(json!([])))), Verdict::Kept);
        let broken = Verdict::of(&offer(facts(json!(["the group", "the rules"]))));
        let said = "the setup would have to do this again: the group; the rules";
        assert_eq!(broken, Verdict::Broken(said.to_owned()));
        for unclear in [
            json!({}),
            json!({ "facts": {} }),
            facts(json!("none")),
            facts(json!([1])),
            json!({ "allowed": false, "facts": { "changes": [] } }),
            json!({ "refusal": { "key": "ssh_stopped" }, "facts": { "changes": [] } }),
            json!({ "refusal": { "key": "a_new_one", "detail": "why" } }),
        ] {
            let verdict = Verdict::of(&offer(unclear.clone()));
            assert!(matches!(verdict, Verdict::Unknown(_)), "{unclear}");
        }
    }

    #[test]
    fn a_refusal_about_the_rules_themselves_says_they_are_broken_and_why() {
        for key in BROKEN {
            let refused = json!({ "refusal": { "key": key, "detail": "line 7" } });
            let verdict = Verdict::of(&offer(refused));
            assert_eq!(verdict, Verdict::Broken("line 7".to_owned()), "{key}");
        }
        let long = json!({ "refusal": { "key": "own_drop_in", "detail": "ж".repeat(4_000) } });
        let Verdict::Broken(reason) = Verdict::of(&offer(long)) else {
            panic!("the rules are broken");
        };
        assert_eq!(reason.chars().count(), LONGEST_REASON + 1);
    }
}
