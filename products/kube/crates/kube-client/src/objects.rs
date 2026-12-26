use std::fmt;

use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::address::{Name, Namespace, ObjectKind, ObjectName, Path};
use crate::client::{Call, Client, FIELD_MANAGER, JSON};
use crate::error::Error;
use crate::model::{Kind, Texts};
use crate::ownership::{self, Owner, Parent, RawParent};

pub struct Object {
    kind: ObjectKind,
    namespace: Option<Namespace>,
    name: ObjectName,
    value: Value,
    status: Option<Value>,
    managed: Vec<Managed>,
}

impl From<Kind> for ObjectKind {
    fn from(kind: Kind) -> Self {
        let resource = kind.resource();
        Self::new(
            resource.group,
            resource.version,
            resource.plural,
            kind.as_str(),
            true,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manager {
    pub name: String,
    pub subresource: Option<String>,
    pub at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct Managed {
    manager: Option<String>,
    subresource: Option<String>,
    time: Option<DateTime<Utc>>,
    #[serde(rename = "fieldsV1")]
    fields: Option<Value>,
}

impl fmt::Debug for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Object({} ", self.kind.kind())?;
        if let Some(namespace) = &self.namespace {
            write!(f, "{namespace}/")?;
        }
        write!(f, "{:?})", self.name.as_str())
    }
}

impl Object {
    pub fn new(value: Value) -> Result<Self, Error> {
        let kind = value
            .get("kind")
            .and_then(Value::as_str)
            .and_then(Kind::parse)
            .ok_or_else(|| Error::invalid("kind", "this kind of object is not supported"))?;
        let object = Self::read(kind.into(), &kind.api_version(), value)?;
        Name::parse(object.name.as_str())
            .map_err(|_| Error::invalid("metadata.name", "the name is not valid"))?;
        Ok(object)
    }

    pub fn of(kind: &ObjectKind, value: Value) -> Result<Self, Error> {
        Self::read(kind.clone(), &kind.api_version(), value)
    }

    fn read(kind: ObjectKind, api_version: &str, mut value: Value) -> Result<Self, Error> {
        let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);
        if kind.is_secret() || text("/kind") != Some(kind.kind()) {
            return Err(Error::invalid(
                "kind",
                "this kind of object is not supported",
            ));
        }
        if text("/apiVersion") != Some(api_version) {
            return Err(Error::invalid(
                "apiVersion",
                "this version of the kind is not supported",
            ));
        }
        let namespace = text("/metadata/namespace")
            .filter(|namespace| !namespace.is_empty())
            .map(Namespace::parse)
            .transpose()
            .ok()
            .filter(|namespace| namespace.is_some() == kind.is_namespaced())
            .ok_or_else(|| Error::invalid("metadata.namespace", "the namespace is not valid"))?;
        let name = ObjectName::parse(text("/metadata/name").unwrap_or_default())
            .map_err(|_| Error::invalid("metadata.name", "the name is not valid"))?;
        let managed = value
            .get_mut("metadata")
            .and_then(Value::as_object_mut)
            .and_then(|metadata| metadata.shift_remove("managedFields"))
            .unwrap_or_default();
        let managed: Option<Vec<Managed>> = serde_json::from_value(managed).map_err(|_| {
            Error::invalid("metadata.managedFields", "the managed fields are not valid")
        })?;
        let status = value
            .as_object_mut()
            .and_then(|object| object.shift_remove("status"));
        Ok(Self {
            kind,
            namespace,
            name,
            value,
            status,
            managed: managed.unwrap_or_default(),
        })
    }

    pub fn kind(&self) -> &ObjectKind {
        &self.kind
    }

    pub fn namespace(&self) -> Option<&Namespace> {
        self.namespace.as_ref()
    }

    pub fn name(&self) -> &ObjectName {
        &self.name
    }

    pub fn uid(&self) -> Option<&str> {
        self.value
            .pointer("/metadata/uid")
            .and_then(Value::as_str)
            .filter(|uid| !uid.is_empty())
    }

    pub fn status(&self) -> Option<&Value> {
        self.status.as_ref()
    }

    pub fn value(&self) -> &Value {
        &self.value
    }

    pub fn into_value(self) -> Value {
        self.value
    }

    pub fn resource_version(&self) -> Option<&str> {
        self.value
            .pointer("/metadata/resourceVersion")
            .and_then(Value::as_str)
            .filter(|version| !version.is_empty())
    }

    pub fn owner(&self) -> Result<Option<Parent>, Error> {
        let raw = &self.value["metadata"]["ownerReferences"];
        let raw = Option::<Vec<RawParent>>::deserialize(raw)
            .map_err(|_| Error::broken("the owners of the object cannot be read"))?;
        Ok(Parent::read(raw))
    }

    pub fn marked(&self) -> Option<Owner> {
        ownership::marked(&self.texts("labels"), &self.texts("annotations"))
    }

    fn texts(&self, part: &str) -> Texts {
        self.value["metadata"][part]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
            .collect()
    }
}

impl Client {
    pub async fn get(
        &self,
        kind: Kind,
        namespace: &Namespace,
        name: &Name,
    ) -> Result<Object, Error> {
        self.object(&kind.into(), Some(namespace), &name.into())
            .await
    }

    pub async fn object(
        &self,
        kind: &ObjectKind,
        namespace: Option<&Namespace>,
        name: &ObjectName,
    ) -> Result<Object, Error> {
        let path = place(kind, namespace)?.name(name);
        checked(self.wire.read(path).await?, kind, namespace, name)
    }

    pub async fn delete(
        &self,
        kind: &ObjectKind,
        namespace: Option<&Namespace>,
        name: &ObjectName,
        uid: &str,
    ) -> Result<(), Error> {
        let path = place(kind, namespace)?.name(name);
        if uid.is_empty() {
            return Err(Error::invalid("uid", "the object to delete is not named"));
        }
        let options = json!({
            "apiVersion": "v1",
            "kind": "DeleteOptions",
            "propagationPolicy": "Background",
            "preconditions": { "uid": uid },
        });
        self.wire
            .change(Call::new(Method::DELETE, "delete", path).json(JSON, &options)?)
            .await
    }

    pub async fn dry_run(&self, object: &Object) -> Result<Object, Error> {
        self.replace(object, true).await
    }

    pub async fn apply(&self, object: &Object) -> Result<Object, Error> {
        self.replace(object, false).await
    }

    pub async fn dry_run_create(&self, object: &Object) -> Result<Object, Error> {
        self.add(object, true).await
    }

    pub async fn create(&self, object: &Object) -> Result<Object, Error> {
        self.add(object, false).await
    }

    async fn replace(&self, object: &Object, dry: bool) -> Result<Object, Error> {
        if object.resource_version().is_none() {
            return Err(Error::invalid(
                "metadata.resourceVersion",
                "the version of the object that was read is missing",
            ));
        }
        let path = place(&object.kind, object.namespace.as_ref())?.name(&object.name);
        self.write(object, Method::PUT, "update", path, dry).await
    }

    async fn add(&self, object: &Object, dry: bool) -> Result<Object, Error> {
        if object.resource_version().is_some() {
            return Err(Error::invalid(
                "metadata.resourceVersion",
                "a new object has no version yet",
            ));
        }
        let path = place(&object.kind, object.namespace.as_ref())?;
        self.write(object, Method::POST, "create", path, dry).await
    }

    async fn write(
        &self,
        object: &Object,
        method: Method,
        verb: &'static str,
        path: Path,
        dry: bool,
    ) -> Result<Object, Error> {
        let mut path = path
            .query("fieldManager", FIELD_MANAGER)
            .query("fieldValidation", "Strict");
        if dry {
            path = path.query("dryRun", "All");
        }
        let call = Call::new(method, verb, path).json(JSON, &object.value)?;
        checked(
            self.wire.decode(&self.wire.answer(call).await?)?,
            &object.kind,
            object.namespace.as_ref(),
            &object.name,
        )
    }
}

pub fn owners(object: &Object, path: &str) -> Vec<Manager> {
    let path = path.strip_prefix('/').unwrap_or(path);
    let steps: Vec<String> = if path.is_empty() {
        Vec::new()
    } else {
        path.split('/')
            .map(|step| step.replace("~1", "/").replace("~0", "~"))
            .collect()
    };
    object
        .managed
        .iter()
        .filter(|managed| {
            managed
                .fields
                .as_ref()
                .is_some_and(|fields| reaches(fields, Some(&object.value), &steps))
        })
        .map(|managed| Manager {
            name: managed.manager.clone().unwrap_or_default(),
            subresource: managed.subresource.clone().filter(|name| !name.is_empty()),
            at: managed.time,
        })
        .collect()
}

fn reaches(fields: &Value, value: Option<&Value>, steps: &[String]) -> bool {
    let Some((step, rest)) = steps.split_first() else {
        return true;
    };
    let Some(fields) = fields.as_object() else {
        return false;
    };
    if fields.is_empty() {
        return true;
    }
    let Some(Value::Array(items)) = value else {
        return fields
            .get(&format!("f:{step}"))
            .is_some_and(|fields| reaches(fields, value.and_then(|value| value.get(step)), rest));
    };
    let Some((index, item)) = step
        .parse()
        .ok()
        .and_then(|index: usize| Some((index, items.get(index)?)))
    else {
        return false;
    };
    fields
        .iter()
        .any(|(mark, fields)| is_item(mark, index, item) && reaches(fields, Some(item), rest))
}

fn is_item(mark: &str, index: usize, item: &Value) -> bool {
    match mark.split_once(':') {
        Some(("k", keys)) => serde_json::from_str::<Map<String, Value>>(keys).is_ok_and(|keys| {
            keys.iter()
                .all(|(key, value)| item.get(key).is_none_or(|found| found == value))
        }),
        Some(("v", value)) => {
            serde_json::from_str::<Value>(value).is_ok_and(|value| value == *item)
        }
        Some(("i", place)) => place.parse() == Ok(index),
        _ => false,
    }
}

fn place(kind: &ObjectKind, namespace: Option<&Namespace>) -> Result<Path, Error> {
    if kind.is_secret() {
        return Err(Error::invalid(
            "kind",
            "this kind of object is not supported",
        ));
    }
    kind.fits(namespace)?;
    Ok(Path::of(kind, namespace))
}

fn checked(
    value: Value,
    kind: &ObjectKind,
    namespace: Option<&Namespace>,
    name: &ObjectName,
) -> Result<Object, Error> {
    Object::of(kind, value)
        .ok()
        .filter(|object| object.namespace.as_ref() == namespace && object.name == *name)
        .ok_or_else(|| Error::broken("the cluster answered with another object"))
}
