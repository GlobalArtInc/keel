use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::address::{Name, Namespace, Path, Resource, Scope};
use crate::client::{Call, Client, FIELD_MANAGER, STRATEGIC_PATCH};
use crate::error::Error;
use crate::model::{Kind, Meta, Template};
use crate::pages::Placed;

pub(crate) const REPLICA_SETS: Resource = Resource::new("apps", "v1", "replicasets");
const CONTROLLER_REVISIONS: Resource = Resource::new("apps", "v1", "controllerrevisions");
pub(crate) const NUMBER: &str = "deployment.kubernetes.io/revision";
const TEMPLATE_HASH: &str = "pod-template-hash";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub number: i64,
    pub name: String,
    pub images: Vec<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub current: bool,
}

#[derive(Deserialize)]
struct Kept {
    metadata: Meta,
    revision: Option<i64>,
    spec: Option<Holder>,
    data: Option<Data>,
}

#[derive(Deserialize)]
struct Data {
    spec: Option<Holder>,
}

#[derive(Deserialize)]
struct Holder {
    template: Option<Map<String, Value>>,
}

struct Version {
    revision: Revision,
    template: Map<String, Value>,
}

impl Client {
    pub async fn history(
        &self,
        kind: Kind,
        namespace: &Namespace,
        name: &Name,
    ) -> Result<Vec<Revision>, Error> {
        let (_, versions) = self.versions(kind, namespace, name).await?;
        Ok(versions
            .into_iter()
            .map(|version| version.revision)
            .collect())
    }

    pub async fn rollback(
        &self,
        kind: Kind,
        namespace: &Namespace,
        name: &Name,
        number: i64,
    ) -> Result<(), Error> {
        let (uid, versions) = self
            .versions(kind, namespace, name)
            .await
            .map_err(Error::unsent)?;
        let kept = versions
            .into_iter()
            .find(|version| version.revision.number == number)
            .ok_or_else(|| Error::NotFound {
                text: format!("the workload keeps no version {number}"),
            });
        let mut template = kept.map_err(Error::unsent)?.template;
        template.insert("$patch".to_owned(), json!("replace"));
        let patch = json!({ "metadata": { "uid": uid }, "spec": { "template": template } });
        let path = Path::of(kind.resource(), Some(namespace))
            .name(name)
            .query("fieldManager", FIELD_MANAGER);
        self.wire
            .change(Call::new(Method::PATCH, "patch", path).json(STRATEGIC_PATCH, &patch)?)
            .await
    }

    async fn versions(
        &self,
        kind: Kind,
        namespace: &Namespace,
        name: &Name,
    ) -> Result<(String, Vec<Version>), Error> {
        let resource = match kind {
            Kind::Deployment => REPLICA_SETS,
            Kind::StatefulSet | Kind::DaemonSet => CONTROLLER_REVISIONS,
            Kind::Job | Kind::CronJob => {
                return Err(Error::invalid("kind", "this kind keeps no versions"));
            }
        };
        let workload = self.workload(kind, namespace, name).await?;
        let selector = workload.selector.ok_or_else(|| {
            Error::broken("the workload does not say which versions belong to it")
        })?;
        let kept: Vec<Kept> = self
            .wire
            .list(&Scope::Named([namespace.clone()].into()), |namespace| {
                Path::of(resource, namespace).query("labelSelector", selector.as_str())
            })
            .await?;
        let mut versions: Vec<Version> = kept
            .into_iter()
            .filter(|kept| kept.metadata.controlled_by(&workload.uid))
            .filter_map(Kept::read)
            .collect();
        versions.sort_by_key(|version| std::cmp::Reverse(version.revision.number));
        if let Some(latest) = versions.first_mut() {
            latest.revision.current = true;
        }
        Ok((workload.uid, versions))
    }
}

impl Placed for Kept {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Kept {
    fn read(self) -> Option<Version> {
        let number = match self.revision {
            Some(number) => number,
            None => self.metadata.annotation(NUMBER)?.parse().ok()?,
        };
        let holder = self.spec.or_else(|| self.data?.spec)?;
        let mut template = holder.template?;
        template.remove("$patch");
        if let Some(labels) = template
            .get_mut("metadata")
            .and_then(|metadata| metadata.get_mut("labels"))
            .and_then(Value::as_object_mut)
        {
            labels.remove(TEMPLATE_HASH);
        }
        let images = Template::deserialize(&Value::Object(template.clone()))
            .map(Template::images)
            .unwrap_or_default();
        Some(Version {
            revision: Revision {
                number,
                name: self.metadata.name,
                images,
                created_at: self.metadata.creation_timestamp,
                current: false,
            },
            template,
        })
    }
}
