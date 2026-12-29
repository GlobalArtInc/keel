use std::collections::BTreeSet;

use ipnet::IpNet;
use keel::prelude::*;
use keel_guard_rules::refusal::Refusal;
use keel_guard_rules::rules::{Rules, Server, Version};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
pub enum Firewall {
    Manage,
    Watch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub firewall: Firewall,
    pub always_from: BTreeSet<IpNet>,
}

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error("the class guard is not understood: {0}")]
    Class(String),
    #[error("always_from: {0:?} is not a network such as 192.0.2.0/24 or 2001:db8::/32")]
    Network(String),
    #[error("always_from: {0}")]
    Networks(#[from] Refusal),
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Class {
    firewall: Firewall,
    #[serde(default)]
    always_from: Vec<String>,
}

impl Policy {
    pub fn parse(class: &Value) -> Result<Self, PolicyError> {
        let Class {
            firewall,
            always_from,
        } = Class::deserialize(class).map_err(|error| PolicyError::Class(error.to_string()))?;
        let networks = always_from
            .into_iter()
            .map(|text| {
                text.parse::<IpNet>()
                    .map_err(|_| PolicyError::Network(text))
            })
            .collect::<Result<BTreeSet<IpNet>, _>>()?;
        let checked = Version::new(
            Rules::default(),
            Server::default(),
            networks,
            BTreeSet::new(),
        )?;
        Ok(Self {
            firewall,
            always_from: checked.always_from().clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_manage_and_watch_are_understood_and_a_class_without_an_answer_is_not() {
        let read = |class: Value| Policy::parse(&class).map(|policy| policy.firewall);
        assert_eq!(
            read(json!({ "firewall": "manage", "always_from": [] })).unwrap(),
            Firewall::Manage
        );
        assert_eq!(
            read(json!({ "firewall": "watch" })).unwrap(),
            Firewall::Watch
        );
        for class in [
            json!({ "firewall": "Manage" }),
            json!({ "firewall": "off" }),
            json!({ "firewall": "" }),
            json!({ "firewall": true }),
            json!({ "firewall": null }),
            json!({ "always_from": [] }),
            json!({}),
            json!(null),
            json!("manage"),
            json!({ "firewall": "manage", "always": ["192.0.2.0/24"] }),
        ] {
            let refused = read(class.clone());
            assert!(matches!(refused, Err(PolicyError::Class(_))), "{class}");
        }
    }

    #[test]
    fn one_bad_network_of_always_from_refuses_the_class_and_is_named() {
        let read = |always_from: Value| {
            Policy::parse(&json!({ "firewall": "manage", "always_from": always_from }))
        };
        let networks = read(json!(["192.0.2.0/24", "2001:db8::/32"]))
            .unwrap()
            .always_from;
        assert_eq!(networks.len(), 2);
        for (always_from, named) in [
            (
                json!(["192.0.2.0/24", "::ffff:192.0.2.0/120"]),
                "is an IPv4 network written as IPv6",
            ),
            (json!(["the office"]), "\"the office\" is not a network"),
            (json!(["192.0.2.7"]), "\"192.0.2.7\" is not a network"),
            (json!(["192.0.2.0/33"]), "\"192.0.2.0/33\" is not a network"),
            (json!([""]), "\"\" is not a network"),
            (json!([7]), "invalid type"),
            (json!("192.0.2.0/24"), "invalid type"),
        ] {
            let refused = read(always_from.clone()).unwrap_err().to_string();
            assert!(refused.contains(named), "{always_from}: {refused}");
        }
        let many: Vec<_> = (0..=255).map(|last| format!("192.0.2.{last}/32")).collect();
        assert!(matches!(read(json!(many)), Err(PolicyError::Networks(_))));
    }
}
