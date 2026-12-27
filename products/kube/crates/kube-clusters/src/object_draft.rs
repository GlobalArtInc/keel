use std::collections::BTreeSet;
use std::mem;

use keel::prelude::*;
use keel_kube_client::account::CustomKind;
use keel_kube_client::ownership::Owner;
use keel_kube_client::{Namespace, NewObject, Object, ObjectKind, catalog, yaml};

use crate::custom_kinds::is_secret;
use crate::namespace_facts::NAMESPACE;
use crate::object_place::Making;
use crate::object_risks::{self, Risk};
use crate::workload_yaml::{LAST_APPLIED, LAST_APPLIED_SHOWN, TEXT, flawed};

pub(crate) const OBJECTS_MAX: usize = 50;
const ERROR_EMPTY: &str = "kube.object.create.error.empty";
const ERROR_MANY: &str = "kube.object.create.error.many";
const ERROR_BODY: &str = "kube.object.create.error.body";
const ANY_PLURAL: &str = "objects";
const LIST: &str = "List";
const DEFINITION: &str = "definition";
const STATUS: &str = "status";
const OF_THE_CLUSTER: [(&str, &str); 7] = [
    ("uid", "metadata.uid"),
    ("resourceVersion", "metadata.resourceVersion"),
    ("generation", "metadata.generation"),
    ("creationTimestamp", "metadata.creationTimestamp"),
    ("managedFields", "metadata.managedFields"),
    ("selfLink", "metadata.selfLink"),
    ("ownerReferences", "metadata.ownerReferences"),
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
    value: Value,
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
    fn of(document: yaml::Document) -> Self {
        let mut value = document.value;
        let text = |pointer: &str| {
            let text = value.pointer(pointer).and_then(Value::as_str);
            text.filter(|text| !text.is_empty()).map(str::to_owned)
        };
        let misread = || match value.pointer("/metadata/namespace") {
            None | Some(Value::Null | Value::String(_)) => None,
            Some(_) => Some(String::new()),
        };
        let namespace = text("/metadata/namespace").or_else(misread);
        let name = text("/metadata/name");
        let kind = text("/kind").unwrap_or_default();
        let api = text("/apiVersion").unwrap_or_default();
        let (group, version) = api.split_once('/').unwrap_or(("", api.as_str()));
        let left_out = without_the_cluster(&mut value);
        Self {
            line: document.line,
            end_line: document.end_line,
            risks: object_risks::of(group, catalog::by_kind(group, &kind), &value),
            group: group.to_owned(),
            version: version.to_owned(),
            kind,
            namespace,
            name,
            left_out,
            value,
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
        self.kind == LIST || (self.kind.ends_with(LIST) && self.value["items"].is_array())
    }

    pub(crate) fn new_namespace(&self) -> Option<&str> {
        self.name.as_deref().filter(|_| self.is(NAMESPACE))
    }

    pub(crate) fn defines(&self) -> Option<KindName> {
        let text = |pointer: &str| self.value.pointer(pointer)?.as_str().map(str::to_owned);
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
        let misshapen = |_| KeelError::validation(ERROR_BODY).param("path", "metadata");
        let mut value = mem::take(&mut self.value);
        if let (Some(namespace), Some(metadata)) = (
            namespace,
            value.get_mut("metadata").and_then(Value::as_object_mut),
        ) {
            metadata.insert("namespace".to_owned(), json!(namespace.as_str()));
        }
        let head = json!({
            "apiVersion": value["apiVersion"],
            "kind": value["kind"],
            "metadata": value["metadata"],
        });
        let owner = Object::of(kind, head).map_err(misshapen)?.marked();
        let object = NewObject::of(kind, value).map_err(misshapen)?;
        Ok((object, owner))
    }
}

fn without_the_cluster(value: &mut Value) -> Vec<&'static str> {
    let mut left_out = Vec::new();
    let Some(fields) = value.as_object_mut() else {
        return left_out;
    };
    if fields.shift_remove(STATUS).is_some() {
        left_out.push(STATUS);
    }
    let Some(metadata) = fields.get_mut("metadata").and_then(Value::as_object_mut) else {
        return left_out;
    };
    for (key, path) in OF_THE_CLUSTER {
        if metadata.shift_remove(key).is_some() {
            left_out.push(path);
        }
    }
    let annotations = metadata
        .get_mut("annotations")
        .and_then(Value::as_object_mut);
    if annotations.is_some_and(|own| own.shift_remove(LAST_APPLIED).is_some()) {
        left_out.push(LAST_APPLIED_SHOWN);
    }
    left_out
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
        let mut expected = vec![STATUS];
        expected.extend(OF_THE_CLUSTER.map(|(_, path)| path));
        expected.push(LAST_APPLIED_SHOWN);
        assert_eq!(drafts[0].left_out, expected);

        let kind = ObjectKind::of(catalog::by_id("deployment").expect("a kind"), "v1");
        let shop = Namespace::parse("shop").expect("a namespace");
        let taken = drafts[0].take(&kind.expect("a kind"), Some(&shop));
        let (object, owner) = taken.expect("an object");
        assert_eq!(owner, None);
        assert_eq!(
            object.value(),
            &json!({
                "apiVersion": "apps/v1", "kind": "Deployment",
                "metadata": { "name": "web", "annotations": { "team": "shop" }, "namespace": "shop" },
                "spec": { "replicas": 1 },
            })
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
    fn a_kind_is_known_to_keel_defined_by_the_cluster_or_has_no_page() {
        for (api, kind, expected) in [
            ("apps/v1", "Deployment", "deployment"),
            ("v1", "Secret", "secret"),
            ("example.com/v1", "Backup", "custom"),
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
