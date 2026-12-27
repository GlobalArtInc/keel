use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::address::{ObjectName, Path, Resource, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::pages::{Objects, Placed};
use crate::table::{Head, RawHead};

const DEFINITIONS: Resource =
    Resource::new("apiextensions.k8s.io", "v1", "customresourcedefinitions");
const NAMESPACED: &str = "Namespaced";
const WHOLE: &str = "Cluster";
const WORD_CAP: usize = 63;
const GROUP_CAP: usize = 253;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definitions {
    pub definitions: Vec<Definition>,
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    pub uid: String,
    pub name: String,
    pub object: Option<ObjectName>,
    pub created_at: Option<DateTime<Utc>>,
    pub group: String,
    pub plural: String,
    pub kind: String,
    pub version: String,
    pub namespaced: Option<bool>,
}

#[derive(Deserialize)]
struct RawDefinition {
    metadata: Option<RawHead>,
    spec: Option<RawSpec>,
}

#[derive(Default, Deserialize)]
struct RawSpec {
    group: Option<String>,
    names: Option<RawNames>,
    scope: Option<String>,
    versions: Option<Vec<RawVersion>>,
}

#[derive(Default, Deserialize)]
struct RawNames {
    kind: Option<String>,
    plural: Option<String>,
}

#[derive(Deserialize)]
struct RawVersion {
    name: Option<String>,
    storage: Option<bool>,
}

impl RawDefinition {
    fn read(self) -> Definition {
        let Head {
            uid,
            name,
            object,
            created_at,
            mut room,
            ..
        } = self.metadata.unwrap_or_default().read(false);
        let spec = self.spec.unwrap_or_default();
        let names = spec.names.unwrap_or_default();
        let kept = spec
            .versions
            .into_iter()
            .flatten()
            .find(|version| version.storage == Some(true));
        let mut said = |text: Option<String>, cap: usize| room.text(&text.unwrap_or_default(), cap);
        Definition {
            kind: said(names.kind, WORD_CAP),
            plural: said(names.plural, WORD_CAP),
            group: said(spec.group, GROUP_CAP),
            version: said(kept.and_then(|version| version.name), WORD_CAP),
            namespaced: match spec.scope.as_deref() {
                Some(NAMESPACED) => Some(true),
                Some(WHOLE) => Some(false),
                _ => None,
            },
            uid,
            name,
            object,
            created_at,
        }
    }
}

impl Placed for RawDefinition {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Client {
    pub async fn definitions(&self, most: usize) -> Result<Definitions, Error> {
        let found = self
            .wire
            .capped(
                &Scope::All,
                |_| Path::of(DEFINITIONS, None),
                &mut Objects(RawDefinition::read),
                most,
            )
            .await?;
        Ok(Definitions {
            definitions: found.items,
            cut: found.cut,
        })
    }
}
