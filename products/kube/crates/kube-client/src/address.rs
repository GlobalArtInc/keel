use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;

use reqwest::Url;

use crate::error::{Asked, Error};

const LABEL_CAP: usize = 63;
const NAME_CAP: usize = 253;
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

fn is_label(text: &str) -> bool {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Named(BTreeSet<Namespace>),
}

impl Scope {
    pub(crate) fn places(&self) -> Vec<Option<&Namespace>> {
        match self {
            Self::All => vec![None],
            Self::Named(namespaces) => namespaces.iter().map(Some).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resource {
    pub group: &'static str,
    pub version: &'static str,
    pub plural: &'static str,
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

pub(crate) struct Path {
    plain: Vec<String>,
    resource: Option<Resource>,
    namespace: Option<Namespace>,
    name: Option<Name>,
    part: Option<&'static str>,
    query: Vec<(&'static str, String)>,
}

impl Path {
    pub(crate) fn version() -> Self {
        Self::plain(&["version"])
    }

    pub(crate) fn groups() -> Self {
        Self::plain(&["apis"])
    }

    pub(crate) fn group(group: &str, version: &str) -> Self {
        Self::plain(&["apis", group, version])
    }

    fn plain(steps: &[&str]) -> Self {
        Self {
            plain: steps.iter().map(|step| (*step).to_owned()).collect(),
            resource: None,
            namespace: None,
            name: None,
            part: None,
            query: Vec::new(),
        }
    }

    pub(crate) fn of(resource: Resource, namespace: Option<&Namespace>) -> Self {
        Self {
            resource: Some(resource),
            namespace: namespace.cloned(),
            ..Self::plain(&[])
        }
    }

    pub(crate) fn name(mut self, name: &Name) -> Self {
        self.name = Some(name.clone());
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

    pub(crate) fn asked(&self, verb: &'static str) -> Asked {
        let resource = match self.resource {
            None => self.plain.join("/"),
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
            match self.resource {
                None => {
                    segments.extend(&self.plain);
                }
                Some(resource) => {
                    if resource.group.is_empty() {
                        segments.push("api");
                    } else {
                        segments.push("apis").push(resource.group);
                    }
                    segments.push(resource.version);
                    if let Some(namespace) = &self.namespace {
                        segments.push("namespaces").push(namespace.as_str());
                    }
                    segments.push(resource.plural);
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
