use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::{Value, json};

use crate::address::{Name, Scope, is_label};
use crate::catalog::{self, Entry};
use crate::credential::{Bearer, Credential, SecretText};
use crate::discovery::Found;
use crate::document::{self, Fault, Node, decoded};
use crate::error::Error;
use crate::tls::Authority;

pub const NAMESPACE: &str = "keel-access";
pub const ACCOUNT: &str = "keel";
pub const TOKEN_COMMAND: &str = "kubectl -n keel-access get secret keel -o yaml";

const LABEL: &str = "app.kubernetes.io/managed-by";
const LABEL_VALUE: &str = "keelkube";
const TOKEN_TYPE: &str = "kubernetes.io/service-account-token";
const RIGHTS: [&str; 4] = [
    "clusterrolebindings",
    "rolebindings",
    "clusterroles",
    "roles",
];
const RBAC: &str = "rbac.authorization.k8s.io/v1";
const RBAC_GROUP: &str = "rbac.authorization.k8s.io";
const VIEW_ROLE: &str = "keel-view";
const CLUSTER_ROLE: &str = "keel-cluster";
const WORK_ROLE: &str = "keel-work";
const FULL_ROLE: &str = "cluster-admin";
const SECRETS: &str = "secrets";
const SEE: &[&str] = &["get", "list", "watch"];
const LOOK: &[&str] = &["get", "list"];
const CHANGE: &[&str] = &["create", "delete", "patch", "update"];
const VIEW_RULES: [Rule; 26] = [
    (
        "",
        &[
            "configmaps",
            "endpoints",
            "events",
            "limitranges",
            "namespaces",
            "nodes",
            "persistentvolumeclaims",
            "persistentvolumes",
            "pods",
            "replicationcontrollers",
            "resourcequotas",
            "serviceaccounts",
            "services",
        ],
        SEE,
    ),
    ("", &["pods/log"], &["get"]),
    (
        "admissionregistration.k8s.io",
        &[
            "mutatingadmissionpolicies",
            "mutatingadmissionpolicybindings",
            "mutatingwebhookconfigurations",
            "validatingadmissionpolicies",
            "validatingadmissionpolicybindings",
            "validatingwebhookconfigurations",
        ],
        SEE,
    ),
    ("apiextensions.k8s.io", &["customresourcedefinitions"], SEE),
    (
        "apps",
        &[
            "controllerrevisions",
            "daemonsets",
            "deployments",
            "replicasets",
            "statefulsets",
        ],
        SEE,
    ),
    ("argoproj.io", &["applications"], SEE),
    ("autoscaling", &["horizontalpodautoscalers"], SEE),
    ("autoscaling.k8s.io", &["verticalpodautoscalers"], SEE),
    ("batch", &["cronjobs", "jobs"], SEE),
    ("coordination.k8s.io", &["leases"], SEE),
    ("discovery.k8s.io", &["endpointslices"], SEE),
    (
        "gateway.networking.k8s.io",
        &[
            "backendtlspolicies",
            "gatewayclasses",
            "gateways",
            "grpcroutes",
            "httproutes",
            "listenersets",
            "referencegrants",
            "tcproutes",
            "tlsroutes",
            "udproutes",
        ],
        SEE,
    ),
    ("helm.toolkit.fluxcd.io", &["helmreleases"], SEE),
    (
        "image.toolkit.fluxcd.io",
        &[
            "imagepolicies",
            "imagerepositories",
            "imageupdateautomations",
        ],
        SEE,
    ),
    (
        "keda.sh",
        &[
            "clustertriggerauthentications",
            "scaledjobs",
            "scaledobjects",
            "triggerauthentications",
        ],
        SEE,
    ),
    ("kustomize.toolkit.fluxcd.io", &["kustomizations"], SEE),
    ("metrics.k8s.io", &["nodes", "pods"], LOOK),
    (
        "networking.k8s.io",
        &["ingressclasses", "ingresses", "networkpolicies"],
        SEE,
    ),
    ("node.k8s.io", &["runtimeclasses"], SEE),
    (
        "notification.toolkit.fluxcd.io",
        &["alerts", "providers", "receivers"],
        SEE,
    ),
    ("policy", &["poddisruptionbudgets"], SEE),
    (
        RBAC_GROUP,
        &[
            "clusterrolebindings",
            "clusterroles",
            "rolebindings",
            "roles",
        ],
        SEE,
    ),
    (
        "resource.k8s.io",
        &[
            "deviceclasses",
            "resourceclaims",
            "resourceclaimtemplates",
            "resourceslices",
        ],
        SEE,
    ),
    ("scheduling.k8s.io", &["priorityclasses"], SEE),
    (
        "source.toolkit.fluxcd.io",
        &[
            "buckets",
            "gitrepositories",
            "helmcharts",
            "helmrepositories",
            "ocirepositories",
        ],
        SEE,
    ),
    ("storage.k8s.io", &["storageclasses"], SEE),
];
const WORK_RULES: [Rule; 10] = [
    (
        "",
        &["configmaps", "persistentvolumeclaims", "services"],
        CHANGE,
    ),
    ("", &["pods"], &["delete"]),
    (
        "apps",
        &["daemonsets", "deployments", "statefulsets"],
        CHANGE,
    ),
    (
        "apps",
        &["deployments/scale", "statefulsets/scale"],
        &["patch"],
    ),
    ("apps", &["replicasets"], &["delete"]),
    ("autoscaling", &["horizontalpodautoscalers"], CHANGE),
    ("batch", &["cronjobs", "jobs"], CHANGE),
    (
        "gateway.networking.k8s.io",
        &["gateways", "grpcroutes", "httproutes", "tlsroutes"],
        CHANGE,
    ),
    (
        "networking.k8s.io",
        &["ingresses", "networkpolicies"],
        CHANGE,
    ),
    ("policy", &["poddisruptionbudgets"], CHANGE),
];
const CLUSTER_RULES: [Rule; 9] = [
    ("", &["namespaces", "nodes"], SEE),
    ("apiextensions.k8s.io", &["customresourcedefinitions"], SEE),
    ("gateway.networking.k8s.io", &["gatewayclasses"], SEE),
    ("metrics.k8s.io", &["nodes"], LOOK),
    ("networking.k8s.io", &["ingressclasses"], SEE),
    ("node.k8s.io", &["runtimeclasses"], SEE),
    ("resource.k8s.io", &["deviceclasses", "resourceslices"], SEE),
    ("scheduling.k8s.io", &["priorityclasses"], SEE),
    ("storage.k8s.io", &["storageclasses"], SEE),
];
const SECRET_RULES: [Rule; 1] = [("", &[SECRETS], LOOK)];
const TERMINAL_RULES: [Rule; 1] = [("", &["pods/exec"], &["create", "get"])];
const BUILT_IN: [&str; 12] = [
    "apiregistration.k8s.io",
    "authentication.k8s.io",
    "authorization.k8s.io",
    "certificates.k8s.io",
    "custom.metrics.k8s.io",
    "events.k8s.io",
    "external.metrics.k8s.io",
    "flowcontrol.apiserver.k8s.io",
    "internal.apiserver.k8s.io",
    "lifecycle.k8s.io",
    "metrics.k8s.io",
    "storagemigration.k8s.io",
];
const SPECIAL: [&str; 9] = ["y", "n", "yes", "no", "on", "off", "true", "false", "null"];

type Rule = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    View,
    Work,
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Switches {
    pub secrets: bool,
    pub terminal: bool,
}

impl Switches {
    fn rules(self) -> Vec<Value> {
        [
            (self.secrets, &SECRET_RULES),
            (self.terminal, &TERMINAL_RULES),
        ]
        .into_iter()
        .filter(|(is_on, _)| *is_on)
        .flat_map(|(_, rules)| listed(rules))
        .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CustomKind {
    group: String,
    plural: String,
}

impl CustomKind {
    pub fn new(group: &str, plural: &str) -> Result<Self, Error> {
        let refused = |path, text| Err(Error::invalid(path, text));
        if Name::parse(group).is_err() {
            return refused("group", "the group is not a valid name");
        }
        if !is_label(plural) {
            return refused("plural", "the resource is not a valid name");
        }
        if is_closed(group) {
            return refused(
                "group",
                "the group belongs to Kubernetes or to a section of Keel",
            );
        }
        if catalog::by_plural(group, plural).is_some() {
            return refused("plural", "the resource has a section of Keel");
        }
        if plural == SECRETS {
            return refused("plural", "resources named secrets are not read this way");
        }
        Ok(Self {
            group: group.to_owned(),
            plural: plural.to_owned(),
        })
    }

    pub fn group(&self) -> &str {
        &self.group
    }

    pub fn plural(&self) -> &str {
        &self.plural
    }
}

impl fmt::Display for CustomKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.plural, self.group)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Custom {
    pub kinds: Vec<CustomKind>,
    pub silent: Vec<String>,
}

pub fn custom(found: &Found) -> Custom {
    let kinds = found
        .resources
        .iter()
        .filter_map(|served| CustomKind::new(&served.group, &served.plural).ok())
        .collect();
    let silent = found
        .silent
        .iter()
        .filter(|group| !is_closed(group))
        .cloned()
        .collect();
    Custom { kinds, silent }
}

pub fn is_seen_from_namespaces(kind: &Entry) -> bool {
    CLUSTER_RULES
        .iter()
        .any(|(group, resources, _)| *group == kind.group && resources.contains(&kind.plural))
}

fn is_closed(group: &str) -> bool {
    let is_built_in = catalog::has_group(group) && !catalog::is_defined(group);
    is_built_in || BUILT_IN.contains(&group) || catalog::has_keys_in_messages(group)
}

pub fn manifest(level: Level, scope: &Scope, switches: Switches, custom: &[CustomKind]) -> String {
    let mut documents = vec![
        json!({ "kind": "Namespace", "apiVersion": "v1", "metadata": metadata(NAMESPACE, None) }),
        json!({
            "kind": "ServiceAccount",
            "apiVersion": "v1",
            "metadata": metadata(ACCOUNT, Some(NAMESPACE)),
            "automountServiceAccountToken": false,
        }),
    ];
    let switched_rules = switches.rules();
    let view_rules = [listed(&VIEW_RULES), listed_custom(custom)].concat();
    let role = match level {
        Level::View => {
            let rules = [view_rules.clone(), switched_rules].concat();
            documents.push(cluster_role(VIEW_ROLE, &rules));
            VIEW_ROLE
        }
        Level::Work => {
            let rules = [view_rules.clone(), listed(&WORK_RULES), switched_rules].concat();
            documents.push(cluster_role(WORK_ROLE, &rules));
            WORK_ROLE
        }
        Level::Full => FULL_ROLE,
    };
    match scope {
        Scope::All => documents.push(binding(role, None)),
        Scope::Named(namespaces) => {
            let (everywhere, rules) = match level {
                Level::View => (CLUSTER_ROLE, listed(&CLUSTER_RULES)),
                Level::Work | Level::Full => (VIEW_ROLE, view_rules),
            };
            documents.push(cluster_role(everywhere, &rules));
            documents.push(binding(everywhere, None));
            for namespace in namespaces {
                documents.push(binding(role, Some(namespace.as_str())));
            }
        }
        Scope::Except(_) => {}
    }
    documents.push(json!({
        "kind": "Secret",
        "apiVersion": "v1",
        "metadata": {
            "name": ACCOUNT,
            "namespace": NAMESPACE,
            "labels": labels(),
            "annotations": { "kubernetes.io/service-account.name": ACCOUNT },
        },
        "type": TOKEN_TYPE,
    }));
    documents
        .iter()
        .map(|document| yaml(document, 0))
        .collect::<Vec<_>>()
        .join("---\n")
}

pub fn cleanup() -> String {
    let rights = RIGHTS.map(|kind| format!("{kind}.{RBAC_GROUP}")).join(",");
    format!("kubectl delete {rights} --all-namespaces -l {LABEL}={LABEL_VALUE}")
}

#[derive(Debug)]
pub struct Answer {
    pub authority: Authority,
    pub credential: Credential,
    pub of_manifest: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the answer is too large")]
    TooLarge,
    #[error("the anchors of the answer unfold into too much")]
    Anchors,
    #[error("the answer cannot be read")]
    Unreadable,
    #[error("the answer is not a Secret")]
    Kind,
    #[error("the Secret does not hold the token of a service account")]
    Type,
    #[error("the Secret holds no token yet")]
    NoToken,
    #[error("the token in the Secret is not readable")]
    Token,
    #[error("the certificate of the cluster in the Secret is missing or not readable")]
    Authority,
}

impl Refusal {
    pub fn key(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::Anchors => "anchors",
            Self::Unreadable => "unreadable",
            Self::Kind => "kind",
            Self::Type => "type",
            Self::NoToken => "no_token",
            Self::Token => "token",
            Self::Authority => "authority",
        }
    }
}

impl From<Fault> for Refusal {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::TooLarge => Self::TooLarge,
            Fault::Unfolds => Self::Anchors,
            Fault::Unreadable => Self::Unreadable,
        }
    }
}

pub fn read_answer(text: &str) -> Result<Answer, Refusal> {
    let root = document::read(text)?;
    let word = |key: &str| root.get(key).and_then(Node::text);
    if word("kind") != Some("Secret") || word("apiVersion") != Some("v1") {
        return Err(Refusal::Kind);
    }
    if word("type") != Some(TOKEN_TYPE) {
        return Err(Refusal::Type);
    }
    let data = |key: &str| {
        root.get("data")
            .and_then(|data| data.entry(key))
            .filter(|value| !value.is_unset())
    };
    let token = data("token").ok_or(Refusal::NoToken)?;
    let token = token.text().and_then(decoded).ok_or(Refusal::Token)?;
    let token = SecretText::from(token);
    Bearer::of(&token).ok_or(Refusal::Token)?;
    let authority = data("ca.crt")
        .and_then(Node::text)
        .and_then(decoded)
        .and_then(|pem| Authority::from_pem(&pem).ok())
        .ok_or(Refusal::Authority)?;
    let metadata = root.get("metadata");
    let said = |key: &str| metadata.and_then(|metadata| metadata.entry(key));
    let label = said("labels").and_then(|labels| labels.entry(LABEL));
    Ok(Answer {
        authority,
        credential: Credential::Token(token),
        of_manifest: said("namespace").and_then(Node::text) == Some(NAMESPACE)
            && said("name").and_then(Node::text) == Some(ACCOUNT)
            && label.and_then(Node::text) == Some(LABEL_VALUE),
    })
}

fn labels() -> Value {
    json!({ LABEL: LABEL_VALUE })
}

fn metadata(name: &str, namespace: Option<&str>) -> Value {
    match namespace {
        Some(namespace) => json!({ "name": name, "namespace": namespace, "labels": labels() }),
        None => json!({ "name": name, "labels": labels() }),
    }
}

fn listed(rules: &[Rule]) -> Vec<Value> {
    rules
        .iter()
        .map(|(group, resources, verbs)| {
            json!({ "apiGroups": [group], "resources": resources, "verbs": verbs })
        })
        .collect()
}

fn listed_custom(custom: &[CustomKind]) -> Vec<Value> {
    let mut groups: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for kind in custom {
        groups.entry(&kind.group).or_default().insert(&kind.plural);
    }
    groups
        .into_iter()
        .map(|(group, plurals)| json!({ "apiGroups": [group], "resources": plurals, "verbs": SEE }))
        .collect()
}

fn cluster_role(name: &str, rules: &[Value]) -> Value {
    json!({
        "kind": "ClusterRole",
        "apiVersion": RBAC,
        "metadata": metadata(name, None),
        "rules": rules,
    })
}

fn binding(role: &str, namespace: Option<&str>) -> Value {
    json!({
        "kind": if namespace.is_some() { "RoleBinding" } else { "ClusterRoleBinding" },
        "apiVersion": RBAC,
        "metadata": metadata(ACCOUNT, namespace),
        "roleRef": { "apiGroup": RBAC_GROUP, "kind": "ClusterRole", "name": role },
        "subjects": [{ "kind": "ServiceAccount", "name": ACCOUNT, "namespace": NAMESPACE }],
    })
}

fn yaml(value: &Value, depth: usize) -> String {
    let indent = "  ".repeat(depth);
    match value {
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| {
                let key = scalar(key);
                match value {
                    Value::Object(_) => format!("{indent}{key}:\n{}", yaml(value, depth + 1)),
                    Value::Array(_) => format!("{indent}{key}:\n{}", yaml(value, depth)),
                    _ => format!("{indent}{key}: {}", yaml(value, depth)),
                }
            })
            .collect(),
        Value::Array(entries) => entries
            .iter()
            .map(|entry| {
                let entry = yaml(entry, depth + 1);
                format!("{indent}- {}", entry.trim_start())
            })
            .collect(),
        Value::String(text) => format!("{}\n", scalar(text)),
        plain => format!("{plain}\n"),
    }
}

fn scalar(text: &str) -> String {
    let plain = text.starts_with(|sign: char| sign.is_ascii_alphabetic())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'/' | b'-'))
        && !SPECIAL.contains(&text.to_ascii_lowercase().as_str());
    if plain {
        text.to_owned()
    } else {
        Value::from(text).to_string()
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;
    use crate::address::Namespace;
    use crate::catalog::{Change, KINDS};
    use crate::discovery::Served;

    const OFF: Switches = Switches {
        secrets: false,
        terminal: false,
    };
    const SECRETS_ON: Switches = Switches {
        secrets: true,
        ..OFF
    };
    const TERMINAL_ON: Switches = Switches {
        terminal: true,
        ..OFF
    };
    const ALL_ON: Switches = Switches {
        secrets: true,
        terminal: true,
    };

    fn named(names: &[&str]) -> Scope {
        Scope::Named(
            names
                .iter()
                .map(|name| Namespace::parse(name).unwrap())
                .collect(),
        )
    }

    fn documents(manifest: &str) -> Vec<Value> {
        serde_yaml_ng::Deserializer::from_str(manifest)
            .map(|document| Value::deserialize(document).unwrap())
            .collect()
    }

    fn given_verbs(documents: &[Value], role: &str, plural: &str) -> BTreeSet<String> {
        documents
            .iter()
            .filter(|document| {
                document["kind"] == "ClusterRole" && document["metadata"]["name"] == role
            })
            .flat_map(|role| role["rules"].as_array().unwrap())
            .filter(|rule| {
                rule["resources"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|resource| resource == plural || resource == "*")
            })
            .flat_map(|rule| rule["verbs"].as_array().unwrap())
            .map(|verb| verb.as_str().unwrap().to_owned())
            .collect()
    }

    fn bindings(documents: &[Value]) -> Vec<(Option<&str>, &str)> {
        documents
            .iter()
            .filter(|document| document.get("roleRef").is_some())
            .map(|binding| {
                (
                    binding["metadata"]["namespace"].as_str(),
                    binding["roleRef"]["name"].as_str().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn the_manifests_are_the_agreed_ones() {
        insta::assert_snapshot!("view", manifest(Level::View, &Scope::All, OFF, &[]));
        insta::assert_snapshot!(
            "view_in_one_namespace",
            manifest(Level::View, &named(&["shop"]), OFF, &[])
        );
        insta::assert_snapshot!(
            "work_in_two_namespaces",
            manifest(Level::Work, &named(&["shop", "data"]), OFF, &[])
        );
        insta::assert_snapshot!("full", manifest(Level::Full, &Scope::All, OFF, &[]));
    }

    fn verbs(rules: &[Rule], group: &str, plural: &str) -> BTreeSet<&'static str> {
        rules
            .iter()
            .filter(|(of, resources, _)| *of == group && resources.contains(&plural))
            .flat_map(|(_, _, verbs)| verbs.iter().copied())
            .collect()
    }

    fn roles(documents: &[Value]) -> impl Iterator<Item = &Value> {
        documents
            .iter()
            .filter(|document| document["kind"] == "ClusterRole")
    }

    #[test]
    fn every_kind_of_the_catalog_has_the_rights_it_needs_and_no_others() {
        for entry in KINDS {
            let may = |rules: &[Rule]| verbs(rules, entry.group, entry.plural);
            let set = |verbs: &[&'static str]| BTreeSet::from_iter(verbs.iter().copied());
            let seen: &[&'static str] = if entry.plural == SECRETS { &[] } else { SEE };
            assert_eq!(may(&VIEW_RULES), set(seen), "{entry:?}");
            let changed: &[&'static str] = match (entry.change, entry.kind) {
                (Change::Work, _) => CHANGE,
                (Change::Never, "Pod" | "ReplicaSet") => &["delete"],
                (Change::Never | Change::Full, _) => &[],
            };
            assert_eq!(may(&WORK_RULES), set(changed), "{entry:?}");
        }
    }

    #[test]
    fn the_whole_cluster_shows_only_what_has_no_namespace_and_names_none() {
        let hidden: Vec<&str> = KINDS
            .iter()
            .filter(|entry| {
                let seen = is_seen_from_namespaces(entry);
                assert!(!seen || !entry.namespaced, "{entry:?}");
                !seen && !entry.namespaced
            })
            .map(|entry| entry.id)
            .collect();
        assert_eq!(
            hidden,
            [
                "mutating_webhook",
                "validating_webhook",
                "validating_admission_policy",
                "validating_admission_policy_binding",
                "mutating_admission_policy",
                "mutating_admission_policy_binding",
                "cluster_trigger_authentication",
                "volume",
                "cluster_role",
                "cluster_role_binding",
            ]
        );
    }

    #[test]
    fn no_role_asks_for_everything_or_for_another_way_into_a_pod_or_an_account() {
        let own = [CustomKind::new("example.com", "backups").unwrap()];
        for level in [Level::View, Level::Work, Level::Full] {
            for scope in [Scope::All, named(&["shop"])] {
                for switches in [OFF, SECRETS_ON, TERMINAL_ON, ALL_ON] {
                    let documents = documents(&manifest(level, &scope, switches, &own));
                    for role in roles(&documents) {
                        let text = role["rules"].to_string();
                        for right in [
                            "*",
                            "/attach",
                            "/portforward",
                            "/proxy",
                            "/token",
                            "\"bind\"",
                            "\"escalate\"",
                            "\"impersonate\"",
                        ] {
                            assert!(!text.contains(right), "{level:?} {scope:?} {right}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn custom_kinds_are_listed_by_name_and_never_open_the_other_namespaces() {
        let own = [
            ("postgresql.example.com", "clusters"),
            ("example.com", "schedules"),
            ("example.com", "backups"),
            ("example.com", "backups"),
        ]
        .map(|(group, plural)| CustomKind::new(group, plural).unwrap());
        let expected = json!([
            { "apiGroups": ["example.com"], "resources": ["backups", "schedules"], "verbs": SEE },
            { "apiGroups": ["postgresql.example.com"], "resources": ["clusters"], "verbs": SEE },
        ]);
        for (level, scope, holders) in [
            (Level::View, Scope::All, vec![VIEW_ROLE]),
            (Level::View, named(&["shop"]), vec![VIEW_ROLE]),
            (Level::Work, Scope::All, vec![WORK_ROLE]),
            (Level::Work, named(&["shop"]), vec![WORK_ROLE, VIEW_ROLE]),
            (Level::Full, Scope::All, vec![]),
            (Level::Full, named(&["shop"]), vec![VIEW_ROLE]),
        ] {
            let documents = documents(&manifest(level, &scope, OFF, &own));
            let found: Vec<&str> = roles(&documents)
                .filter(|role| {
                    let rules = role["rules"].as_array().unwrap().iter();
                    let custom: Value = rules
                        .filter(|rule| rule["apiGroups"][0].as_str().unwrap().contains("example"))
                        .cloned()
                        .collect();
                    assert!(custom == json!([]) || custom == expected, "{custom}");
                    custom == expected
                })
                .map(|role| role["metadata"]["name"].as_str().unwrap())
                .collect();
            assert_eq!(found, holders, "{level:?} {scope:?}");
        }
    }

    #[test]
    fn what_is_not_a_custom_kind_is_refused() {
        for (group, plural) in [
            ("", "secrets"),
            ("", "backups"),
            ("*", "backups"),
            ("Example.com", "backups"),
            ("example.com/v1", "backups"),
            ("apps", "deployments"),
            ("apps", "backups"),
            ("rbac.authorization.k8s.io", "roles"),
            ("coordination.k8s.io", "backups"),
            ("autoscaling.k8s.io", "verticalpodautoscalers"),
            ("autoscaling.k8s.io", "secrets"),
            ("gateway.networking.k8s.io", "httproutes"),
            ("keda.sh", "clustertriggerauthentications"),
            ("source.toolkit.fluxcd.io", "gitrepositories"),
            ("notification.toolkit.fluxcd.io", "providers"),
            ("notification.toolkit.fluxcd.io", "backups"),
            ("example.com", ""),
            ("example.com", "*"),
            ("example.com", "backups/status"),
            ("example.com", "backups.example"),
            ("example.com", "Backups"),
            ("example.com", "secrets"),
        ] {
            let refused = CustomKind::new(group, plural);
            assert!(refused.is_err(), "{refused:?}");
        }
        for group in BUILT_IN {
            assert!(CustomKind::new(group, "events").is_err(), "{group}");
        }
        let served = |group: &str, plural: &str| Served {
            group: group.to_owned(),
            plural: plural.to_owned(),
            kind: "Any".to_owned(),
            versions: vec!["v1".to_owned()],
            namespaced: true,
        };
        let found = Found {
            resources: vec![
                served("apps", "deployments"),
                served("autoscaling.k8s.io", "verticalpodautoscalercheckpoints"),
                served("autoscaling.k8s.io", "verticalpodautoscalers"),
                served("coordination.k8s.io", "leases"),
                served("events.k8s.io", "events"),
                served("example.com", "backups"),
                served("example.com", "secrets"),
                served("metrics.k8s.io", "pods"),
                served("notification.toolkit.fluxcd.io", "backups"),
                served("snapshot.storage.k8s.io", "volumesnapshots"),
            ],
            silent: [
                "apps",
                "backup.example.com",
                "keda.sh",
                "metrics.k8s.io",
                "notification.toolkit.fluxcd.io",
            ]
            .map(str::to_owned)
            .into(),
        };
        let custom = custom(&found);
        assert_eq!(custom.silent, ["backup.example.com", "keda.sh"]);
        assert_eq!(
            custom.kinds,
            [
                ("autoscaling.k8s.io", "verticalpodautoscalercheckpoints"),
                ("example.com", "backups"),
                ("snapshot.storage.k8s.io", "volumesnapshots"),
            ]
            .map(|(group, plural)| CustomKind::new(group, plural).unwrap())
        );
    }

    #[test]
    fn secrets_are_readable_only_when_asked_for_and_only_in_the_chosen_scope() {
        let both: BTreeSet<String> = ["get", "list"].map(str::to_owned).into();
        for (level, role) in [(Level::View, VIEW_ROLE), (Level::Work, WORK_ROLE)] {
            for scope in [Scope::All, named(&["shop"])] {
                let without = documents(&manifest(level, &scope, OFF, &[]));
                assert!(!manifest(level, &scope, OFF, &[]).contains("secrets"));
                assert_eq!(given_verbs(&without, role, SECRETS), BTreeSet::new());
                let with = documents(&manifest(level, &scope, SECRETS_ON, &[]));
                assert_eq!(given_verbs(&with, role, SECRETS), both);
            }
        }
        let work = documents(&manifest(Level::Work, &named(&["shop"]), SECRETS_ON, &[]));
        assert_eq!(given_verbs(&work, VIEW_ROLE, SECRETS), BTreeSet::new());
    }

    #[test]
    fn a_terminal_takes_its_own_switch_and_ends_where_the_chosen_scope_ends() {
        let both: BTreeSet<String> = ["create", "get"].map(str::to_owned).into();
        for level in [Level::View, Level::Work, Level::Full] {
            for (scope, place) in [(Scope::All, None), (named(&["shop"]), Some("shop"))] {
                for closed in [OFF, SECRETS_ON] {
                    let manifest = manifest(level, &scope, closed, &[]);
                    assert!(!manifest.contains("exec"), "{level:?} {scope:?}");
                }
                for open in [TERMINAL_ON, ALL_ON] {
                    let documents = documents(&manifest(level, &scope, open, &[]));
                    let mut places = Vec::new();
                    for (place, role) in bindings(&documents) {
                        let verbs = given_verbs(&documents, role, "pods/exec");
                        if !verbs.is_empty() {
                            assert_eq!(verbs, both, "{level:?} {scope:?}");
                            places.push(place);
                        }
                    }
                    let expected = match level {
                        Level::View | Level::Work => vec![place],
                        Level::Full => Vec::new(),
                    };
                    assert_eq!(places, expected, "{level:?} {scope:?}");
                }
            }
        }
        let work = documents(&manifest(Level::Work, &named(&["shop"]), TERMINAL_ON, &[]));
        assert_eq!(given_verbs(&work, WORK_ROLE, SECRETS), BTreeSet::new());
    }

    #[test]
    fn rights_end_where_the_chosen_namespaces_end() {
        for (level, scope, expected) in [
            (Level::View, Scope::All, vec![(None, VIEW_ROLE)]),
            (
                Level::View,
                named(&["shop"]),
                vec![(None, CLUSTER_ROLE), (Some("shop"), VIEW_ROLE)],
            ),
            (Level::View, named(&[]), vec![(None, CLUSTER_ROLE)]),
            (Level::Work, Scope::All, vec![(None, WORK_ROLE)]),
            (
                Level::Work,
                named(&["shop", "data"]),
                vec![
                    (None, VIEW_ROLE),
                    (Some("data"), WORK_ROLE),
                    (Some("shop"), WORK_ROLE),
                ],
            ),
            (Level::Full, Scope::All, vec![(None, FULL_ROLE)]),
            (
                Level::Full,
                named(&["shop"]),
                vec![(None, VIEW_ROLE), (Some("shop"), FULL_ROLE)],
            ),
        ] {
            let documents = documents(&manifest(level, &scope, OFF, &[]));
            assert_eq!(bindings(&documents), expected, "{level:?} {scope:?}");
        }
    }

    #[test]
    fn the_cleanup_takes_every_right_and_leaves_the_account_and_its_token() {
        let cleanup = cleanup();
        assert_eq!(
            cleanup,
            "kubectl delete clusterrolebindings.rbac.authorization.k8s.io,\
             rolebindings.rbac.authorization.k8s.io,clusterroles.rbac.authorization.k8s.io,\
             roles.rbac.authorization.k8s.io --all-namespaces \
             -l app.kubernetes.io/managed-by=keelkube"
        );
        for level in [Level::View, Level::Work, Level::Full] {
            for document in documents(&manifest(level, &named(&["shop"]), ALL_ON, &[])) {
                let kind = document["kind"].as_str().unwrap().to_lowercase();
                assert_eq!(document["metadata"]["labels"], labels(), "{kind}");
                let taken = cleanup.contains(&format!("{kind}s.{RBAC_GROUP}"));
                assert_eq!(taken, document["apiVersion"] == RBAC, "{kind}");
            }
        }
    }

    #[test]
    fn a_namespace_that_looks_like_another_value_stays_a_name() {
        let manifest = manifest(Level::View, &named(&["123", "no", "null", "1e3"]), OFF, &[]);
        let documents = documents(&manifest);
        let namespaces: Vec<_> = bindings(&documents)
            .into_iter()
            .filter_map(|(namespace, _)| namespace)
            .collect();
        assert_eq!(namespaces, ["123", "1e3", "no", "null"]);
        assert!(manifest.contains("namespace: \"no\"\n"));
    }
}
