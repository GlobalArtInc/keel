use std::collections::{BTreeMap, BTreeSet};

use reqwest::Method;
use serde::Deserialize;

use crate::address::{Name, Namespace, Path};
use crate::client::{Call, Client};
use crate::error::Error;

const SUMMARY: &str =
    "application/json;g=apidiscovery.k8s.io;v=v2;as=APIGroupDiscoveryList,application/json";
const SUMMARY_KIND: &str = "APIGroupDiscoveryList";
const GROUPS_KIND: &str = "APIGroupList";
const NAMESPACED: &str = "Namespaced";
const STALE: &str = "Stale";
const KIND_CAP: usize = 63;
const GROUPS_CAP: usize = 1000;
const VERSIONS_CAP: usize = 2000;
const RESOURCES_CAP: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Discovery {
    Unknown,
    Known(Found),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub resources: Vec<Served>,
    pub silent: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Served {
    pub group: String,
    pub plural: String,
    pub kind: String,
    pub versions: Vec<String>,
    pub namespaced: bool,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    kind: String,
    items: Option<Vec<Group>>,
}

#[derive(Default, Deserialize)]
struct Group {
    #[serde(default)]
    metadata: Titled,
    versions: Option<Vec<Version>>,
}

#[derive(Default, Deserialize)]
struct Titled {
    #[serde(default)]
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Version {
    version: String,
    freshness: String,
    resources: Option<Vec<Resource>>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Resource {
    resource: String,
    response_kind: Option<ResponseKind>,
    scope: String,
    verbs: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ResponseKind {
    kind: String,
}

impl Resource {
    fn read(&self, group: &str) -> Option<Served> {
        let may = |verb: &str| self.verbs.iter().flatten().any(|known| known == verb);
        let kind = self.response_kind.as_ref()?.kind.as_str();
        let readable = is_label(&self.resource) && is_kind(kind) && may("get") && may("list");
        readable.then(|| Served {
            group: group.to_owned(),
            kind: kind.to_owned(),
            versions: Vec::new(),
            namespaced: self.scope == NAMESPACED,
            plural: self.resource.clone(),
        })
    }
}

impl Found {
    fn read(groups: Vec<Group>) -> Result<Self, Error> {
        let (mut versions, mut entries) = (0, 0);
        let mut resources: BTreeMap<(String, String), Served> = BTreeMap::new();
        let mut silent = BTreeSet::new();
        if groups.len() > GROUPS_CAP {
            return Err(Error::TooLarge);
        }
        for group in groups {
            let name = group.metadata.name;
            if Name::parse(&name).is_err() {
                continue;
            }
            for part in group.versions.unwrap_or_default() {
                let listed = part.resources.unwrap_or_default();
                versions += 1;
                entries += listed.len();
                if versions > VERSIONS_CAP || entries > RESOURCES_CAP {
                    return Err(Error::TooLarge);
                }
                if part.freshness == STALE {
                    silent.insert(name.clone());
                }
                if !is_label(&part.version) {
                    continue;
                }
                for served in listed.iter().filter_map(|entry| entry.read(&name)) {
                    let place = (served.group.clone(), served.plural.clone());
                    let served = resources.entry(place).or_insert(served);
                    if !served.versions.contains(&part.version) {
                        served.versions.push(part.version.clone());
                    }
                }
            }
        }
        Ok(Self {
            resources: resources.into_values().collect(),
            silent: silent.into_iter().collect(),
        })
    }
}

impl Client {
    pub async fn discovery(&self) -> Result<Discovery, Error> {
        let call = Call::new(Method::GET, "get", Path::groups()).accept(SUMMARY);
        let answer: Answer = self.wire.decode(&self.wire.answer(call).await?)?;
        match (answer.kind.as_str(), answer.items) {
            (GROUPS_KIND, _) => Ok(Discovery::Unknown),
            (SUMMARY_KIND, Some(groups)) if !groups.is_empty() => {
                Ok(Discovery::Known(Found::read(groups)?))
            }
            _ => Err(Error::broken("the answer is not the list of the groups")),
        }
    }
}

pub(crate) fn is_label(text: &str) -> bool {
    Namespace::parse(text).is_ok()
}

fn is_kind(text: &str) -> bool {
    text.len() <= KIND_CAP
        && text.starts_with(|sign: char| sign.is_ascii_alphabetic())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(versions: usize, resources: usize) -> Group {
        let part = || Version {
            version: "v1".to_owned(),
            resources: Some((0..resources).map(|_| Resource::default()).collect()),
            ..Version::default()
        };
        Group {
            metadata: Titled {
                name: "example.com".to_owned(),
            },
            versions: Some((0..versions).map(|_| part()).collect()),
        }
    }

    #[test]
    fn a_list_that_is_too_long_is_an_error_and_never_a_shorter_list() {
        let many = |count: usize| (0..count).map(|_| Group::default()).collect();
        let (whole, long) = (Ok(Found::default()), Err(Error::TooLarge));
        assert_eq!(Found::read(many(GROUPS_CAP)), whole);
        assert_eq!(Found::read(many(GROUPS_CAP + 1)), long);
        let half = || group(VERSIONS_CAP / 2, 0);
        assert_eq!(Found::read(vec![half(), half()]), whole);
        assert_eq!(Found::read(vec![half(), half(), group(1, 0)]), long);
        let half = || group(1, RESOURCES_CAP / 2);
        assert_eq!(Found::read(vec![half(), half()]), whole);
        assert_eq!(Found::read(vec![half(), half(), group(1, 1)]), long);
    }
}
