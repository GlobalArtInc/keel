use std::fmt;

use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::address::{Name, Namespace, Path};
use crate::client::{Call, Client, FIELD_MANAGER, JSON};
use crate::error::Error;
use crate::model::Kind;

pub struct Object {
    kind: Kind,
    namespace: Namespace,
    name: Name,
    value: Value,
    managed: Vec<Managed>,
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
        write!(
            f,
            "Object({} {}/{})",
            self.kind.as_str(),
            self.namespace,
            self.name
        )
    }
}

impl Object {
    pub fn new(mut value: Value) -> Result<Self, Error> {
        let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);
        let kind = text("/kind")
            .and_then(Kind::parse)
            .ok_or_else(|| Error::invalid("kind", "this kind of object is not supported"))?;
        if text("/apiVersion") != Some(kind.api_version().as_str()) {
            return Err(Error::invalid(
                "apiVersion",
                "this version of the kind is not supported",
            ));
        }
        let namespace = Namespace::parse(text("/metadata/namespace").unwrap_or_default())
            .map_err(|_| Error::invalid("metadata.namespace", "the namespace is not valid"))?;
        let name = Name::parse(text("/metadata/name").unwrap_or_default())
            .map_err(|_| Error::invalid("metadata.name", "the name is not valid"))?;
        let managed = value
            .get_mut("metadata")
            .and_then(Value::as_object_mut)
            .and_then(|metadata| metadata.shift_remove("managedFields"))
            .unwrap_or_default();
        let managed: Option<Vec<Managed>> = serde_json::from_value(managed).map_err(|_| {
            Error::invalid("metadata.managedFields", "the managed fields are not valid")
        })?;
        if let Some(object) = value.as_object_mut() {
            object.shift_remove("status");
        }
        Ok(Self {
            kind,
            namespace,
            name,
            value,
            managed: managed.unwrap_or_default(),
        })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn namespace(&self) -> &Namespace {
        &self.namespace
    }

    pub fn name(&self) -> &Name {
        &self.name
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

    fn is(&self, kind: Kind, namespace: &Namespace, name: &Name) -> bool {
        self.kind == kind && self.namespace == *namespace && self.name == *name
    }
}

impl Client {
    pub async fn get(
        &self,
        kind: Kind,
        namespace: &Namespace,
        name: &Name,
    ) -> Result<Object, Error> {
        let path = Path::of(kind.resource(), Some(namespace)).name(name);
        checked(self.wire.read(path).await?, kind, namespace, name)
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
        let path = Path::of(object.kind.resource(), Some(&object.namespace)).name(&object.name);
        self.write(object, Method::PUT, "update", path, dry).await
    }

    async fn add(&self, object: &Object, dry: bool) -> Result<Object, Error> {
        if object.resource_version().is_some() {
            return Err(Error::invalid(
                "metadata.resourceVersion",
                "a new object has no version yet",
            ));
        }
        let path = Path::of(object.kind.resource(), Some(&object.namespace));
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
            object.kind,
            &object.namespace,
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

fn checked(value: Value, kind: Kind, namespace: &Namespace, name: &Name) -> Result<Object, Error> {
    Object::new(value)
        .ok()
        .filter(|object| object.is(kind, namespace, name))
        .ok_or_else(|| Error::broken("the cluster answered with another object"))
}
