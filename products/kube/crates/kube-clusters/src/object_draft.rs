use std::collections::BTreeSet;
use std::mem;

use keel::prelude::*;
use keel_kube_client::account::CustomKind;
use keel_kube_client::ownership::Owner;
use keel_kube_client::{Namespace, NewObject, Object, ObjectKind, SecretFlaw, catalog, yaml};

use crate::custom_kinds::is_secret;
use crate::namespace_facts::NAMESPACE;
use crate::object_place::Making;
use crate::object_risks::{self, Risk};
use crate::workload_page::label;
use crate::workload_refusal::{ERROR_TYPE, ERROR_UNKNOWN, REASONS_CAP};
use crate::workload_yaml::{LAST_APPLIED, LAST_APPLIED_SHOWN, TEXT, flawed};

pub(crate) const OBJECTS_MAX: usize = 50;
const ERROR_EMPTY: &str = "kube.object.create.error.empty";
const ERROR_MANY: &str = "kube.object.create.error.many";
const ERROR_BODY: &str = "kube.object.create.error.body";
const ERROR_BASE64: &str = "kube.object.create.error.base64";
const ANY_PLURAL: &str = "objects";
const LIST: &str = "List";
const DEFINITION: &str = "definition";
const STATUS: &str = "status";
const METADATA: &str = "metadata";
const NAMED: [&str; 2] = [METADATA, "name"];
const PLACED: [&str; 2] = [METADATA, "namespace"];
const OF_THE_CLUSTER: [(&[&str], &str); 9] = [
    (&[STATUS], STATUS),
    (&[METADATA, "uid"], "metadata.uid"),
    (&[METADATA, "resourceVersion"], "metadata.resourceVersion"),
    (&[METADATA, "generation"], "metadata.generation"),
    (
        &[METADATA, "creationTimestamp"],
        "metadata.creationTimestamp",
    ),
    (&[METADATA, "managedFields"], "metadata.managedFields"),
    (&[METADATA, "selfLink"], "metadata.selfLink"),
    (&[METADATA, "ownerReferences"], "metadata.ownerReferences"),
    (&[METADATA, "annotations", LAST_APPLIED], LAST_APPLIED_SHOWN),
];

pub(crate) type KindName = (String, String);

pub(crate) struct Draft {
    pub line: usize,
    pub end_line: usize,
    pub group: String,
    pub version: String,
    pub kind: String,
    pub namespace: Option<String>,
    pub name: Option<String>,
    pub left_out: Vec<&'static str>,
    pub risks: BTreeSet<Risk>,
    body: Body,
}

enum Body {
    Open(Value),
    Sealed(yaml::Document),
    Taken,
}

pub(crate) fn read(text: &str) -> Result<Vec<Draft>> {
    let documents = yaml::read_many(text).map_err(flawed)?;
    if documents.is_empty() {
        return Err(KeelError::validation(ERROR_EMPTY).field(TEXT));
    }
    if documents.len() > OBJECTS_MAX {
        return Err(KeelError::validation(ERROR_MANY)
            .field(TEXT)
            .param("limit", OBJECTS_MAX));
    }
    let mut drafts: Vec<Draft> = documents.into_iter().map(Draft::of).collect();
    drafts.sort_by_key(|draft| draft.new_namespace().is_none());
    Ok(drafts)
}

impl Draft {
    fn of(mut document: yaml::Document) -> Self {
        let text = |path: &[&str]| {
            let text = document.text(path).filter(|text| !text.is_empty());
            text.map(str::to_owned)
        };
        let is_misread = document.text(&PLACED).is_none() && document.holds(&PLACED);
        let namespace = text(&PLACED).or_else(|| is_misread.then(String::new));
        let name = text(&NAMED);
        let kind = text(&["kind"]).unwrap_or_default();
        let api = text(&["apiVersion"]).unwrap_or_default();
        let (group, version) = api.split_once('/').unwrap_or(("", api.as_str()));
        let left_out = without_the_cluster(&mut document);
        let (line, end_line) = (document.line, document.end_line);
        let entry = catalog::by_kind(group, &kind);
        let (risks, body) = if may_hold_secrets(&kind, &document) {
            let head = json!({ "type": document.text(&["type"]) });
            (
                object_risks::of(group, entry, &head),
                Body::Sealed(document),
            )
        } else {
            let value = document.into_value();
            (object_risks::of(group, entry, &value), Body::Open(value))
        };
        Self {
            line,
            end_line,
            risks,
            group: group.to_owned(),
            version: version.to_owned(),
            kind,
            namespace,
            name,
            left_out,
            body,
        }
    }

    pub(crate) fn making(&self) -> Making {
        match catalog::by_kind(&self.group, &self.kind) {
            Some(entry) => Making::Known(entry),
            None if self.is_nowhere_in_keel() => Making::Unknown,
            None => Making::Custom,
        }
    }

    fn is_nowhere_in_keel(&self) -> bool {
        is_secret(&self.kind) || CustomKind::new(&self.group, ANY_PLURAL).is_err()
    }

    pub(crate) fn is_named(&self) -> bool {
        !self.kind.is_empty() && !self.version.is_empty()
    }

    pub(crate) fn is_list(&self) -> bool {
        match &self.body {
            Body::Sealed(document) => is_list(&self.kind, document),
            Body::Open(_) | Body::Taken => false,
        }
    }

    pub(crate) fn new_namespace(&self) -> Option<&str> {
        self.name.as_deref().filter(|_| self.is(NAMESPACE))
    }

    pub(crate) fn defines(&self) -> Option<KindName> {
        let Body::Open(value) = &self.body else {
            return None;
        };
        let text = |pointer: &str| value.pointer(pointer)?.as_str().map(str::to_owned);
        self.is(DEFINITION)
            .then(|| Some((text("/spec/group")?, text("/spec/names/kind")?)))
            .flatten()
    }

    fn is(&self, id: &str) -> bool {
        matches!(self.making(), Making::Known(entry) if entry.id == id)
    }

    pub(crate) fn take(
        &mut self,
        kind: &ObjectKind,
        namespace: Option<&Namespace>,
    ) -> Result<(NewObject, Option<Owner>)> {
        let mut value = match mem::replace(&mut self.body, Body::Taken) {
            Body::Open(value) => value,
            Body::Sealed(document) if self.making().is_secret() => {
                let namespace = namespace.ok_or_else(misshapen)?;
                return NewObject::secret(document, namespace).map_err(unfit);
            }
            Body::Sealed(document) => {
                let value = document.into_value();
                self.risks = object_risks::of(&self.group, None, &value);
                value
            }
            Body::Taken => return Err(misshapen()),
        };
        if let (Some(namespace), Some(metadata)) = (
            namespace,
            value.get_mut(METADATA).and_then(Value::as_object_mut),
        ) {
            metadata.insert("namespace".to_owned(), json!(namespace.as_str()));
        }
        let head = json!({
            "apiVersion": value["apiVersion"],
            "kind": value["kind"],
            "metadata": value["metadata"],
        });
        let owner = Object::of(kind, head).map_err(|_| misshapen())?.marked();
        let object = NewObject::of(kind, value).map_err(|_| misshapen())?;
        Ok((object, owner))
    }
}

fn is_list(kind: &str, document: &yaml::Document) -> bool {
    kind == LIST || (kind.ends_with(LIST) && document.is_list(&["items"]))
}

fn may_hold_secrets(kind: &str, document: &yaml::Document) -> bool {
    kind.is_empty() || resembles_a_secret(kind) || is_list(kind, document)
}

fn resembles_a_secret(kind: &str) -> bool {
    let kind = kind.trim();
    is_secret(kind) || is_secret(kind.strip_suffix(['s', 'S']).unwrap_or(kind))
}

fn misshapen() -> KeelError {
    KeelError::validation(ERROR_BODY).param("path", METADATA)
}

fn unfit(flaw: SecretFlaw) -> KeelError {
    match flaw {
        SecretFlaw::Body => misshapen(),
        SecretFlaw::Unknown { paths } => {
            let paths: Vec<String> = paths
                .iter()
                .take(REASONS_CAP)
                .map(|path| label(path))
                .collect();
            KeelError::validation(ERROR_UNKNOWN).param("path", paths.join(", "))
        }
        SecretFlaw::Type { path, wanted } => KeelError::validation(ERROR_TYPE)
            .param("path", label(&path))
            .param("type", wanted),
        SecretFlaw::Encoding { path } => {
            KeelError::validation(ERROR_BASE64).param("path", label(&path))
        }
    }
}

fn without_the_cluster(document: &mut yaml::Document) -> Vec<&'static str> {
    OF_THE_CLUSTER
        .into_iter()
        .filter(|(path, _)| document.remove(path))
        .map(|(_, shown)| shown)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drafts(text: &str) -> Vec<Draft> {
        read(text).expect("the objects")
    }

    #[test]
    fn namespaces_go_first_and_the_others_keep_their_order() {
        let text = "\
apiVersion: v1
kind: ConfigMap
metadata: { name: one }
---
# nothing here
---
apiVersion: v1
kind: Service
metadata: { name: two }
---
apiVersion: v1
kind: Namespace
metadata: { name: three }
";
        let found: Vec<(Option<String>, usize, usize)> = drafts(text)
            .into_iter()
            .map(|draft| (draft.name, draft.line, draft.end_line))
            .collect();
        let named = |name: &str, line, end_line| (Some(name.to_owned()), line, end_line);
        assert_eq!(
            found,
            [
                named("three", 11, 13),
                named("one", 1, 3),
                named("two", 7, 9)
            ]
        );
    }

    #[test]
    fn a_text_without_objects_and_one_with_too_many_are_refused() {
        let one = "apiVersion: v1\nkind: ConfigMap\nmetadata: { name: a }\n";
        let many = |count: usize| vec![one; count].join("---\n");
        assert_eq!(drafts(&many(OBJECTS_MAX)).len(), OBJECTS_MAX);
        for (text, key) in [
            (many(OBJECTS_MAX + 1), ERROR_MANY),
            ("# only words\n---\n".to_owned(), ERROR_EMPTY),
            (String::new(), ERROR_EMPTY),
        ] {
            let refused = read(&text).err().expect("a refusal");
            assert_eq!((refused.key(), refused.field_path()), (key, Some(TEXT)));
        }
    }

    #[test]
    fn what_the_cluster_writes_itself_is_left_out_and_named() {
        let mut drafts = drafts(
            &json!({
                "apiVersion": "apps/v1", "kind": "Deployment",
                "metadata": {
                    "name": "web", "uid": "u", "resourceVersion": "4", "generation": 2,
                    "creationTimestamp": null, "managedFields": [], "selfLink": "/", "ownerReferences": [],
                    "annotations": { LAST_APPLIED: "{}", "team": "shop" },
                },
                "spec": { "replicas": 1 },
                "status": {},
            })
            .to_string(),
        );
        assert_eq!(drafts[0].left_out, OF_THE_CLUSTER.map(|(_, path)| path));

        let kind = ObjectKind::of(catalog::by_id("deployment").expect("a kind"), "v1");
        let shop = Namespace::parse("shop").expect("a namespace");
        let taken = drafts[0].take(&kind.expect("a kind"), Some(&shop));
        let (object, owner) = taken.expect("an object");
        assert_eq!(owner, None);
        assert_eq!(
            object.value(),
            Some(&json!({
                "apiVersion": "apps/v1", "kind": "Deployment",
                "metadata": { "name": "web", "annotations": { "team": "shop" }, "namespace": "shop" },
                "spec": { "replicas": 1 },
            }))
        );
    }

    #[test]
    fn a_namespace_that_is_not_a_text_is_not_taken_for_a_missing_one() {
        for (namespace, expected) in [
            (json!(null), None),
            (json!(""), None),
            (json!("shop"), Some("shop")),
            (json!(7), Some("")),
            (json!(["shop"]), Some("")),
        ] {
            let text = json!({ "metadata": { "namespace": namespace } }).to_string();
            assert_eq!(drafts(&text)[0].namespace.as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn what_may_be_a_misspelt_secret_stays_sealed_until_the_cluster_knows_its_kind() {
        let one = |api: &str, kind: &str| {
            let spec = json!({ "hostPID": true });
            let text = json!({
                "apiVersion": api, "kind": kind, "metadata": { "name": "one" }, "spec": spec,
            });
            drafts(&text.to_string()).remove(0)
        };
        for (api, kind, is_sealed) in [
            ("v1", "Secret", true),
            ("v1", "Secrets", true),
            ("v1", "sECRET", true),
            ("v1", "Secret ", true),
            ("core/v1", "secrets", true),
            ("example.com/v1", "SecretStore", false),
            ("v1", "ConfigMap", false),
        ] {
            let body = one(api, kind).body;
            assert_eq!(matches!(body, Body::Sealed(_)), is_sealed, "{api} {kind:?}");
        }

        let kind = ObjectKind::new("example.com", "v1", "secrets", "Secrets", true);
        let shop = Namespace::parse("shop").expect("a namespace");
        let mut draft = one("example.com/v1", "Secrets");
        assert!(draft.risks.is_empty());
        let (object, _) = draft.take(&kind, Some(&shop)).expect("an object");
        assert_eq!(
            object.value().map(|own| &own["spec"]),
            Some(&json!({ "hostPID": true }))
        );
        assert_eq!(draft.risks.len(), 1);
    }

    #[test]
    fn a_kind_is_known_to_keel_defined_by_the_cluster_or_has_no_page() {
        for (api, kind, expected) in [
            ("apps/v1", "Deployment", "deployment"),
            ("v1", "Secret", "secret"),
            ("example.com/v1", "Backup", "custom"),
            (
                "autoscaling.k8s.io/v1",
                "VerticalPodAutoscalerCheckpoint",
                "custom",
            ),
            ("keda.sh/v1alpha1", "ScaledObject", "scaled_object"),
            ("keda.sh/v1alpha1", "Secret", "unknown"),
            ("notification.toolkit.fluxcd.io/v1", "Backup", "unknown"),
            ("example.com/v1", "Secret", "unknown"),
            ("example.com/v1", "secret", "unknown"),
            ("v1", "Deployment", "unknown"),
            ("v1", "Binding", "unknown"),
            ("apps/v1", "ControllerRevision", "unknown"),
            ("apiregistration.k8s.io/v1", "APIService", "unknown"),
            ("not a group/v1", "Backup", "unknown"),
        ] {
            let text = json!({ "apiVersion": api, "kind": kind }).to_string();
            let found = match drafts(&text)[0].making() {
                Making::Known(entry) => entry.id,
                Making::Custom => "custom",
                Making::Unknown | Making::Any => "unknown",
            };
            assert_eq!(found, expected, "{api} {kind}");
        }
    }
}
