use chrono::{SecondsFormat, Utc};
use reqwest::Method;
use serde_json::json;

use crate::address::{Name, Namespace, ObjectKind, ObjectName, Path, Resource, Scope};
use crate::client::{Call, Client, FIELD_MANAGER, MERGE_PATCH, Opened, STRATEGIC_PATCH};
use crate::error::Error;
use crate::history::{NUMBER, REPLICA_SETS};
use crate::model::{
    Entry, Event, Kind, Meta, Named, NamespaceEntry, Node, Pod, RawEvent, RawNode, RawPod,
    RawWorkload, RunningPods, Subject, Workload,
};
use crate::objects::Object;
use crate::ownership::{POD_TEMPLATE_HASH, Parent, PodOwners, RawRun, RunOwners};
use crate::table::{Cell, Pick, Row, TableQuery};

pub(crate) const PODS: Resource = Resource::new("", "v1", "pods");
pub(crate) const POD: ObjectKind = ObjectKind::new("", "v1", "pods", "Pod", true);
const NAMESPACES: Resource = Resource::new("", "v1", "namespaces");
pub(crate) const NODES: Resource = Resource::new("", "v1", "nodes");
pub(crate) const EVENTS: Resource = Resource::new("", "v1", "events");
const HOME: &str = "default";
const RUNNING: &str = "status.phase=Running";
const NODE: &str = "Node";
const RESTARTED: &str = "kubectl.kubernetes.io/restartedAt";
const REVISION_LABEL: &str = "controller-revision-hash";
const GENERATION_LABEL: &str = "pod-template-generation";
const RUNS_SHOWN: usize = 20;

struct Newest<'w> {
    kind: Kind,
    revision: Option<&'w str>,
    replica_set: Option<String>,
}

struct Runs {
    selector: String,
    uids: Vec<String>,
}

pub(crate) fn quoted(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len());
    for sign in text.chars() {
        if matches!(sign, '\\' | ',' | '=') {
            quoted.push('\\');
        }
        quoted.push(sign);
    }
    quoted
}

fn newest_first(raw: Vec<RawEvent>) -> Vec<Event> {
    let mut events: Vec<Event> = raw.into_iter().map(Event::from).collect();
    events.sort_by_key(|event| std::cmp::Reverse(event.last_at));
    events
}

impl Newest<'_> {
    fn made(&self, pod: &Meta) -> bool {
        let marked = |label: &str| self.revision.is_some() && pod.label(label) == self.revision;
        match self.kind {
            Kind::Deployment => self
                .replica_set
                .as_deref()
                .is_some_and(|set| pod.controlled_by(set)),
            Kind::StatefulSet => marked(REVISION_LABEL),
            Kind::DaemonSet => marked(GENERATION_LABEL),
            Kind::Job | Kind::CronJob => true,
        }
    }
}

impl Client {
    pub async fn namespaces(&self) -> Result<Vec<NamespaceEntry>, Error> {
        let raw: Vec<Named> = self
            .wire
            .list(&Scope::All, |_| Path::of(NAMESPACES, None))
            .await?;
        Ok(raw.into_iter().map(NamespaceEntry::from).collect())
    }

    pub async fn nodes(&self) -> Result<Vec<Node>, Error> {
        let raw: Vec<RawNode> = self
            .wire
            .list(&Scope::All, |_| Path::of(NODES, None))
            .await?;
        Ok(raw.into_iter().map(Node::from).collect())
    }

    pub async fn running_pods(&self) -> Result<RunningPods, Error> {
        let query = TableQuery {
            rows: self.wire.limits.list_items,
            labels: &[],
        };
        let table = self
            .chosen(&POD, &Scope::All, query, Pick::Fields(RUNNING))
            .await?;
        if table.cut {
            return Err(Error::TooLarge);
        }
        if !table.rows.is_empty() && !table.columns.iter().any(|column| column.name == NODE) {
            return Err(Error::broken("the table of the pods names no nodes"));
        }
        let mut found = RunningPods::default();
        for row in &table.rows {
            found.total += 1;
            if let Some(namespace) = &row.namespace {
                *found.by_namespace.entry(namespace.clone()).or_default() += 1;
            }
            if let Some(Cell::Text(node)) = table.cell(row, NODE) {
                *found.by_node.entry(node.clone()).or_default() += 1;
            }
        }
        Ok(found)
    }

    pub async fn workloads(&self, kind: Kind, scope: &Scope) -> Result<Vec<Workload>, Error> {
        let raw: Vec<RawWorkload> = self
            .wire
            .list(scope, |namespace| Path::of(kind.resource(), namespace))
            .await?;
        Ok(raw.into_iter().map(|raw| raw.read(kind)).collect())
    }

    pub async fn workload(
        &self,
        kind: Kind,
        namespace: &Namespace,
        name: &Name,
    ) -> Result<Workload, Error> {
        let raw: RawWorkload = self
            .wire
            .read(Path::of(kind.resource(), Some(namespace)).name(name))
            .await?;
        Ok(raw.read(kind))
    }

    pub async fn pods(
        &self,
        kind: Kind,
        namespace: &Namespace,
        name: &Name,
    ) -> Result<Vec<Pod>, Error> {
        let workload = self.workload(kind, namespace, name).await?;
        let scope = Scope::Named([namespace.clone()].into());
        let Runs { selector, uids } = if kind == Kind::CronJob {
            match self.runs(&workload, &scope).await? {
                Some(runs) => runs,
                None => return Ok(Vec::new()),
            }
        } else {
            Runs {
                selector: workload.selector.clone().ok_or_else(|| {
                    Error::broken("the workload does not say which pods belong to it")
                })?,
                uids: vec![workload.uid.clone()],
            }
        };
        let raw: Vec<RawPod> = self
            .wire
            .list(&scope, |namespace| {
                Path::of(PODS, namespace).query("labelSelector", selector.as_str())
            })
            .await?;
        let (replica_set, owners) = if kind == Kind::Deployment {
            let sets = self.sets(&workload, &scope, &selector).await?;
            let newest = sets
                .iter()
                .find(|set| {
                    workload.revision.is_some()
                        && set.annotation(NUMBER) == workload.revision.as_deref()
                })
                .map(|set| set.uid.clone());
            (newest, sets.into_iter().map(|set| set.uid).collect())
        } else {
            (None, uids)
        };
        let newest = Newest {
            kind,
            revision: workload.revision.as_deref(),
            replica_set,
        };
        Ok(raw
            .into_iter()
            .filter(|raw| owners.iter().any(|owner| raw.metadata.controlled_by(owner)))
            .map(|raw| {
                let current = newest.made(&raw.metadata);
                raw.read(current, |text| self.wire.say(text))
            })
            .collect())
    }

    async fn sets(
        &self,
        workload: &Workload,
        scope: &Scope,
        selector: &str,
    ) -> Result<Vec<Meta>, Error> {
        let kept = self
            .wire
            .list_metadata::<Entry>(scope, |namespace| {
                Path::of(REPLICA_SETS, namespace).query("labelSelector", selector)
            })
            .await?;
        Ok(kept
            .into_iter()
            .map(|kept| kept.metadata)
            .filter(|kept| kept.controlled_by(&workload.uid))
            .collect())
    }

    async fn runs(&self, workload: &Workload, scope: &Scope) -> Result<Option<Runs>, Error> {
        let mut jobs: Vec<RawWorkload> = self
            .wire
            .list(scope, |namespace| Path::of(Kind::Job.resource(), namespace))
            .await?;
        jobs.retain(|job| job.metadata.controlled_by(&workload.uid));
        jobs.sort_by_key(|job| std::cmp::Reverse(job.metadata.creation_timestamp));
        jobs.truncate(RUNS_SHOWN);
        let names = jobs
            .iter()
            .map(|job| Name::parse(&job.metadata.name))
            .collect::<Result<Vec<_>, _>>()?;
        let names: Vec<&str> = names.iter().map(Name::as_str).collect();
        Ok((!names.is_empty()).then(|| Runs {
            selector: format!("job-name in ({})", names.join(",")),
            uids: jobs.iter().map(|job| job.metadata.uid.clone()).collect(),
        }))
    }

    pub async fn events(
        &self,
        namespace: &Namespace,
        subject: &Subject,
    ) -> Result<Vec<Event>, Error> {
        let (kind, name) = match subject {
            Subject::Workload(kind, name) => (kind.as_str(), name),
            Subject::Pod(name) => ("Pod", name),
        };
        let fields = format!("involvedObject.kind={kind},involvedObject.name={name}");
        let scope = Scope::Named([namespace.clone()].into());
        let raw: Vec<RawEvent> = self
            .wire
            .list(&scope, |namespace| {
                Path::of(EVENTS, namespace).fields(&fields)
            })
            .await?;
        Ok(newest_first(raw))
    }

    pub async fn object_events(
        &self,
        kind: &ObjectKind,
        namespace: Option<&Namespace>,
        name: &ObjectName,
        uid: Option<&str>,
    ) -> Result<Vec<Event>, Error> {
        kind.fits(namespace)?;
        let place = match namespace {
            Some(namespace) => namespace.clone(),
            None => Namespace::parse(HOME)?,
        };
        let fields = format!(
            "involvedObject.kind={},involvedObject.name={}",
            quoted(kind.kind()),
            quoted(name.as_str())
        );
        let mut raw: Vec<RawEvent> = self
            .wire
            .list(&Scope::Named([place].into()), |namespace| {
                Path::of(EVENTS, namespace).fields(&fields)
            })
            .await?;
        raw.retain(|event| event.is_about(kind, name, uid));
        Ok(newest_first(raw))
    }

    pub async fn pod_owners(&self, scope: &Scope, pods: &[Row]) -> PodOwners {
        let mut runs = RunOwners::default();
        let mut unread = None;
        if pods
            .iter()
            .filter_map(|pod| pod.owner.as_ref())
            .any(Parent::is_run)
        {
            match self.run_owners(scope).await {
                Ok((found, closed)) => {
                    runs = found;
                    let lost = |namespace: &Namespace| {
                        pods.iter()
                            .filter(|pod| pod.owner.as_ref().is_some_and(Parent::is_run))
                            .any(|pod| pod.namespace.as_ref() == Some(namespace))
                    };
                    unread = closed
                        .into_iter()
                        .find(|(namespace, _)| lost(namespace))
                        .map(|(_, error)| error);
                }
                Err(error) => unread = Some(error),
            }
        }
        PodOwners {
            owners: pods.iter().map(|pod| runs.owner(pod)).collect(),
            unread,
        }
    }

    pub async fn pod_owner(&self, pod: &Object) -> Result<Option<Parent>, Error> {
        let Some((direct, namespace)) = pod.owner()?.zip(pod.namespace()) else {
            return Ok(None);
        };
        let runs = if direct.is_run() {
            let scope = Scope::Named([namespace.clone()].into());
            self.run_owners(&scope).await?.0
        } else {
            RunOwners::default()
        };
        let hash = pod.value()["metadata"]["labels"][POD_TEMPLATE_HASH].as_str();
        Ok(Some(runs.above(&direct, hash)))
    }

    async fn run_owners(
        &self,
        scope: &Scope,
    ) -> Result<(RunOwners, Vec<(Namespace, Error)>), Error> {
        let Opened { items, closed } = self
            .wire
            .list_open_metadata::<RawRun>(scope, |namespace| {
                Path::of(Kind::Job.resource(), namespace)
            })
            .await?;
        Ok((RunOwners::read(items), closed))
    }

    pub fn pod(&self, object: &Object) -> Result<Pod, Error> {
        if *object.kind() != POD {
            return Err(Error::invalid("kind", "the object is not a pod"));
        }
        let raw = RawPod::of(object).map_err(|_| Error::broken("the pod cannot be read"))?;
        Ok(raw.read(true, |text| self.wire.say(text)))
    }

    pub async fn recent_events(&self, scope: &Scope, kept: &Scope) -> Result<Vec<Event>, Error> {
        let mut raw: Vec<RawEvent> = self
            .wire
            .list(scope, |namespace| Path::of(EVENTS, namespace))
            .await?;
        raw.retain(|event| kept.holds(event));
        Ok(newest_first(raw))
    }

    pub async fn restart(
        &self,
        kind: Kind,
        namespace: &Namespace,
        name: &Name,
    ) -> Result<(), Error> {
        if matches!(kind, Kind::Job | Kind::CronJob) {
            return Err(Error::invalid("kind", "this kind cannot be restarted"));
        }
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true);
        let patch = json!({
            "spec": { "template": { "metadata": { "annotations": { RESTARTED: now } } } },
        });
        let path = Path::of(kind.resource(), Some(namespace))
            .name(name)
            .query("fieldManager", FIELD_MANAGER);
        self.wire
            .change(Call::new(Method::PATCH, "patch", path).json(STRATEGIC_PATCH, &patch)?)
            .await
    }

    pub async fn scale(
        &self,
        kind: Kind,
        namespace: &Namespace,
        name: &Name,
        replicas: u16,
    ) -> Result<(), Error> {
        if !matches!(kind, Kind::Deployment | Kind::StatefulSet) {
            return Err(Error::invalid("kind", "this kind has no number of pods"));
        }
        let path = Path::of(kind.resource(), Some(namespace))
            .name(name)
            .part("scale")
            .query("fieldManager", FIELD_MANAGER);
        let patch = json!({ "spec": { "replicas": replicas } });
        self.wire
            .change(Call::new(Method::PATCH, "patch", path).json(MERGE_PATCH, &patch)?)
            .await
    }

    pub async fn delete_pod(
        &self,
        namespace: &Namespace,
        name: &Name,
        uid: &str,
    ) -> Result<(), Error> {
        self.delete(&POD, Some(namespace), &name.into(), uid).await
    }
}
