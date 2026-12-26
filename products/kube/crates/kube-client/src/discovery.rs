use std::collections::{BTreeMap, BTreeSet};

use futures::stream::{self, StreamExt};
use reqwest::Method;
use serde::Deserialize;
use tokio::time::{Instant, timeout_at};

use crate::address::{Name, Namespace, Path};
use crate::client::{Call, Client};
use crate::error::Error;

const SUMMARY: &str =
    "application/json;g=apidiscovery.k8s.io;v=v2;as=APIGroupDiscoveryList,application/json";
const SUMMARY_KIND: &str = "APIGroupDiscoveryList";
const GROUPS_KIND: &str = "APIGroupList";
const RESOURCES_KIND: &str = "APIResourceList";
const NAMESPACED: &str = "Namespaced";
const STALE: &str = "Stale";
const KIND_CAP: usize = 63;
const GROUPS_CAP: usize = 1000;
const VERSIONS_CAP: usize = 2000;
const RESOURCES_CAP: usize = 10_000;
const AT_ONCE: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Discovery {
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
    #[serde(alias = "groups")]
    items: Option<Vec<Group>>,
}

#[derive(Deserialize)]
struct Group {
    name: Option<String>,
    metadata: Option<Titled>,
    versions: Option<Vec<Version>>,
}

#[derive(Deserialize)]
struct Titled {
    name: Option<String>,
}

#[derive(Deserialize)]
struct Version {
    #[serde(default)]
    version: String,
    #[serde(default)]
    freshness: String,
    resources: Option<Vec<Summary>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    #[serde(default)]
    resource: String,
    response_kind: Option<ResponseKind>,
    #[serde(default)]
    scope: String,
    verbs: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct ResponseKind {
    kind: Option<String>,
}

#[derive(Deserialize)]
struct Resources {
    #[serde(default)]
    kind: String,
    resources: Option<Vec<Resource>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Resource {
    name: String,
    kind: String,
    namespaced: bool,
    verbs: Option<Vec<String>>,
}

impl Group {
    fn into_versions(self) -> Vec<(String, Version)> {
        let name = self
            .name
            .or_else(|| self.metadata.and_then(|metadata| metadata.name))
            .filter(|name| Name::parse(name).is_ok());
        let Some(name) = name else {
            return Vec::new();
        };
        self.versions
            .unwrap_or_default()
            .into_iter()
            .filter(|version| is_label(&version.version))
            .map(|version| (name.clone(), version))
            .collect()
    }
}

impl From<Summary> for Resource {
    fn from(summary: Summary) -> Self {
        Self {
            name: summary.resource,
            kind: summary
                .response_kind
                .and_then(|response| response.kind)
                .unwrap_or_default(),
            namespaced: summary.scope == NAMESPACED,
            verbs: summary.verbs,
        }
    }
}

impl Resource {
    fn is_readable(&self) -> bool {
        let may = |verb: &str| self.verbs.iter().flatten().any(|known| known == verb);
        is_label(&self.name) && is_kind(&self.kind) && may("get") && may("list")
    }
}

#[derive(Default)]
struct Found {
    seen: usize,
    resources: BTreeMap<(String, String), Served>,
    silent: BTreeSet<String>,
}

impl Found {
    fn take(
        &mut self,
        group: &str,
        version: &str,
        resources: impl ExactSizeIterator<Item = Resource>,
    ) -> Result<(), Error> {
        self.seen += resources.len();
        if self.seen > RESOURCES_CAP {
            return Err(Error::TooLarge);
        }
        for resource in resources.filter(Resource::is_readable) {
            let served = self
                .resources
                .entry((group.to_owned(), resource.name.clone()))
                .or_insert_with(|| Served {
                    group: group.to_owned(),
                    plural: resource.name,
                    kind: resource.kind,
                    versions: Vec::new(),
                    namespaced: resource.namespaced,
                });
            if !served.versions.iter().any(|known| known == version) {
                served.versions.push(version.to_owned());
            }
        }
        Ok(())
    }
}

impl From<Found> for Discovery {
    fn from(found: Found) -> Self {
        Self {
            resources: found.resources.into_values().collect(),
            silent: found.silent.into_iter().collect(),
        }
    }
}

impl Client {
    pub async fn discovery(&self) -> Result<Discovery, Error> {
        let call = Call::new(Method::GET, "get", Path::groups()).accept(SUMMARY);
        let answer: Answer = self.wire.decode(&self.wire.answer(call).await?)?;
        let summed = match answer.kind.as_str() {
            SUMMARY_KIND => true,
            GROUPS_KIND => false,
            _ => return Err(Error::broken("the answer is not the list of the groups")),
        };
        let groups = answer.items.unwrap_or_default();
        if groups.len() > GROUPS_CAP {
            return Err(Error::TooLarge);
        }
        let versions: Vec<(String, Version)> =
            groups.into_iter().flat_map(Group::into_versions).collect();
        if versions.len() > VERSIONS_CAP {
            return Err(Error::TooLarge);
        }
        if !summed {
            return self.each_version(versions).await;
        }
        let mut found = Found::default();
        for (group, version) in versions {
            if version.freshness == STALE {
                found.silent.insert(group.clone());
            }
            let resources = version.resources.unwrap_or_default().into_iter();
            found.take(&group, &version.version, resources.map(Resource::from))?;
        }
        Ok(found.into())
    }

    async fn each_version(&self, versions: Vec<(String, Version)>) -> Result<Discovery, Error> {
        let until = Instant::now() + self.wire.limits.answer;
        let mut bytes = self.wire.limits.list_bytes;
        let mut found = Found::default();
        let mut answers = stream::iter(versions)
            .map(|(group, Version { version, .. })| async move {
                let read = timeout_at(until, self.resources(&group, &version))
                    .await
                    .unwrap_or(Err(Error::Timeout { sent: true }));
                (group, version, read)
            })
            .buffered(AT_ONCE);
        while let Some((group, version, read)) = answers.next().await {
            let Ok((size, resources)) = read else {
                found.silent.insert(group);
                continue;
            };
            bytes = bytes.checked_sub(size).ok_or(Error::TooLarge)?;
            found.take(&group, &version, resources.into_iter())?;
        }
        Ok(found.into())
    }

    async fn resources(&self, group: &str, version: &str) -> Result<(usize, Vec<Resource>), Error> {
        let call = Call::new(Method::GET, "get", Path::group(group, version));
        let body = self.wire.answer(call).await?;
        let answer: Resources = self.wire.decode(&body)?;
        if answer.kind != RESOURCES_KIND {
            return Err(Error::broken("the answer is not the list of the resources"));
        }
        Ok((body.len(), answer.resources.unwrap_or_default()))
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

    #[test]
    fn resources_are_counted_over_all_the_groups() {
        let some = |count: usize| (0..count).map(|_| Resource::default());
        let mut found = Found::default();
        assert_eq!(found.take("a.example", "v1", some(RESOURCES_CAP)), Ok(()));
        assert_eq!(found.take("b.example", "v1", some(0)), Ok(()));
        assert_eq!(found.take("b.example", "v1", some(1)), Err(Error::TooLarge));
        assert_eq!(Discovery::from(found), Discovery::default());
    }
}
