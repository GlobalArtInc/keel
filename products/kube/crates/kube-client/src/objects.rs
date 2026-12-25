use std::fmt;

use reqwest::Method;
use serde_json::Value;

use crate::address::{Name, Namespace, Path};
use crate::client::{APPLY_PATCH, Call, Client, MANAGER};
use crate::error::Error;
use crate::model::Kind;

pub struct Object {
    kind: Kind,
    namespace: Namespace,
    name: Name,
    value: Value,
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
        if let Some(metadata) = value.get_mut("metadata").and_then(Value::as_object_mut) {
            metadata.shift_remove("managedFields");
        }
        Ok(Self {
            kind,
            namespace,
            name,
            value,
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

    pub async fn dry_run(&self, object: &Object, force: bool) -> Result<Object, Error> {
        self.write(object, force, true).await
    }

    pub async fn apply(&self, object: &Object, force: bool) -> Result<Object, Error> {
        if object.resource_version().is_none() {
            return Err(Error::invalid(
                "metadata.resourceVersion",
                "the version of the object that was read is missing",
            ));
        }
        self.write(object, force, false).await
    }

    async fn write(&self, object: &Object, force: bool, dry: bool) -> Result<Object, Error> {
        let mut path = Path::of(object.kind.resource(), Some(&object.namespace))
            .name(&object.name)
            .query("fieldManager", MANAGER)
            .query("fieldValidation", "Strict")
            .query("force", force.to_string());
        if dry {
            path = path.query("dryRun", "All");
        }
        let call = Call::new(Method::PATCH, "patch", path).json(APPLY_PATCH, &object.value)?;
        checked(
            self.wire.decode(&self.wire.answer(call).await?)?,
            object.kind,
            &object.namespace,
            &object.name,
        )
    }
}

fn checked(value: Value, kind: Kind, namespace: &Namespace, name: &Name) -> Result<Object, Error> {
    Object::new(value)
        .ok()
        .filter(|object| object.is(kind, namespace, name))
        .ok_or_else(|| Error::broken("the cluster answered with another object"))
}
