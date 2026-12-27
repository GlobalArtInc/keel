use std::fmt;

use bytes::Bytes;
use reqwest::Method;
use reqwest::header::{HeaderMap, WARNING};
use serde::Deserialize;
use serde_json::Value;

use crate::address::{self, Namespace, ObjectKind, ObjectName, Path};
use crate::client::{Call, Client, JSON, Wire};
use crate::document::Node;
use crate::erased::Erased;
use crate::error::{Error, left_out};
use crate::objects::{place, seat, written};
use crate::ownership::{self, Owner};
use crate::text::clean;
use crate::yaml::Document;

const WARNINGS_CAP: usize = 10;
const WARNING_CAP: usize = 300;
const TOLD_BY_THE_SERVER: &str = "299";
const DATA: &str = "data";
const STRING_DATA: &str = "stringData";
const TYPE: &str = "type";
const IMMUTABLE: &str = "immutable";
const METADATA: &str = "metadata";
const FIELDS: [&str; 7] = [
    "apiVersion",
    "kind",
    METADATA,
    DATA,
    STRING_DATA,
    TYPE,
    IMMUTABLE,
];
const PADS: usize = 2;

static SECRET: ObjectKind = ObjectKind::new("", "v1", "secrets", "Secret", true);

pub struct NewObject {
    kind: ObjectKind,
    namespace: Option<Namespace>,
    name: ObjectName,
    body: Body,
}

enum Body {
    Open(Value),
    Sealed(Bytes),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretFlaw {
    Body,
    Unknown { paths: Vec<String> },
    Type { path: String, wanted: &'static str },
    Encoding { path: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Added {
    api_version: String,
    kind: String,
    metadata: AddedMeta,
}

#[derive(Deserialize)]
struct AddedMeta {
    name: String,
    namespace: Option<String>,
    uid: Option<String>,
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
            body: Body::Open(value),
        })
    }

    pub fn secret(
        mut document: Document,
        namespace: &Namespace,
    ) -> Result<(Self, Option<Owner>), SecretFlaw> {
        let is_secret = document.text(&["apiVersion"]) == Some(SECRET.version())
            && document.text(&["kind"]) == Some(SECRET.kind());
        let name = document
            .text(&[METADATA, "name"])
            .and_then(|name| ObjectName::parse(name).ok())
            .filter(|_| is_secret && !document.holds(&[METADATA, "resourceVersion"]))
            .ok_or(SecretFlaw::Body)?;
        looked_at(&document.root)?;
        let Some(metadata) = document.root.entry_mut(METADATA) else {
            return Err(SecretFlaw::Body);
        };
        let owner = ownership::marked_in(metadata);
        metadata.set("namespace", namespace.as_str());
        let mut body = Erased::default();
        serde_json::to_writer(&mut body, &document.root).map_err(|_| SecretFlaw::Body)?;
        let object = Self {
            kind: SECRET.clone(),
            namespace: Some(namespace.clone()),
            name,
            body: Body::Sealed(body.into_bytes()),
        };
        Ok((object, owner))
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

    pub fn value(&self) -> Option<&Value> {
        match &self.body {
            Body::Open(value) => Some(value),
            Body::Sealed(_) => None,
        }
    }

    fn is_at(&self, answer: &Value) -> bool {
        seat(&self.kind, &self.kind.api_version(), answer)
            .is_ok_and(|(namespace, name)| namespace == self.namespace && name == self.name)
    }

    fn is_added(&self, answer: &Added) -> bool {
        let namespace = answer.metadata.namespace.as_deref();
        answer.api_version == self.kind.api_version()
            && answer.kind == self.kind.kind()
            && answer.metadata.name == self.name.as_str()
            && namespace == self.namespace.as_ref().map(Namespace::as_str)
    }
}

fn looked_at(root: &Node) -> Result<(), SecretFlaw> {
    let Node::Map(fields) = root else {
        return Err(SecretFlaw::Body);
    };
    let unknown = fields.keys().filter(|key| !FIELDS.contains(&key.as_str()));
    let paths: Vec<String> = unknown.cloned().collect();
    if !paths.is_empty() {
        return Err(SecretFlaw::Unknown { paths });
    }
    let is_text = |node: &Node| matches!(node, Node::Null | Node::Text(_));
    let is_flag = |node: &Node| matches!(node, Node::Null | Node::Flag(_));
    for (key, wanted, is_met) in [
        (TYPE, "string", root.entry(TYPE).is_none_or(is_text)),
        (IMMUTABLE, "bool", root.entry(IMMUTABLE).is_none_or(is_flag)),
    ] {
        if !is_met {
            let path = key.to_owned();
            return Err(SecretFlaw::Type { path, wanted });
        }
    }
    values(root.entry(DATA), DATA, is_base64)?;
    values(root.entry(STRING_DATA), STRING_DATA, |_| true)?;
    for part in ["labels", "annotations"] {
        let path = format!("{METADATA}.{part}");
        values(root.at(&[METADATA, part]), &path, |_| true)?;
    }
    Ok(())
}

fn values(part: Option<&Node>, at: &str, is_fit: impl Fn(&str) -> bool) -> Result<(), SecretFlaw> {
    let mistyped = |path: String, wanted| Err(SecretFlaw::Type { path, wanted });
    let fields = match part {
        None | Some(Node::Null) => return Ok(()),
        Some(Node::Map(fields)) => fields,
        Some(_) => return mistyped(at.to_owned(), "object"),
    };
    for (key, value) in fields {
        let path = || format!("{at}.{key}");
        match value.text() {
            None => return mistyped(path(), "string"),
            Some(text) if !is_fit(text) => return Err(SecretFlaw::Encoding { path: path() }),
            Some(_) => {}
        }
    }
    Ok(())
}

fn is_base64(text: &str) -> bool {
    let signs = || text.bytes().filter(|sign| !matches!(sign, b'\r' | b'\n'));
    let bare = signs().take_while(|sign| *sign != b'=').count();
    let pads = signs().count() - bare;
    let is_of_it = |sign: u8| sign.is_ascii_alphanumeric() || matches!(sign, b'+' | b'/');
    (bare + pads).is_multiple_of(4)
        && pads <= PADS
        && signs().take(bare).all(is_of_it)
        && signs().skip(bare).all(|sign| sign == b'=')
}

impl Client {
    pub async fn dry_run_create(&self, object: &NewObject) -> Result<Taken, Error> {
        self.add(object, true).await
    }

    pub async fn create(&self, object: &NewObject) -> Result<Taken, Error> {
        self.add(object, false).await
    }

    async fn add(&self, object: &NewObject, dry: bool) -> Result<Taken, Error> {
        match &object.body {
            Body::Open(value) => self.add_open(object, value, dry).await,
            Body::Sealed(body) => self.add_sealed(object, body, dry).await,
        }
    }

    async fn add_open(&self, object: &NewObject, value: &Value, dry: bool) -> Result<Taken, Error> {
        let path = written(place(&object.kind, object.namespace.as_ref())?, dry);
        let call = Call::new(Method::POST, "create", path).json(JSON, value)?;
        let (headers, body) = self.wire.headed(call).await?;
        let answer: Value = self.wire.decode(&body)?;
        if !object.is_at(&answer) {
            return Err(another());
        }
        let uid = answer.pointer("/metadata/uid").and_then(Value::as_str);
        Ok(Taken {
            uid: address::uid(uid.map(str::to_owned)),
            warnings: warnings(&self.wire, &headers),
        })
    }

    async fn add_sealed(
        &self,
        object: &NewObject,
        body: &Bytes,
        dry: bool,
    ) -> Result<Taken, Error> {
        let path = written(Path::of(&object.kind, object.namespace.as_ref()), dry);
        let call = Call::new(Method::POST, "create", path).sealed(body.clone());
        let (headers, body) = self.wire.headed(call).await?;
        let answer: Added = self.wire.decode(&body)?;
        if !object.is_added(&answer) {
            return Err(another());
        }
        let is_warned = headers.contains_key(WARNING);
        Ok(Taken {
            uid: address::uid(answer.metadata.uid),
            warnings: is_warned.then(|| left_out("")).into_iter().collect(),
        })
    }
}

fn another() -> Error {
    Error::broken("the cluster answered with another object")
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
