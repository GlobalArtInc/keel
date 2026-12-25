use serde_json::{Value, json};

use crate::address::Scope;

pub const NAMESPACE: &str = "keel-access";
pub const ACCOUNT: &str = "keel";
pub const TOKEN_COMMAND: &str = "kubectl -n keel-access get secret keel -o yaml";

const RBAC: &str = "rbac.authorization.k8s.io/v1";
const RBAC_GROUP: &str = "rbac.authorization.k8s.io";
const VIEW_ROLE: &str = "keel-view";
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
    ("argoproj.io", &["applications"], GET),
];
const WORK_RULES: [Rule; 3] = [
    (
        "apps",
        &[
            "daemonsets",
            "deployments",
            "deployments/scale",
            "statefulsets",
            "statefulsets/scale",
        ],
        &["patch"],
    ),
    ("batch", &["cronjobs", "jobs"], &["patch"]),
    ("", &["pods"], &["delete"]),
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
            if level != Level::View {
                documents.push(cluster_role(VIEW_ROLE, &[&VIEW_RULES]));
                documents.push(binding(VIEW_ROLE, None));
            }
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
        "type": "kubernetes.io/service-account-token",
    }));
    documents
        .iter()
        .map(|document| yaml(document, 0))
        .collect::<Vec<_>>()
        .join("---\n")
}

fn labels() -> Value {
    json!({ "app.kubernetes.io/managed-by": "keelkube" })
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
                vec![(Some("shop"), VIEW_ROLE)],
            ),
            (Level::View, named(&[]), vec![]),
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
    fn a_namespace_that_looks_like_another_value_stays_a_name() {
        let manifest = manifest(Level::View, &named(&["123", "no", "null", "1e3"]), false);
        let documents = documents(&manifest);
        let namespaces: Vec<_> = bindings(&documents)
            .into_iter()
            .map(|(namespace, _)| namespace.unwrap())
            .collect();
        assert_eq!(namespaces, ["123", "1e3", "no", "null"]);
        assert!(manifest.contains("namespace: \"no\"\n"));
    }
}
