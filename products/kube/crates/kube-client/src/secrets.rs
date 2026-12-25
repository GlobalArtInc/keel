use std::collections::BTreeMap;
use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer};
use zeroize::Zeroizing;

use crate::address::{Name, Namespace, Path, Resource, Scope};
use crate::client::Client;
use crate::credential::SecretBytes;
use crate::error::Error;
use crate::model::Meta;

const SECRETS: Resource = Resource::new("", "v1", "secrets");
const HELM_OWNER: &str = "helm";
const HELM_SELECTOR: &str = "owner=helm";
const HELM_TYPE: &str = "helm.sh/release.v1";
const HELM_DATA: &str = "release";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretEntry {
    pub namespace: String,
    pub name: String,
    pub created_at: Option<DateTime<Utc>>,
}

pub struct Secret {
    pub namespace: String,
    pub name: String,
    pub kind: String,
    pub data: BTreeMap<String, SecretBytes>,
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({}/{})", self.namespace, self.name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseEntry {
    pub namespace: String,
    pub name: String,
    pub revision: i32,
    pub status: String,
    pub secret: String,
    pub created_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct Entry {
    metadata: Meta,
}

#[derive(Deserialize)]
struct RawSecret {
    metadata: Meta,
    r#type: Option<String>,
    data: Option<BTreeMap<String, Encoded>>,
}

struct Encoded(Zeroizing<String>);

impl<'de> Deserialize<'de> for Encoded {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|text| Self(Zeroizing::new(text)))
    }
}

impl Client {
    pub async fn secrets(&self, namespace: &Namespace) -> Result<Vec<SecretEntry>, Error> {
        let entries: Vec<Entry> = self
            .wire
            .list_metadata(&Scope::Named([namespace.clone()].into()), |namespace| {
                Path::of(SECRETS, namespace)
            })
            .await?;
        Ok(entries
            .into_iter()
            .map(|entry| SecretEntry {
                namespace: entry.metadata.namespace,
                name: entry.metadata.name,
                created_at: entry.metadata.creation_timestamp,
            })
            .collect())
    }

    pub async fn secret(&self, namespace: &Namespace, name: &Name) -> Result<Secret, Error> {
        let raw = self.raw_secret(namespace, name).await?;
        let data = raw
            .data
            .unwrap_or_default()
            .into_iter()
            .map(|(key, value)| match STANDARD.decode(value.0.as_bytes()) {
                Ok(value) => Ok((key, SecretBytes::from(value))),
                Err(_) => Err(Error::broken("a value of the secret is not base64")),
            })
            .collect::<Result<_, _>>()?;
        Ok(Secret {
            namespace: raw.metadata.namespace,
            name: raw.metadata.name,
            kind: raw.r#type.unwrap_or_default(),
            data,
        })
    }

    pub async fn releases(&self, scope: &Scope) -> Result<Vec<ReleaseEntry>, Error> {
        let entries: Vec<Entry> = self
            .wire
            .list_metadata(scope, |namespace| {
                Path::of(SECRETS, namespace).query("labelSelector", HELM_SELECTOR)
            })
            .await?;
        Ok(entries
            .into_iter()
            .filter_map(|entry| {
                let label = |key: &str| entry.metadata.label(key);
                Some(ReleaseEntry {
                    name: label("name")?.to_owned(),
                    revision: label("version")?.parse().ok()?,
                    status: label("status").unwrap_or_default().to_owned(),
                    namespace: entry.metadata.namespace.clone(),
                    secret: entry.metadata.name.clone(),
                    created_at: entry.metadata.creation_timestamp,
                })
            })
            .collect())
    }

    pub async fn release(
        &self,
        namespace: &Namespace,
        secret: &Name,
    ) -> Result<SecretBytes, Error> {
        let raw = self.raw_secret(namespace, secret).await?;
        if raw.r#type.as_deref() != Some(HELM_TYPE)
            || raw.metadata.label("owner") != Some(HELM_OWNER)
        {
            return Err(Error::NotFound {
                text: "the secret does not hold a Helm release".to_owned(),
            });
        }
        raw.data
            .and_then(|mut data| data.remove(HELM_DATA))
            .map(|release| SecretBytes::from(release.0.as_bytes().to_vec()))
            .ok_or_else(|| Error::broken("the secret of the release is empty"))
    }

    async fn raw_secret(&self, namespace: &Namespace, name: &Name) -> Result<RawSecret, Error> {
        self.wire
            .read(Path::of(SECRETS, Some(namespace)).name(name))
            .await
    }
}
