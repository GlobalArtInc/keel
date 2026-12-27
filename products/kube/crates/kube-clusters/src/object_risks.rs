use std::collections::BTreeSet;

use keel::prelude::*;
use keel_kube_client::catalog::Entry;

use crate::workload_page::label;

const CONTAINERS: [&str; 3] = ["initContainers", "containers", "ephemeralContainers"];
const FOLDERS: [&str; 2] = ["hostPath", "local"];
const OF_RIGHTS: [&str; 4] = [
    "role",
    "cluster_role",
    "role_binding",
    "cluster_role_binding",
];
const ADMISSION: &str = "admissionregistration.k8s.io";
const AGGREGATION: &str = "apiregistration.k8s.io";
const API_SERVICE: &str = "APIService";
const WEBHOOK: &str = "Webhook";
const DEFINITION: &str = "definition";
const VOLUME: &str = "volume";
const SECRET: &str = "secret";
const KEYS_OF_THE_CLUSTER: [&str; 2] = [
    "kubernetes.io/service-account-token",
    "bootstrap.kubernetes.io/token",
];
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
    Relay,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectRisk")]
pub(crate) struct Risk {
    pub code: RiskCode,
    container: Option<String>,
}

pub(crate) fn of(group: &str, kind: Option<&Entry>, object: &Value) -> BTreeSet<Risk> {
    let is = |id: &str| kind.is_some_and(|entry| entry.id == id);
    let spec = &object["spec"];
    let is_served_elsewhere =
        group == AGGREGATION && object["kind"] == API_SERVICE && !spec["service"].is_null();
    let is_converted_elsewhere = is(DEFINITION) && spec["conversion"]["strategy"] == WEBHOOK;
    let of_rights = kind.is_some_and(|entry| OF_RIGHTS.contains(&entry.id))
        || (is(SECRET) && KEYS_OF_THE_CLUSTER.iter().any(|key| object["type"] == *key));
    let mut found: BTreeSet<Risk> = [
        (RiskCode::HostPath, is(VOLUME) && spec["local"].is_object()),
        (RiskCode::Rights, of_rights),
        (RiskCode::Admission, group == ADMISSION),
        (
            RiskCode::Relay,
            is_served_elsewhere || is_converted_elsewhere,
        ),
    ]
    .into_iter()
    .filter(|(_, is_met)| *is_met)
    .map(|(code, _)| Risk {
        code,
        container: None,
    })
    .collect();
    if !is(DEFINITION) {
        look(object, None, &mut found);
    }
    found
}

pub(crate) fn added(
    group: &str,
    kind: Option<&Entry>,
    before: &Value,
    after: &Value,
) -> BTreeSet<Risk> {
    let known = of(group, kind, before);
    let mounts = Mount::all(before);
    let is_wider = !folders(after).is_subset(&folders(before))
        || Mount::all(after)
            .into_iter()
            .any(|mount| !mount.is_within(&mounts));
    of(group, kind, after)
        .into_iter()
        .filter(|risk| !known.contains(risk) || (is_wider && risk.code == RiskCode::HostPath))
        .collect()
}

fn folders(object: &Value) -> BTreeSet<Option<&str>> {
    let mut found = BTreeSet::new();
    visit(object, &mut |part| {
        for folder in FOLDERS.map(|key| &part[key]) {
            if folder.is_object() {
                found.insert(folder["path"].as_str());
            }
        }
    });
    found
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Mount<'v> {
    container: Option<&'v str>,
    folder: Option<&'v str>,
    inside: &'v str,
    pattern: &'v str,
    is_writable: bool,
}

impl<'v> Mount<'v> {
    fn all(object: &'v Value) -> BTreeSet<Self> {
        let mut found = BTreeSet::new();
        visit(object, &mut |pod| {
            for volume in items(&pod["volumes"]).filter(|volume| volume["hostPath"].is_object()) {
                for container in CONTAINERS.into_iter().flat_map(|list| items(&pod[list])) {
                    let own = items(&container["volumeMounts"])
                        .filter(|mount| mount["name"] == volume["name"])
                        .map(|mount| Self::of(container, volume, mount));
                    found.extend(own);
                }
            }
        });
        found
    }

    fn of(container: &'v Value, volume: &'v Value, mount: &'v Value) -> Self {
        Self {
            container: container["name"].as_str(),
            folder: volume["hostPath"]["path"].as_str(),
            inside: mount["subPath"].as_str().unwrap_or_default(),
            pattern: mount["subPathExpr"].as_str().unwrap_or_default(),
            is_writable: mount["readOnly"] != Value::Bool(true),
        }
    }

    fn is_within(&self, known: &BTreeSet<Self>) -> bool {
        let writable = Self {
            is_writable: true,
            ..*self
        };
        known.contains(self) || known.contains(&writable)
    }
}

fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

fn visit<'v>(value: &'v Value, see: &mut impl FnMut(&'v Value)) {
    match value {
        Value::Array(list) => {
            for value in list {
                visit(value, see);
            }
        }
        Value::Object(fields) => {
            see(value);
            for value in fields.values() {
                visit(value, see);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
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

    const CRD: &str = "apiextensions.k8s.io";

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
    fn an_edit_answers_only_for_what_it_adds() {
        let workload = |path: &str, containers: Value| {
            let volumes = json!([{ "name": "node", "hostPath": { "path": path } }]);
            let pod = json!({ "volumes": volumes, "containers": containers });
            json!({ "spec": { "template": { "spec": pod } } })
        };
        let container = |name: &str, own: Value| json!([{ "name": name, "securityContext": own }]);
        let privileged = json!({ "privileged": true });
        let all = json!({ "privileged": true, "capabilities": { "add": ["ALL"] } });
        let disk = |path: &str| json!({ "spec": { "local": { "path": path } } });
        let app = || Some("app".to_owned());
        let live = workload("/var/log", container("app", privileged.clone()));
        let mounted = |containers: &[(&str, bool)]| {
            let containers = containers.iter().map(|(name, is_read_only)| {
                let mount =
                    json!({ "name": "node", "mountPath": "/host", "readOnly": is_read_only });
                json!({ "name": name, "volumeMounts": [mount] })
            });
            workload("/", containers.collect())
        };
        let planned = |workload: Value| json!({ "spec": { "jobTemplate": workload } });
        let (reading, writing) = (mounted(&[("app", true)]), mounted(&[("app", false)]));
        for (kind, before, after, expected) in [
            ("deployment", &live, live.clone(), vec![]),
            (
                "deployment",
                &live,
                workload("/var/log", container("app", json!({}))),
                vec![],
            ),
            (
                "deployment",
                &live,
                workload("/var/log", container("app", all)),
                vec![(RiskCode::AllCapabilities, app())],
            ),
            (
                "deployment",
                &live,
                workload("/var/log", container("other", privileged.clone())),
                vec![(RiskCode::Privileged, Some("other".to_owned()))],
            ),
            (
                "deployment",
                &live,
                workload("/", container("app", privileged.clone())),
                vec![(RiskCode::HostPath, None)],
            ),
            (
                "cron_job",
                &planned(reading.clone()),
                planned(mounted(&[("app", true), ("other", true)])),
                vec![(RiskCode::HostPath, None)],
            ),
            (
                "daemon_set",
                &reading,
                writing.clone(),
                vec![(RiskCode::HostPath, None)],
            ),
            ("daemon_set", &writing, reading.clone(), vec![]),
            (
                "volume",
                &disk("/mnt/one"),
                disk("/mnt/two"),
                vec![(RiskCode::HostPath, None)],
            ),
        ] {
            let entry = by_id(kind).expect("a kind");
            let found: Vec<_> = added(entry.group, Some(entry), before, &after)
                .into_iter()
                .map(|risk| (risk.code, risk.container))
                .collect();
            assert_eq!(found, expected, "{after}");
        }
    }

    #[test]
    fn rights_and_a_disk_of_a_node_are_risks_and_the_scheme_of_a_definition_is_not() {
        let whole = |code: RiskCode| -> Vec<(RiskCode, Option<String>)> { vec![(code, None)] };
        for kind in OF_RIGHTS {
            assert_eq!(found(kind, &json!({})), whole(RiskCode::Rights), "{kind}");
        }
        for key in KEYS_OF_THE_CLUSTER {
            let key = json!({ "type": key });
            assert_eq!(found(SECRET, &key), whole(RiskCode::Rights), "{key}");
            assert!(found("config_map", &key).is_empty(), "{key}");
        }
        assert!(found(SECRET, &json!({ "type": "Opaque" })).is_empty());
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

    #[test]
    fn what_hands_requests_to_another_service_is_a_risk_and_what_the_cluster_serves_is_not() {
        let api = |spec: Value| {
            let object = json!({ "kind": API_SERVICE, "spec": spec });
            of(AGGREGATION, None, &object)
        };
        let definition = |spec: Value| of(CRD, by_id(DEFINITION), &json!({ "spec": spec }));
        let service = json!({ "name": "metrics", "namespace": "monitoring" });
        let scheme = json!({ "properties": { "hostPath": { "type": "string" } } });
        let relay = BTreeSet::from([Risk {
            code: RiskCode::Relay,
            container: None,
        }]);
        for (found, is_relay) in [
            (api(json!({ "service": service })), true),
            (api(json!({ "group": "example.com" })), false),
            (api(json!({ "service": null })), false),
            (
                definition(
                    json!({ "conversion": { "strategy": "Webhook" }, "versions": [scheme] }),
                ),
                true,
            ),
            (
                definition(json!({ "conversion": { "strategy": "None" } })),
                false,
            ),
            (definition(json!({ "versions": [scheme] })), false),
        ] {
            let expected = if is_relay {
                relay.clone()
            } else {
                BTreeSet::new()
            };
            assert_eq!(found, expected);
        }
    }
}
