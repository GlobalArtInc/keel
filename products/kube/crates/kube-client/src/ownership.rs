use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::address::{Namespace, ObjectName, group_of, is_group, is_kind, uid};
use crate::document::Node;
use crate::error::Error;
use crate::model::{Kind, Meta, Workload};
use crate::objects::Object;
use crate::pages::Placed;
use crate::table::Row;
use crate::text::clean;

const FLUX_KUSTOMIZATION: &str = "kustomize.toolkit.fluxcd.io";
const FLUX_RELEASE: &str = "helm.toolkit.fluxcd.io";
const ARGO_TRACKING: &str = "argocd.argoproj.io/tracking-id";
const ARGO_HOME_SERVER: &str = "https://kubernetes.default.svc";
const ARGO_HOME_NAME: &str = "in-cluster";
const IMAGE_UPDATER: &str = "keel.sh/";
const APPS: &str = "apps";
const BATCH: &str = "batch";
const SECRET: &str = "Secret";
pub const POD_TEMPLATE_HASH: &str = "pod-template-hash";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    FluxKustomization,
    FluxRelease,
    ArgoApplication,
}

impl Tool {
    pub fn manager(self) -> &'static str {
        match self {
            Self::FluxKustomization | Self::FluxRelease => "flux",
            Self::ArgoApplication => "argo",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub tool: Tool,
    pub name: String,
    pub namespace: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Application {
    pub namespace: String,
    pub name: String,
    resources: BTreeSet<Place>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    group: String,
    kind: String,
    namespace: String,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parent {
    pub group: String,
    pub kind: String,
    pub name: ObjectName,
    pub uid: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PodOwners {
    pub owners: Vec<Option<Parent>>,
    pub unread: Option<Error>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawParent {
    api_version: Option<String>,
    kind: Option<String>,
    name: Option<String>,
    uid: Option<String>,
    controller: Option<bool>,
}

#[derive(Deserialize)]
pub(crate) struct RawRun {
    metadata: RunMeta,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunMeta {
    uid: Option<String>,
    namespace: Option<String>,
    owner_references: Option<Vec<RawParent>>,
}

#[derive(Default)]
pub(crate) struct RunOwners(BTreeMap<String, Parent>);

impl Placed for RawRun {
    fn home(&self) -> Option<&str> {
        self.metadata.namespace.as_deref()
    }
}

impl Placed for RawApplication {
    fn home(&self) -> Option<&str> {
        self.metadata.home()
    }
}

impl Parent {
    pub(crate) fn read(raw: Option<Vec<RawParent>>) -> Option<Self> {
        let raw = raw?
            .into_iter()
            .find(|owner| owner.controller == Some(true))?;
        let version = raw.api_version?;
        let group = group_of(&version);
        let kind = raw.kind.filter(|kind| is_kind(kind))?;
        let name = ObjectName::parse(&raw.name?).ok()?;
        let readable = clean(name.as_str(), name.as_str().len()) == name.as_str();
        (is_group(group) && readable).then(|| Self {
            group: group.to_owned(),
            kind,
            name,
            uid: uid(raw.uid),
        })
    }

    pub(crate) fn weight(&self) -> usize {
        self.group.len() + self.kind.len() + self.name.as_str().len() + self.uid.len()
    }

    pub fn is_run(&self) -> bool {
        self.is(BATCH, Kind::Job)
    }

    fn is(&self, group: &str, kind: Kind) -> bool {
        self.group == group && self.kind == kind.as_str()
    }

    fn deployment(&self, hash: &str) -> Option<Self> {
        if hash.is_empty() || self.group != APPS || self.kind != "ReplicaSet" {
            return None;
        }
        let name = self.name.as_str().strip_suffix(hash)?.strip_suffix('-')?;
        Some(Self {
            group: self.group.clone(),
            kind: Kind::Deployment.as_str().to_owned(),
            name: ObjectName::parse(name).ok()?,
            uid: String::new(),
        })
    }
}

impl RunOwners {
    pub(crate) fn read(raw: Vec<RawRun>) -> Self {
        Self(
            raw.into_iter()
                .filter_map(|run| {
                    let parent = Parent::read(run.metadata.owner_references)
                        .filter(|parent| parent.is(BATCH, Kind::CronJob))?;
                    Some((uid(run.metadata.uid), parent))
                })
                .filter(|(run, _)| !run.is_empty())
                .collect(),
        )
    }

    pub(crate) fn owner(&self, pod: &Row) -> Option<Parent> {
        let hash = pod.labels.get(POD_TEMPLATE_HASH);
        Some(self.above(pod.owner.as_ref()?, hash.map(String::as_str)))
    }

    pub(crate) fn above(&self, direct: &Parent, hash: Option<&str>) -> Parent {
        let above = if direct.is_run() {
            self.0.get(&direct.uid).cloned()
        } else {
            hash.and_then(|hash| direct.deployment(hash))
        };
        above.unwrap_or_else(|| direct.clone())
    }
}

#[derive(Deserialize)]
pub(crate) struct RawApplication {
    metadata: Meta,
    spec: Option<ApplicationSpec>,
    status: Option<ApplicationStatus>,
}

#[derive(Deserialize)]
struct ApplicationSpec {
    destination: Option<Destination>,
}

#[derive(Deserialize)]
struct Destination {
    server: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct ApplicationStatus {
    resources: Option<Vec<Deployed>>,
}

#[derive(Deserialize)]
struct Deployed {
    group: Option<String>,
    kind: Option<String>,
    namespace: Option<String>,
    name: Option<String>,
}

impl RawApplication {
    pub(crate) fn read(self) -> Application {
        let at_home = self
            .spec
            .and_then(|spec| spec.destination)
            .is_some_and(|destination| destination.is_home());
        let deployed = self.status.and_then(|status| status.resources);
        Application {
            namespace: self.metadata.namespace,
            name: self.metadata.name,
            resources: deployed
                .filter(|_| at_home)
                .into_iter()
                .flatten()
                .filter_map(Deployed::place)
                .collect(),
        }
    }
}

impl Destination {
    fn is_home(&self) -> bool {
        match self.server.as_deref().filter(|server| !server.is_empty()) {
            Some(server) => server.trim_end_matches('/') == ARGO_HOME_SERVER,
            None => self.name.as_deref() == Some(ARGO_HOME_NAME),
        }
    }
}

impl Deployed {
    fn place(self) -> Option<Place> {
        let place = Place {
            group: self.group.unwrap_or_default(),
            kind: self.kind?,
            namespace: self.namespace.unwrap_or_default(),
            name: self.name?,
        };
        let is_placed = place.namespace.is_empty() || Namespace::parse(&place.namespace).is_ok();
        let is_secret = place.group.is_empty() && place.kind == SECRET;
        (is_group(&place.group)
            && is_kind(&place.kind)
            && is_placed
            && ObjectName::parse(&place.name).is_ok()
            && !is_secret)
            .then_some(place)
    }
}

pub fn of(workload: &Workload, applications: &[Application]) -> Option<Owner> {
    let place = Place {
        group: workload.kind.resource().group.to_owned(),
        kind: workload.kind.as_str().to_owned(),
        namespace: workload.namespace.clone(),
        name: workload.name.clone(),
    };
    deploying(&place, applications).or_else(|| workload.marked.clone())
}

pub fn of_object(object: &Object, applications: &[Application]) -> Option<Owner> {
    let place = Place {
        group: object.kind().group().to_owned(),
        kind: object.kind().kind().to_owned(),
        namespace: object
            .namespace()
            .map_or_else(String::new, ToString::to_string),
        name: object.name().to_string(),
    };
    deploying(&place, applications).or_else(|| object.marked())
}

fn deploying(place: &Place, applications: &[Application]) -> Option<Owner> {
    applications
        .iter()
        .find(|application| application.resources.contains(place))
        .map(|application| Owner {
            tool: Tool::ArgoApplication,
            name: application.name.clone(),
            namespace: Some(application.namespace.clone()),
        })
}

pub(crate) fn marked(
    labels: &BTreeMap<String, String>,
    annotations: &BTreeMap<String, String>,
) -> Option<Owner> {
    tracked(labels, annotations.get(ARGO_TRACKING).map(String::as_str))
}

pub(crate) fn marked_in(metadata: &Node) -> Option<Owner> {
    let labels = match metadata.entry("labels") {
        Some(Node::Map(labels)) => labels
            .iter()
            .filter_map(|(key, value)| Some((key.clone(), value.text()?.to_owned())))
            .collect(),
        _ => BTreeMap::new(),
    };
    let tracking = metadata.at(&["annotations", ARGO_TRACKING]);
    tracked(&labels, tracking.and_then(Node::text))
}

pub(crate) fn tracked(labels: &BTreeMap<String, String>, tracking: Option<&str>) -> Option<Owner> {
    flux(labels, FLUX_KUSTOMIZATION, Tool::FluxKustomization)
        .or_else(|| flux(labels, FLUX_RELEASE, Tool::FluxRelease))
        .or_else(|| argo(tracking?))
}

pub(crate) fn image_updater(annotations: &BTreeMap<String, String>) -> bool {
    annotations.keys().any(|key| key.starts_with(IMAGE_UPDATER))
}

fn flux(labels: &BTreeMap<String, String>, group: &str, tool: Tool) -> Option<Owner> {
    let filled = |part: &str| {
        labels
            .get(&format!("{group}/{part}"))
            .filter(|value| !value.is_empty())
            .cloned()
    };
    Some(Owner {
        tool,
        name: filled("name")?,
        namespace: filled("namespace"),
    })
}

fn argo(tracking: &str) -> Option<Owner> {
    let application = tracking.split(':').next()?;
    let (namespace, name) = match application.split_once('_') {
        Some((namespace, name)) => (Some(namespace.to_owned()), name),
        None => (None, application),
    };
    (!name.is_empty()).then(|| Owner {
        tool: Tool::ArgoApplication,
        name: name.to_owned(),
        namespace,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::address::ObjectKind;
    use crate::model::RawWorkload;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn owners_are_read_from_the_marks_of_flux_and_argo_cd() {
        let owner = |tool, name: &str, namespace: Option<&str>| {
            Some(Owner {
                tool,
                name: name.to_owned(),
                namespace: namespace.map(str::to_owned),
            })
        };
        for (labels, annotations, expected) in [
            (map(&[("app", "checkout")]), map(&[]), None),
            (
                map(&[
                    ("kustomize.toolkit.fluxcd.io/name", "apps"),
                    ("kustomize.toolkit.fluxcd.io/namespace", "flux-system"),
                ]),
                map(&[]),
                owner(Tool::FluxKustomization, "apps", Some("flux-system")),
            ),
            (
                map(&[("helm.toolkit.fluxcd.io/name", "redis")]),
                map(&[]),
                owner(Tool::FluxRelease, "redis", None),
            ),
            (
                map(&[("kustomize.toolkit.fluxcd.io/name", "")]),
                map(&[]),
                None,
            ),
            (
                map(&[]),
                map(&[(
                    "argocd.argoproj.io/tracking-id",
                    "storefront:apps/Deployment:shop/storefront",
                )]),
                owner(Tool::ArgoApplication, "storefront", None),
            ),
            (
                map(&[]),
                map(&[(
                    "argocd.argoproj.io/tracking-id",
                    "team_storefront:apps/Deployment:shop/storefront",
                )]),
                owner(Tool::ArgoApplication, "storefront", Some("team")),
            ),
            (
                map(&[]),
                map(&[("argocd.argoproj.io/tracking-id", ":apps/Deployment:a/b")]),
                None,
            ),
        ] {
            assert_eq!(marked(&labels, &annotations), expected);
        }
        assert!(image_updater(&map(&[("keel.sh/policy", "minor")])));
        assert!(!image_updater(&map(&[("example.com/keel.sh", "minor")])));
    }
    #[test]
    fn argo_cd_owns_what_an_application_of_this_cluster_lists() {
        let application = |name: &str, destination: Value, group: &str, kind: &str| {
            let resource =
                json!({ "group": group, "kind": kind, "namespace": "shop", "name": "checkout" });
            serde_json::from_value::<RawApplication>(json!({
                "metadata": { "name": name, "namespace": "argocd" },
                "spec": { "destination": destination },
                "status": { "resources": [{ "kind": "Service", "name": "web" }, resource] },
            }))
            .unwrap()
            .read()
        };
        let home = || json!({ "server": "https://kubernetes.default.svc" });
        let away = json!({ "server": "https://198.51.100.80:6443" });
        let owned = |annotations: Value, applications: &[Application]| {
            let raw: RawWorkload = serde_json::from_value(json!({ "metadata": {
                "name": "checkout", "namespace": "shop", "annotations": annotations,
                "labels": { "app.kubernetes.io/instance": "storefront" },
            } }))
            .unwrap();
            of(&raw.read(Kind::Deployment), applications).map(|owner| owner.name)
        };
        let named = json!({ "name": "in-cluster" });
        for (application, expected) in [
            (application("web", home(), "apps", "Deployment"), true),
            (application("web", named, "apps", "Deployment"), true),
            (application("web", away, "apps", "Deployment"), false),
            (application("web", json!({}), "apps", "Deployment"), false),
            (application("web", home(), "apps", "StatefulSet"), false),
            (application("web", home(), "other", "Deployment"), false),
        ] {
            let found = owned(json!({}), std::slice::from_ref(&application));
            assert_eq!(found.is_some(), expected, "{application:?}");
        }
        assert_eq!(owned(json!({}), &[]), None);
        let tracked = json!({ ARGO_TRACKING: "old:apps/Deployment:shop/checkout" });
        let listed = [application("web", home(), "apps", "Deployment")];
        assert_eq!(owned(tracked.clone(), &[]).as_deref(), Some("old"));
        assert_eq!(owned(tracked, &listed).as_deref(), Some("web"));
    }

    #[test]
    fn any_object_belongs_to_the_application_that_lists_it_and_a_secret_is_not_remembered() {
        let application = serde_json::from_value::<RawApplication>(json!({
            "metadata": { "name": "web", "namespace": "argocd" },
            "spec": { "destination": { "name": "in-cluster" } },
            "status": { "resources": [
                { "kind": "ConfigMap", "namespace": "shop", "name": "settings" },
                { "group": "networking.k8s.io", "kind": "Ingress", "namespace": "shop", "name": "web" },
                { "group": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": "system:web" },
                { "kind": "Secret", "namespace": "shop", "name": "key" },
                { "kind": "Service", "namespace": "shop", "name": "a/b" },
                { "kind": "Service", "namespace": "Not one", "name": "web" },
                { "group": "a/b", "kind": "Service", "name": "web" },
                { "namespace": "shop", "name": "web" },
            ] },
        }))
        .unwrap()
        .read();
        let kept: Vec<&str> = application
            .resources
            .iter()
            .map(|place| place.kind.as_str())
            .collect();
        assert_eq!(kept, ["ConfigMap", "Ingress", "ClusterRole"]);
        let applications = [application];
        let owner = |kind: ObjectKind, namespace: &str, name: &str, labels: Value| {
            let object = Object::of(
                &kind,
                json!({
                    "apiVersion": kind.api_version(), "kind": kind.kind(),
                    "metadata": { "name": name, "namespace": namespace, "labels": labels },
                }),
            )
            .unwrap();
            of_object(&object, &applications).map(|owner| owner.name)
        };
        let map = || ObjectKind::new("", "v1", "configmaps", "ConfigMap", true);
        let ingress = ObjectKind::new("networking.k8s.io", "v1", "ingresses", "Ingress", true);
        let role = ObjectKind::new(
            "rbac.authorization.k8s.io",
            "v1",
            "clusterroles",
            "ClusterRole",
            false,
        );
        let flux = json!({ "kustomize.toolkit.fluxcd.io/name": "apps" });
        let instance = json!({ "app.kubernetes.io/instance": "web" });
        for (kind, namespace, name, labels, expected) in [
            (map(), "shop", "settings", json!({}), Some("web")),
            (map(), "shop", "settings", flux.clone(), Some("web")),
            (map(), "shop", "other", flux, Some("apps")),
            (map(), "shop", "other", instance, None),
            (map(), "blog", "settings", json!({}), None),
            (ingress, "shop", "web", json!({}), Some("web")),
            (role, "", "system:web", json!({}), Some("web")),
        ] {
            let found = owner(kind, namespace, name, labels);
            assert_eq!(found.as_deref(), expected, "{namespace}/{name}");
        }
    }
}
