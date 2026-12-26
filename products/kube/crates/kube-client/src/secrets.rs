use std::collections::BTreeMap;
use std::fmt;

use base64::engine::general_purpose::STANDARD;
use base64::{Engine, decoded_len_estimate};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer};
use zeroize::Zeroizing;

use crate::address::{Name, Namespace, ObjectName, Path, Resource, Scope, uid};
use crate::client::Client;
use crate::credential::SecretBytes;
use crate::error::Error;
use crate::model::{Entry, Texts};
use crate::ownership::{Owner, Parent, RawParent, tracked};

const SECRETS: Resource = Resource::new("", "v1", "secrets");
const KIND: &str = "Secret";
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
    pub uid: String,
    pub kind: String,
    pub immutable: bool,
    pub created_at: Option<DateTime<Utc>>,
    pub labels: BTreeMap<String, String>,
    pub owner: Option<Parent>,
    pub marked: Option<Owner>,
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
struct RawSecret {
    kind: Option<String>,
    metadata: RawMeta,
    r#type: Option<String>,
    immutable: Option<bool>,
    data: Option<BTreeMap<String, Option<Encoded>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMeta {
    name: Option<String>,
    namespace: Option<String>,
    uid: Option<String>,
    labels: Option<Texts>,
    annotations: Option<Marks>,
    creation_timestamp: Option<DateTime<Utc>>,
    owner_references: Option<Vec<RawParent>>,
}

#[derive(Deserialize)]
struct Marks {
    #[serde(rename = "argocd.argoproj.io/tracking-id")]
    tracking: Option<String>,
}

struct Encoded(Zeroizing<String>);

impl Encoded {
    fn decoded(&self) -> Result<SecretBytes, Error> {
        let mut value = Vec::with_capacity(decoded_len_estimate(self.0.len()));
        let read = STANDARD.decode_vec(self.0.as_bytes(), &mut value);
        let value = SecretBytes::from(value);
        read.map(|()| value)
            .map_err(|_| Error::broken("a value of the secret is not base64"))
    }
}

impl RawSecret {
    fn label(&self, key: &str) -> Option<&str> {
        self.metadata.labels.as_ref()?.get(key).map(String::as_str)
    }

    fn read(self, namespace: &Namespace, name: &ObjectName) -> Result<Secret, Error> {
        let meta = self.metadata;
        let (Some(KIND), Some(own_namespace), Some(own_name)) =
            (self.kind.as_deref(), meta.namespace, meta.name)
        else {
            return Err(another());
        };
        if own_namespace != namespace.as_str() || own_name != name.as_str() {
            return Err(another());
        }
        let labels = meta.labels.unwrap_or_default();
        let tracking = meta.annotations.and_then(|marks| marks.tracking);
        let data = self
            .data
            .unwrap_or_default()
            .into_iter()
            .map(|(key, value)| match value {
                Some(value) => Ok((key, value.decoded()?)),
                None => Ok((key, SecretBytes::from(Vec::new()))),
            })
            .collect::<Result<_, Error>>()?;
        Ok(Secret {
            namespace: own_namespace,
            name: own_name,
            uid: uid(meta.uid),
            kind: self.r#type.unwrap_or_default(),
            immutable: self.immutable.unwrap_or_default(),
            created_at: meta.creation_timestamp,
            marked: tracked(&labels, tracking.as_deref()),
            labels,
            owner: Parent::read(meta.owner_references),
            data,
        })
    }
}

fn another() -> Error {
    Error::broken("the cluster answered with another object")
}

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

    pub async fn secret(
        &self,
        namespace: &Namespace,
        name: impl Into<ObjectName>,
    ) -> Result<Secret, Error> {
        let name = name.into();
        self.raw_secret(namespace, &name)
            .await?
            .read(namespace, &name)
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
        let release = self.encoded_release(namespace, secret).await?;
        Ok(SecretBytes::from(release.0.as_bytes().to_vec()))
    }

    pub(crate) async fn packed_release(
        &self,
        namespace: &Namespace,
        secret: &Name,
    ) -> Result<SecretBytes, Error> {
        self.encoded_release(namespace, secret).await?.decoded()
    }

    async fn encoded_release(
        &self,
        namespace: &Namespace,
        secret: &Name,
    ) -> Result<Encoded, Error> {
        let raw = self.raw_secret(namespace, secret).await?;
        if raw.r#type.as_deref() != Some(HELM_TYPE) || raw.label("owner") != Some(HELM_OWNER) {
            return Err(Error::NotFound {
                text: "the secret does not hold a Helm release".to_owned(),
            });
        }
        raw.data
            .and_then(|mut data| data.remove(HELM_DATA)?)
            .ok_or_else(|| Error::broken("the secret of the release is empty"))
    }

    async fn raw_secret(
        &self,
        namespace: &Namespace,
        name: impl Into<ObjectName>,
    ) -> Result<RawSecret, Error> {
        self.wire
            .read(Path::of(SECRETS, Some(namespace)).name(name))
            .await
            .map_err(Error::wordless)
    }
}
