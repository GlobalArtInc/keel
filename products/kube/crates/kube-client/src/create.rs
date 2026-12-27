use std::fmt;

use reqwest::Method;
use reqwest::header::{HeaderMap, WARNING};
use serde_json::Value;

use crate::address::{self, Namespace, ObjectKind, ObjectName};
use crate::client::{Call, Client, JSON, Wire};
use crate::error::Error;
use crate::objects::{place, seat, written};
use crate::text::clean;

const WARNINGS_CAP: usize = 10;
const WARNING_CAP: usize = 300;
const TOLD_BY_THE_SERVER: &str = "299";

pub struct NewObject {
    kind: ObjectKind,
    namespace: Option<Namespace>,
    name: ObjectName,
    value: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taken {
    pub uid: String,
    pub warnings: Vec<String>,
}

impl fmt::Debug for NewObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NewObject({} ", self.kind.kind())?;
        if let Some(namespace) = &self.namespace {
            write!(f, "{namespace}/")?;
        }
        write!(f, "{:?})", self.name.as_str())
    }
}

impl NewObject {
    pub fn of(kind: &ObjectKind, value: Value) -> Result<Self, Error> {
        let (namespace, name) = seat(kind, &kind.api_version(), &value)?;
        let is_read = value
            .pointer("/metadata/resourceVersion")
            .is_some_and(|version| !version.is_null() && version.as_str() != Some(""));
        if is_read {
            return Err(Error::invalid(
                "metadata.resourceVersion",
                "a new object has no version yet",
            ));
        }
        Ok(Self {
            kind: kind.clone(),
            namespace,
            name,
            value,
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

    pub fn value(&self) -> &Value {
        &self.value
    }

    fn is_at(&self, answer: &Value) -> bool {
        seat(&self.kind, &self.kind.api_version(), answer)
            .is_ok_and(|(namespace, name)| namespace == self.namespace && name == self.name)
    }
}

impl Client {
    pub async fn dry_run_create(&self, object: &NewObject) -> Result<Taken, Error> {
        self.add(object, true).await
    }

    pub async fn create(&self, object: &NewObject) -> Result<Taken, Error> {
        self.add(object, false).await
    }

    async fn add(&self, object: &NewObject, dry: bool) -> Result<Taken, Error> {
        let path = written(place(&object.kind, object.namespace.as_ref())?, dry);
        let call = Call::new(Method::POST, "create", path).json(JSON, &object.value)?;
        let (headers, body) = self.wire.headed(call).await?;
        let answer: Value = self.wire.decode(&body)?;
        if !object.is_at(&answer) {
            return Err(Error::broken("the cluster answered with another object"));
        }
        let uid = answer.pointer("/metadata/uid").and_then(Value::as_str);
        Ok(Taken {
            uid: address::uid(uid.map(str::to_owned)),
            warnings: warnings(&self.wire, &headers),
        })
    }
}

fn warnings(wire: &Wire, headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(WARNING)
        .iter()
        .flat_map(|header| told(&String::from_utf8_lossy(header.as_bytes())))
        .map(|text| {
            let text = wire.say(&clean(&text, usize::MAX));
            text.chars().take(WARNING_CAP).collect::<String>()
        })
        .filter(|text| !text.is_empty())
        .take(WARNINGS_CAP)
        .collect()
}

fn told(header: &str) -> Vec<String> {
    let mut told = Vec::new();
    let mut rest = header;
    while let Some((code, text, after)) = warning(rest) {
        if code == TOLD_BY_THE_SERVER {
            told.push(text);
        }
        rest = after;
    }
    told
}

fn warning(text: &str) -> Option<(&str, String, &str)> {
    let (code, rest) = text.trim_start_matches([' ', '\t', ',']).split_once(' ')?;
    let (_, rest) = rest.split_once(' ')?;
    let (text, rest) = quoted(rest)?;
    let rest = match rest.strip_prefix(' ').and_then(quoted) {
        Some((_, rest)) => rest,
        None => rest,
    };
    let rest = rest.trim_start_matches([' ', '\t']);
    (rest.is_empty() || rest.starts_with(',')).then_some((code, text, rest))
}

fn quoted(text: &str) -> Option<(String, &str)> {
    let text = text.strip_prefix('"')?;
    let mut said = String::new();
    let mut signs = text.char_indices();
    while let Some((place, sign)) = signs.next() {
        match sign {
            '"' => return Some((said, &text[place + 1..])),
            '\\' => said.push(signs.next()?.1),
            sign => said.push(sign),
        }
    }
    None
}
