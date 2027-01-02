use keel::prelude::*;
use keel_guard_agent::Refused;

use crate::policy::PolicyError;

pub(crate) const POLICY: &str = "guard.refused.policy";
pub(crate) const WATCH_ONLY: &str = "guard.refused.watch_only";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Told {
    pub(crate) key: String,
    pub(crate) params: Value,
}

impl Told {
    fn new(key: &str, params: Value) -> Self {
        Self {
            key: key.to_owned(),
            params,
        }
    }

    pub(crate) fn watch_only() -> Self {
        Self::new(WATCH_ONLY, json!({}))
    }
}

impl From<&Refused> for Told {
    fn from(refused: &Refused) -> Self {
        let params = match refused {
            Refused::LocksOut(losses) => json!({ "losses": losses }),
            Refused::Conflict(conflicts) => json!({ "conflicts": conflicts }),
            Refused::RolledBack(why) => json!({ "why": why }),
            Refused::BlocksForeign(files) => json!({ "files": files }),
            _ => json!(refused.params()),
        };
        Self::new(refused.key(), params)
    }
}

impl From<&PolicyError> for Told {
    fn from(error: &PolicyError) -> Self {
        Self::new(POLICY, json!({ "reason": error.to_string() }))
    }
}

impl From<Told> for AgentOpError {
    fn from(told: Told) -> Self {
        Self::new(&told.key, json!({ "params": told.params }).to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use keel::sdk::serde_json;
    use keel_guard_agent::{Loss, Party, Why};
    use keel_guard_rules::foreign::{Conflict, Place};

    use super::*;

    #[test]
    fn a_refusal_keeps_its_key_and_everything_it_names() {
        let loss = |who, address: Option<&str>| Loss {
            who,
            address: address.map(|address| address.parse().unwrap()),
        };
        let place = Place {
            family: "inet".to_owned(),
            table: "filter".to_owned(),
            chain: "input".to_owned(),
        };
        for (refused, key, params) in [
            (
                Refused::LocksOut(vec![
                    loss(Party::Panel, Some("198.51.100.10")),
                    loss(Party::Ssh, Some("2001:db8::7")),
                    loss(Party::Nodes, None),
                ]),
                "guard.refused.locks_out",
                json!({ "losses": [
                    { "who": "panel", "address": "198.51.100.10" },
                    { "who": "ssh", "address": "2001:db8::7" },
                    { "who": "nodes", "address": null },
                ] }),
            ),
            (
                Refused::Conflict(BTreeSet::from([Conflict::Ufw, Conflict::Drops(place)])),
                "guard.refused.conflict",
                json!({ "conflicts": [
                    { "found": "ufw" },
                    { "found": "drops", "family": "inet", "table": "filter", "chain": "input" },
                ] }),
            ),
            (
                Refused::RolledBack(Why::Expired),
                "guard.refused.rolled_back",
                json!({ "why": "expired" }),
            ),
            (
                Refused::Disk("no room".to_owned()),
                "guard.refused.disk",
                json!({ "reason": "no room" }),
            ),
            (Refused::Busy, "guard.refused.busy", json!({})),
        ] {
            let error = AgentOpError::from(Told::from(&refused));
            assert_eq!(error.key(), key);
            let detail: Value = serde_json::from_str(error.detail()).unwrap();
            assert_eq!(detail, json!({ "params": params }));
        }
    }
}
