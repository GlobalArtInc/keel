use std::collections::{BTreeMap, BTreeSet};

use reqwest::Method;
use serde::Deserialize;

use crate::address::{Name, Path, is_kind, is_label};
use crate::client::{Call, Client};
use crate::error::Error;

const SUMMARY: &str =
    "application/json;g=apidiscovery.k8s.io;v=v2;as=APIGroupDiscoveryList,application/json";
const SUMMARY_KIND: &str = "APIGroupDiscoveryList";
const GROUPS_KIND: &str = "APIGroupList";
const CORE_KIND: &str = "APIVersions";
const NAMESPACED: &str = "Namespaced";
const STALE: &str = "Stale";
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
    fn read(groups: Vec<Group>, is_own: fn(&str) -> bool) -> Result<Self, Error> {
        let (mut versions, mut entries) = (0, 0);
        let mut resources: BTreeMap<(String, String), Served> = BTreeMap::new();
        let mut silent = BTreeSet::new();
        if groups.len() > GROUPS_CAP {
            return Err(Error::TooLarge);
        }
        for group in groups {
            let name = group.metadata.name;
            if !is_own(&name) {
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
        let is_named = |name: &str| Name::parse(name).is_ok();
        self.summary(Path::groups(), GROUPS_KIND, is_named).await
    }

    pub async fn whole_discovery(&self) -> Result<Discovery, Error> {
        let core = self.summary(Path::core(), CORE_KIND, str::is_empty).await?;
        let Discovery::Known(mut whole) = core else {
            return Ok(Discovery::Unknown);
        };
        let Discovery::Known(groups) = self.discovery().await? else {
            return Ok(Discovery::Unknown);
        };
        whole.resources.extend(groups.resources);
        whole.silent.extend(groups.silent);
        Ok(Discovery::Known(whole))
    }

    async fn summary(
        &self,
        path: Path,
        bare: &str,
        is_own: fn(&str) -> bool,
    ) -> Result<Discovery, Error> {
        let call = Call::new(Method::GET, "get", path).accept(SUMMARY);
        let answer: Answer = self.wire.decode(&self.wire.answer(call).await?)?;
        match (answer.kind.as_str(), answer.items) {
            (kind, _) if kind == bare => Ok(Discovery::Unknown),
            (SUMMARY_KIND, Some(groups)) if !groups.is_empty() => {
                Ok(Discovery::Known(Found::read(groups, is_own)?))
            }
            _ => Err(Error::broken("the answer is not the list of the groups")),
        }
    }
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
        let read = |groups| Found::read(groups, |_| true);
        assert_eq!(read(many(GROUPS_CAP)), whole);
        assert_eq!(read(many(GROUPS_CAP + 1)), long);
        let half = || group(VERSIONS_CAP / 2, 0);
        assert_eq!(read(vec![half(), half()]), whole);
        assert_eq!(read(vec![half(), half(), group(1, 0)]), long);
        let half = || group(1, RESOURCES_CAP / 2);
        assert_eq!(read(vec![half(), half()]), whole);
        assert_eq!(read(vec![half(), half(), group(1, 1)]), long);
    }
}
