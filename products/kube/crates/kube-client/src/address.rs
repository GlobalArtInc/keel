use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;

use reqwest::Url;

use crate::catalog::Entry;
use crate::error::{Asked, Error};

const LABEL_CAP: usize = 63;
const NAME_CAP: usize = 253;
const UID_CAP: usize = 128;
const WATCH: &str = "watch";
const FIELD_SELECTOR: &str = "fieldSelector";
const HIDDEN_CAP: usize = 50;
const SERVER_CAP: usize = 2048;

#[derive(Clone, PartialEq, Eq)]
pub struct Server(Url);

impl Server {
    pub fn parse(text: &str) -> Result<Self, Error> {
        let refused = |text| Err(Error::invalid("server", text));
        let text = text.trim();
        if text.len() > SERVER_CAP {
            return refused("the address is too long");
        }
        let Ok(url) = Url::parse(text) else {
            return refused("the address is not a URL");
        };
        if url.scheme() != "https" || !url.has_host() {
            return refused("the address must start with https://");
        }
        if !url.username().is_empty() || url.password().is_some() {
            return refused("the address must not hold a user or a password");
        }
        if url.query().is_some() || url.fragment().is_some() {
            return refused("the address must not hold a query or a fragment");
        }
        Ok(Self(url))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str().trim_end_matches('/')
    }

    pub fn pinned(self, addresses: Vec<IpAddr>) -> Result<Pinned, Error> {
        if addresses.is_empty() {
            return Err(Error::invalid("server", "the address leads nowhere"));
        }
        let own = self
            .0
            .host_str()
            .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
            .and_then(|host| host.parse::<IpAddr>().ok());
        if own.is_some_and(|own| addresses.iter().any(|address| *address != own)) {
            return Err(Error::invalid("server", "the address leads elsewhere"));
        }
        Ok(Pinned {
            server: self,
            addresses,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pinned {
    pub(crate) server: Server,
    pub(crate) addresses: Vec<IpAddr>,
}

impl Pinned {
    pub fn server(&self) -> &Server {
        &self.server
    }

    pub fn addresses(&self) -> &[IpAddr] {
        &self.addresses
    }
}

impl fmt::Display for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Server({self})")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Namespace(String);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(String);

impl Namespace {
    pub fn parse(text: &str) -> Result<Self, Error> {
        if is_label(text) {
            Ok(Self(text.to_owned()))
        } else {
            Err(Error::invalid(
                "namespace",
                "the namespace is not a valid name",
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Name {
    pub fn parse(text: &str) -> Result<Self, Error> {
        if text.len() <= NAME_CAP && text.split('.').all(is_part) {
            Ok(Self(text.to_owned()))
        } else {
            Err(Error::invalid("name", "the name is not a valid name"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Namespace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectName(String);

impl ObjectName {
    pub fn parse(text: &str) -> Result<Self, Error> {
        let fits = (1..=NAME_CAP).contains(&text.len())
            && !matches!(text, "." | "..")
            && !text
                .chars()
                .any(|sign| matches!(sign, '/' | '%') || sign.is_control());
        if fits {
            Ok(Self(text.to_owned()))
        } else {
            Err(Error::invalid("name", "the name is not a valid name"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&Name> for ObjectName {
    fn from(name: &Name) -> Self {
        Self(name.0.clone())
    }
}

impl From<&ObjectName> for ObjectName {
    fn from(name: &ObjectName) -> Self {
        name.clone()
    }
}

impl fmt::Display for ObjectName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub(crate) fn is_label(text: &str) -> bool {
    text.len() <= LABEL_CAP && is_part(text)
}

fn is_part(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && !text.ends_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    All,
    Named(BTreeSet<Namespace>),
    Except(BTreeSet<Namespace>),
}

impl Scope {
    pub fn covers(&self, namespace: &Namespace) -> bool {
        match self {
            Self::All => true,
            Self::Named(names) => names.contains(namespace),
            Self::Except(names) => !names.contains(namespace),
        }
    }

    pub fn keeps(&self, namespace: Option<&Namespace>) -> bool {
        match self {
            Self::All => true,
            Self::Named(_) | Self::Except(_) => {
                namespace.is_some_and(|namespace| self.covers(namespace))
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::All | Self::Except(_) => false,
            Self::Named(names) => names.is_empty(),
        }
    }

    pub fn common(self, other: Self) -> Self {
        match (self, other) {
            (Self::All, scope) | (scope, Self::All) => scope,
            (Self::Named(one), Self::Named(other)) => {
                Self::Named(one.intersection(&other).cloned().collect())
            }
            (Self::Named(names), Self::Except(hidden))
            | (Self::Except(hidden), Self::Named(names)) => {
                Self::Named(names.difference(&hidden).cloned().collect())
            }
            (Self::Except(mut one), Self::Except(other)) => {
                one.extend(other);
                Self::Except(one)
            }
        }
    }

    pub(crate) fn places(&self) -> Vec<Option<&Namespace>> {
        match self {
            Self::All | Self::Except(_) => vec![None],
            Self::Named(namespaces) => namespaces.iter().map(Some).collect(),
        }
    }

    pub(crate) fn hiding(&self) -> Option<String> {
        match self {
            Self::All | Self::Named(_) => None,
            Self::Except(names) => (1..=HIDDEN_CAP).contains(&names.len()).then(|| {
                let hidden: Vec<String> = names
                    .iter()
                    .map(|name| format!("metadata.namespace!={name}"))
                    .collect();
                hidden.join(",")
            }),
        }
    }
}

type Text = Cow<'static, str>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resource<T = &'static str> {
    pub group: T,
    pub version: T,
    pub plural: T,
}

impl Resource {
    pub(crate) const fn new(
        group: &'static str,
        version: &'static str,
        plural: &'static str,
    ) -> Self {
        Self {
            group,
            version,
            plural,
        }
    }
}

impl From<Resource> for Resource<Text> {
    fn from(resource: Resource) -> Self {
        Self {
            group: Cow::Borrowed(resource.group),
            version: Cow::Borrowed(resource.version),
            plural: Cow::Borrowed(resource.plural),
        }
    }
}

impl From<&ObjectKind> for Resource<Text> {
    fn from(kind: &ObjectKind) -> Self {
        kind.resource.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectKind {
    resource: Resource<Text>,
    kind: Text,
    namespaced: bool,
}

impl ObjectKind {
    pub const fn new(
        group: &'static str,
        version: &'static str,
        plural: &'static str,
        kind: &'static str,
        namespaced: bool,
    ) -> Self {
        Self {
            resource: Resource {
                group: Cow::Borrowed(group),
                version: Cow::Borrowed(version),
                plural: Cow::Borrowed(plural),
            },
            kind: Cow::Borrowed(kind),
            namespaced,
        }
    }

    pub fn parse(
        group: &str,
        version: &str,
        plural: &str,
        kind: &str,
        namespaced: bool,
    ) -> Result<Self, Error> {
        let fits = Name::parse(group).is_ok()
            && is_label(version)
            && is_label(plural)
            && plural != WATCH
            && is_kind(kind);
        if !fits {
            return Err(Error::invalid("kind", "this is not a kind of object"));
        }
        let own = |text: &str| Cow::Owned(text.to_owned());
        Ok(Self {
            resource: Resource {
                group: own(group),
                version: own(version),
                plural: own(plural),
            },
            kind: own(kind),
            namespaced,
        })
    }

    pub fn of(entry: &Entry, version: &str) -> Result<Self, Error> {
        if !is_label(version) {
            return Err(Error::invalid(
                "apiVersion",
                "the version of the kind is not valid",
            ));
        }
        Ok(Self {
            resource: Resource {
                group: Cow::Borrowed(entry.group),
                version: Cow::Owned(version.to_owned()),
                plural: Cow::Borrowed(entry.plural),
            },
            kind: Cow::Borrowed(entry.kind),
            namespaced: entry.namespaced,
        })
    }

    pub fn group(&self) -> &str {
        &self.resource.group
    }

    pub fn version(&self) -> &str {
        &self.resource.version
    }

    pub fn plural(&self) -> &str {
        &self.resource.plural
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn is_namespaced(&self) -> bool {
        self.namespaced
    }

    pub fn is_secret(&self) -> bool {
        self.group().is_empty() && (self.plural() == "secrets" || self.kind() == "Secret")
    }

    pub(crate) fn fits(&self, namespace: Option<&Namespace>) -> Result<(), Error> {
        if namespace.is_some() == self.namespaced {
            Ok(())
        } else {
            Err(Error::invalid(
                "metadata.namespace",
                "the namespace does not fit the kind",
            ))
        }
    }

    pub(crate) fn api_version(&self) -> String {
        if self.group().is_empty() {
            self.version().to_owned()
        } else {
            format!("{}/{}", self.group(), self.version())
        }
    }
}

pub(crate) fn uid(text: Option<String>) -> String {
    text.filter(|text| text.len() <= UID_CAP && text.bytes().all(|byte| byte.is_ascii_graphic()))
        .unwrap_or_default()
}

pub(crate) fn group_of(api_version: &str) -> &str {
    api_version.split_once('/').map_or("", |(group, _)| group)
}

pub(crate) fn is_group(text: &str) -> bool {
    text.is_empty() || Name::parse(text).is_ok()
}

pub(crate) fn is_kind(text: &str) -> bool {
    text.starts_with(|sign: char| sign.is_ascii_alphabetic())
        && is_label(&text.to_ascii_lowercase())
}

pub(crate) struct Path {
    root: &'static str,
    resource: Option<Resource<Text>>,
    namespace: Option<Namespace>,
    name: Option<ObjectName>,
    part: Option<&'static str>,
    query: Vec<(&'static str, String)>,
}

impl Path {
    pub(crate) fn version() -> Self {
        Self::root("version")
    }

    pub(crate) fn core() -> Self {
        Self::root("api")
    }

    pub(crate) fn groups() -> Self {
        Self::root("apis")
    }

    fn root(root: &'static str) -> Self {
        Self {
            root,
            resource: None,
            namespace: None,
            name: None,
            part: None,
            query: Vec::new(),
        }
    }

    pub(crate) fn of(resource: impl Into<Resource<Text>>, namespace: Option<&Namespace>) -> Self {
        Self {
            resource: Some(resource.into()),
            namespace: namespace.cloned(),
            ..Self::version()
        }
    }

    pub(crate) fn name(mut self, name: impl Into<ObjectName>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub(crate) fn part(mut self, part: &'static str) -> Self {
        self.part = Some(part);
        self
    }

    pub(crate) fn query(mut self, key: &'static str, value: impl Into<String>) -> Self {
        self.query.push((key, value.into()));
        self
    }

    pub(crate) fn fields(mut self, fields: &str) -> Self {
        let own = self
            .query
            .iter_mut()
            .find(|(key, _)| *key == FIELD_SELECTOR);
        match own {
            Some((_, chosen)) => {
                chosen.push(',');
                chosen.push_str(fields);
                self
            }
            None => self.query(FIELD_SELECTOR, fields),
        }
    }

    pub(crate) fn asked(&self, verb: &'static str) -> Asked {
        let resource = match &self.resource {
            None => self.root.to_owned(),
            Some(resource) => {
                let part = self.part.map(|part| format!("/{part}")).unwrap_or_default();
                let group = if resource.group.is_empty() {
                    String::new()
                } else {
                    format!(".{}", resource.group)
                };
                format!("{}{part}{group}", resource.plural)
            }
        };
        Asked {
            verb,
            resource,
            namespace: self
                .namespace
                .as_ref()
                .map(|namespace| namespace.as_str().to_owned()),
        }
    }

    pub(crate) fn on(&self, server: &Server) -> Result<Url, Error> {
        let mut url = server.0.clone();
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|()| Error::invalid("server", "the address cannot hold a path"))?;
            segments.pop_if_empty();
            match &self.resource {
                None => {
                    segments.push(self.root);
                }
                Some(resource) => {
                    if resource.group.is_empty() {
                        segments.push("api");
                    } else {
                        segments.push("apis").push(&resource.group);
                    }
                    segments.push(&resource.version);
                    if let Some(namespace) = &self.namespace {
                        segments.push("namespaces").push(namespace.as_str());
                    }
                    segments.push(&resource.plural);
                    if let Some(name) = &self.name {
                        segments.push(name.as_str());
                    }
                    if let Some(part) = self.part {
                        segments.push(part);
                    }
                }
            }
        }
        if !self.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&self.query);
        }
        Ok(url)
    }
}
