use std::collections::BTreeSet;

use keel::prelude::*;
use keel_kube_client::catalog::Entry;

use crate::workload_page::label;

const CONTAINERS: [&str; 3] = ["initContainers", "containers", "ephemeralContainers"];
const OF_RIGHTS: [&str; 4] = [
    "role",
    "cluster_role",
    "role_binding",
    "cluster_role_binding",
];
const ADMISSION: &str = "admissionregistration.k8s.io";
const DEFINITION: &str = "definition";
const VOLUME: &str = "volume";
const CAPABILITY: &str = "CAP_";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectRiskCode",
    rename_all = "snake_case"
)]
pub(crate) enum RiskCode {
    Privileged,
    AllCapabilities,
    SysAdmin,
    HostPath,
    HostProcess,
    HostPid,
    HostIpc,
    HostNetwork,
    Rights,
    Admission,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectRisk")]
pub(crate) struct Risk {
    pub code: RiskCode,
    container: Option<String>,
}

pub(crate) fn of(group: &str, kind: Option<&Entry>, object: &Value) -> BTreeSet<Risk> {
    let mut found = BTreeSet::new();
    if group == ADMISSION {
        found.insert(Risk {
            code: RiskCode::Admission,
            container: None,
        });
    }
    let is_of_rights = |entry: &Entry| OF_RIGHTS.contains(&entry.id);
    if kind.is_some_and(is_of_rights) {
        found.insert(Risk {
            code: RiskCode::Rights,
            container: None,
        });
    }
    let is_volume = kind.is_some_and(|entry| entry.id == VOLUME);
    if is_volume && object["spec"]["local"].is_object() {
        found.insert(Risk {
            code: RiskCode::HostPath,
            container: None,
        });
    }
    if kind.is_none_or(|entry| entry.id != DEFINITION) {
        look(object, None, &mut found);
    }
    found
}

fn look(value: &Value, container: Option<&str>, found: &mut BTreeSet<Risk>) {
    match value {
        Value::Array(list) => {
            for value in list {
                look(value, container, found);
            }
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                found.extend(codes(key, value).into_iter().map(|code| Risk {
                    code,
                    container: container.map(label),
                }));
                match value {
                    Value::Array(list) if CONTAINERS.contains(&key.as_str()) => {
                        for own in list {
                            look(own, own["name"].as_str(), found);
                        }
                    }
                    value => look(value, container, found),
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn codes(key: &str, value: &Value) -> Vec<RiskCode> {
    let is_on = *value == Value::Bool(true);
    match key {
        "privileged" if is_on => vec![RiskCode::Privileged],
        "hostPID" if is_on => vec![RiskCode::HostPid],
        "hostIPC" if is_on => vec![RiskCode::HostIpc],
        "hostProcess" if is_on => vec![RiskCode::HostProcess],
        "hostNetwork" if is_on => vec![RiskCode::HostNetwork],
        "hostPath" if value.is_object() => vec![RiskCode::HostPath],
        "capabilities" => value["add"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|name| capability(name.as_str()?))
            .collect(),
        _ => Vec::new(),
    }
}

fn capability(name: &str) -> Option<RiskCode> {
    let name = name.to_ascii_uppercase();
    match name.strip_prefix(CAPABILITY).unwrap_or(&name) {
        "ALL" => Some(RiskCode::AllCapabilities),
        "SYS_ADMIN" => Some(RiskCode::SysAdmin),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use keel_kube_client::catalog::by_id;

    use super::*;

    fn found(kind: &str, object: &Value) -> Vec<(RiskCode, Option<String>)> {
        let kind = by_id(kind);
        of(
            kind.map_or("example.com", |entry| entry.group),
            kind,
            object,
        )
        .into_iter()
        .map(|risk| (risk.code, risk.container))
        .collect()
    }

    #[test]
    fn a_risk_is_found_wherever_a_pod_lies() {
        let pod = json!({
            "containers": [{ "name": "app", "image": "a" }],
            "initContainers": [{ "name": "init", "securityContext": { "privileged": true } }],
        });
        let of_init = [(RiskCode::Privileged, Some("init".to_owned()))];
        let template = json!({ "spec": { "template": { "spec": pod } } });
        for kind in [
            "deployment",
            "stateful_set",
            "daemon_set",
            "replica_set",
            "replication_controller",
            "job",
        ] {
            assert_eq!(found(kind, &template), of_init, "{kind}");
        }
        let planned = json!({ "spec": { "jobTemplate": template } });
        assert_eq!(found("cron_job", &planned), of_init);
        assert_eq!(found("pod", &json!({ "spec": pod })), of_init);
        assert_eq!(found("backups.example.com", &planned), of_init);
    }

    #[test]
    fn every_way_out_of_a_pod_is_named_and_a_plain_pod_has_none() {
        let pod = json!({ "spec": {
            "hostPID": true, "hostIPC": true, "hostNetwork": true,
            "volumes": [{ "name": "node", "hostPath": { "path": "/" } }],
            "containers": [
                { "name": "all", "securityContext": { "capabilities": { "add": ["all"] } } },
                { "name": "windows", "securityContext": { "windowsOptions": { "hostProcess": true } } },
                { "name": "bind", "securityContext": { "capabilities": { "add": ["NET_BIND_SERVICE"] } } },
            ],
            "securityContext": { "windowsOptions": { "hostProcess": true } },
            "ephemeralContainers": [
                { "name": "debug", "securityContext": { "capabilities": { "add": ["CAP_SYS_ADMIN"] } } },
            ],
        } });
        assert_eq!(
            found("pod", &pod),
            [
                (RiskCode::AllCapabilities, Some("all".to_owned())),
                (RiskCode::SysAdmin, Some("debug".to_owned())),
                (RiskCode::HostPath, None),
                (RiskCode::HostProcess, None),
                (RiskCode::HostProcess, Some("windows".to_owned())),
                (RiskCode::HostPid, None),
                (RiskCode::HostIpc, None),
                (RiskCode::HostNetwork, None),
            ]
        );
        let plain = json!({ "spec": {
            "hostPID": false, "hostNetwork": null,
            "volumes": [{ "name": "own", "emptyDir": {} }],
            "containers": [{ "name": "app", "securityContext": {
                "privileged": false, "capabilities": { "drop": ["ALL"] },
            } }],
        } });
        assert!(found("pod", &plain).is_empty());
        assert!(found("pod", &json!({ "spec": "privileged" })).is_empty());
    }

    #[test]
    fn rights_and_a_disk_of_a_node_are_risks_and_the_scheme_of_a_definition_is_not() {
        let whole = |code: RiskCode| -> Vec<(RiskCode, Option<String>)> { vec![(code, None)] };
        for kind in OF_RIGHTS {
            assert_eq!(found(kind, &json!({})), whole(RiskCode::Rights), "{kind}");
        }
        let of_node = json!({ "spec": { "hostPath": { "path": "/data" } } });
        assert_eq!(found("volume", &of_node), whole(RiskCode::HostPath));
        let of_disk = json!({ "spec": { "local": { "path": "/mnt/disks/one" } } });
        assert_eq!(found("volume", &of_disk), whole(RiskCode::HostPath));
        assert!(found("backups.example.com", &of_disk).is_empty());
        assert!(found("definition", &of_node).is_empty());
    }

    #[test]
    fn what_takes_part_in_admission_is_a_risk_also_when_keel_does_not_know_the_kind() {
        let admission = [(RiskCode::Admission, None::<String>)];
        for kind in [
            "mutating_webhook",
            "validating_webhook",
            "mutating_admission_policy",
            "mutating_admission_policy_binding",
            "validating_admission_policy",
            "validating_admission_policy_binding",
        ] {
            assert_eq!(found(kind, &json!({})), admission, "{kind}");
        }
        let unheard = of(ADMISSION, None, &json!({}));
        assert_eq!(
            unheard.first().map(|risk| risk.code),
            Some(RiskCode::Admission)
        );
        assert!(of("policy", None, &json!({})).is_empty());
    }
}
