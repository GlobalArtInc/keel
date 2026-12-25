use serde_json::{Value, json};

use crate::address::Scope;
use crate::credential::{Bearer, Credential, SecretText};
use crate::document::{self, Fault, Node, decoded};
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
const LOOK: &[&str] = &["get", "list"];
const GET: &[&str] = &["get"];
const VIEW_RULES: [Rule; 9] = [
    ("", &["events", "namespaces", "nodes", "pods"], LOOK),
    ("", &["pods/log"], GET),
    (
        "apps",
        &[
            "controllerrevisions",
            "daemonsets",
            "deployments",
            "replicasets",
            "statefulsets",
        ],
        LOOK,
    ),
    ("batch", &["cronjobs", "jobs"], LOOK),
    ("metrics.k8s.io", &["nodes", "pods"], LOOK),
    ("kustomize.toolkit.fluxcd.io", &["kustomizations"], GET),
    ("helm.toolkit.fluxcd.io", &["helmreleases"], GET),
    (
        "source.toolkit.fluxcd.io",
        &["gitrepositories", "helmrepositories", "ocirepositories"],
        GET,
    ),
    ("argoproj.io", &["applications"], LOOK),
];
const WORK_RULES: [Rule; 4] = [
    (
        "apps",
        &["daemonsets", "deployments", "statefulsets"],
        &["create", "patch", "update"],
    ),
    (
        "apps",
        &["deployments/scale", "statefulsets/scale"],
        &["patch"],
    ),
    ("batch", &["cronjobs", "jobs"], &["create", "update"]),
    ("", &["pods"], &["delete"]),
];
const CLUSTER_RULES: [Rule; 2] = [
    ("", &["namespaces", "nodes"], LOOK),
    ("metrics.k8s.io", &["nodes"], LOOK),
];
const SECRET_RULES: [Rule; 1] = [("", &["secrets"], LOOK)];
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

pub fn manifest(level: Level, scope: &Scope, secrets: bool) -> String {
    let mut documents = vec![
        json!({ "kind": "Namespace", "apiVersion": "v1", "metadata": metadata(NAMESPACE, None) }),
        json!({
            "kind": "ServiceAccount",
            "apiVersion": "v1",
            "metadata": metadata(ACCOUNT, Some(NAMESPACE)),
            "automountServiceAccountToken": false,
        }),
    ];
    let secret_rules: &[Rule] = if secrets { &SECRET_RULES } else { &[] };
    let role = match level {
        Level::View => {
            documents.push(cluster_role(VIEW_ROLE, &[&VIEW_RULES, secret_rules]));
            VIEW_ROLE
        }
        Level::Work => {
            let rules: [&[Rule]; 3] = [&VIEW_RULES, &WORK_RULES, secret_rules];
            documents.push(cluster_role(WORK_ROLE, &rules));
            WORK_ROLE
        }
        Level::Full => FULL_ROLE,
    };
    match scope {
        Scope::All => documents.push(binding(role, None)),
        Scope::Named(namespaces) => {
            let (everywhere, rules): (_, &[Rule]) = match level {
                Level::View => (CLUSTER_ROLE, &CLUSTER_RULES),
                Level::Work | Level::Full => (VIEW_ROLE, &VIEW_RULES),
            };
            documents.push(cluster_role(everywhere, &[rules]));
            documents.push(binding(everywhere, None));
            for namespace in namespaces {
                documents.push(binding(role, Some(namespace.as_str())));
            }
        }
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

fn cluster_role(name: &str, rules: &[&[Rule]]) -> Value {
    let rules: Vec<Value> = rules
        .iter()
        .flat_map(|rules| rules.iter())
        .map(|(group, resources, verbs)| {
            json!({ "apiGroups": [group], "resources": resources, "verbs": verbs })
        })
        .collect();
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
    use std::collections::BTreeSet;

    use serde::Deserialize;

    use super::*;
    use crate::address::Namespace;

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

    fn secret_verbs(documents: &[Value], role: &str) -> BTreeSet<String> {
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
                    .any(|resource| resource == "secrets" || resource == "*")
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
        insta::assert_snapshot!("view", manifest(Level::View, &Scope::All, false));
        insta::assert_snapshot!(
            "view_in_one_namespace",
            manifest(Level::View, &named(&["shop"]), false)
        );
        insta::assert_snapshot!(
            "work_in_two_namespaces",
            manifest(Level::Work, &named(&["shop", "data"]), false)
        );
        insta::assert_snapshot!("full", manifest(Level::Full, &Scope::All, false));
    }

    #[test]
    fn secrets_are_readable_only_when_asked_for_and_only_in_the_chosen_scope() {
        let both: BTreeSet<String> = ["get", "list"].map(str::to_owned).into();
        for (level, role) in [(Level::View, VIEW_ROLE), (Level::Work, WORK_ROLE)] {
            for scope in [Scope::All, named(&["shop"])] {
                let without = documents(&manifest(level, &scope, false));
                assert!(!manifest(level, &scope, false).contains("secrets"));
                assert_eq!(secret_verbs(&without, role), BTreeSet::new());
                let with = documents(&manifest(level, &scope, true));
                assert_eq!(secret_verbs(&with, role), both);
            }
        }
        let work = documents(&manifest(Level::Work, &named(&["shop"]), true));
        assert_eq!(secret_verbs(&work, VIEW_ROLE), BTreeSet::new());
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
            let documents = documents(&manifest(level, &scope, false));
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
            for document in documents(&manifest(level, &named(&["shop"]), true)) {
                let kind = document["kind"].as_str().unwrap().to_lowercase();
                assert_eq!(document["metadata"]["labels"], labels(), "{kind}");
                let taken = cleanup.contains(&format!("{kind}s.{RBAC_GROUP}"));
                assert_eq!(taken, document["apiVersion"] == RBAC, "{kind}");
            }
        }
    }

    #[test]
    fn a_namespace_that_looks_like_another_value_stays_a_name() {
        let manifest = manifest(Level::View, &named(&["123", "no", "null", "1e3"]), false);
        let documents = documents(&manifest);
        let namespaces: Vec<_> = bindings(&documents)
            .into_iter()
            .filter_map(|(namespace, _)| namespace)
            .collect();
        assert_eq!(namespaces, ["123", "1e3", "no", "null"]);
        assert!(manifest.contains("namespace: \"no\"\n"));
    }
}
