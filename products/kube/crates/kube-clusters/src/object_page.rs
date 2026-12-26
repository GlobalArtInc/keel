use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel::sdk::tokio;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::catalog::{self, Entry};
use keel_kube_client::ownership::Parent;
use keel_kube_client::{
    Client, Discovery, Error, Event, Kind as WorkloadKind, Namespace, Object, ObjectKind, Scope,
    TableQuery,
};

use crate::access::{Granted, Rights};
use crate::api::Clusters;
use crate::connect::APPLY;
use crate::object_facts::{
    self, CONFIG_MAP, ConditionView, ContainerView, FactView, Facts, INGRESS, KeyView, LabelView,
    ManagedView, Opening, POD, PortView, RuleView, SERVICE, StatusView, TlsView,
};
use crate::object_list::READ;
use crate::object_place::{AddressKind, Gate, ObjectAddress, ObjectRow, Refusal};
use crate::pod_log::LOG;
use crate::snapshots::ROWS;
use crate::workload_log::LOGS;
use crate::workload_page::{ERROR_NAMESPACE, LIMIT, clean, covers, label, opened, within};
use crate::{cluster, probe, workload};

pub(crate) const GET: &str = "kube.object.get";
pub(crate) const ID_MAX: usize = 512;
const YAML: &str = "kube.object.yaml";
const APPLY_YAML: &str = "kube.object.yaml.apply";
const DELETE: &str = "kube.object.delete";
const EDIT_RIGHT: &str = "kube.object.edit";
const DELETE_RIGHT: &str = "kube.object.delete";
const EDITED: [&str; 3] = [CONFIG_MAP, SERVICE, INGRESS];
const DELETED: [&str; 4] = [POD, CONFIG_MAP, SERVICE, INGRESS];
const REASON_KIND: &str = "kube.object.action.kind";
const REASON_READ_ONLY: &str = "kube.object.action.read_only";
const REASON_RIGHT: &str = "kube.object.action.right";
const REASON_UNREAD: &str = "kube.object.action.unread";
const REASON_VIEW_ONLY: &str = "kube.workload.error.view_only";
const ENDPOINT: &str = "endpoint";
const SERVICE_NAME: &str = "kubernetes.io/service-name";
const EVENTS_HOME: &str = "default";
const EVENTS_CAP: usize = 50;
const PODS_CAP: usize = 500;
const SLICES_CAP: usize = 50;
const ASKED_AT_ONCE: usize = 4;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectPick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cluster: Option<Id>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObject",
    rename_all = "camelCase"
)]
struct Shown {
    id: String,
    object: String,
    cluster: ClusterView,
    kind: String,
    name: String,
    namespace: Option<String>,
    created_at: Option<DateTime<Utc>>,
    refusal: Option<RefusalView>,
    status: Option<StatusView>,
    managed: Option<ManagedView>,
    owner: Option<OwnerView>,
    facts: Vec<FactView>,
    containers: Vec<ContainerView>,
    ports: Vec<PortView>,
    pods: Vec<PodView>,
    keys: Vec<KeyView>,
    rules: Vec<RuleView>,
    tls: Vec<TlsView>,
    conditions: Vec<ConditionView>,
    labels: Vec<LabelView>,
    events: Vec<EventView>,
    denied: Vec<Part>,
    unread: Vec<Part>,
    actions: Actions,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectCluster")]
struct ClusterView {
    id: String,
    name: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectRefusal")]
struct RefusalView {
    reason: &'static str,
    title: String,
    text: String,
    command: Option<&'static str>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectOwner")]
struct OwnerView {
    kind: String,
    name: String,
    open: Option<Opening>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectPod")]
struct PodView {
    name: String,
    ready: bool,
    node: Option<String>,
    object: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectEvent",
    rename_all = "camelCase"
)]
struct EventView {
    r#type: &'static str,
    reason: String,
    message: String,
    count: i32,
    last_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectPart",
    rename_all = "lowercase"
)]
enum Part {
    Owner,
    Pods,
    Events,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectActions")]
struct Actions {
    yaml: Offer,
    edit: Offer,
    delete: Offer,
    logs: Offer,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectAction")]
struct Offer {
    allowed: bool,
    reason: Option<&'static str>,
}

struct Viewer<'c> {
    catalogue: Arc<dyn PermissionCatalogue>,
    principal: &'c Principal,
}

#[derive(Default)]
struct Behind {
    pods: BTreeMap<String, Stand>,
    missed: Option<Error>,
}

#[derive(Default)]
struct Stand {
    ready: bool,
    node: Option<String>,
}

pub(crate) fn register(r: &mut Registrar) {
    r.function(get());
}

fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let params = call.params();
            let address = ObjectAddress::parse(&params.id)?;
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            let gate = match Gate::object(call.db(), &address, params.cluster).await? {
                Ok(gate) => gate,
                Err(refusal) => {
                    let gate = Gate::read(call.db(), address.cluster).await?;
                    let told = RefusalView::of(&refusal, texts.as_ref(), lang);
                    return Ok(Shown::refused(&address, &gate, told));
                }
            };
            let until = Instant::now() + LIMIT;
            let clusters = call.require::<dyn Clusters>()?;
            let read = match opened(clusters.as_ref(), call.db(), &gate.row().id, until).await? {
                Ok(client) => match within(until, object(&client, &address)).await {
                    Ok(object) => Ok((client, object)),
                    Err(error) => {
                        tracing::warn!(
                            cluster = gate.row().id,
                            kind = %address.kind,
                            reason = probe::reason(&error),
                            "an object of a cluster was not read"
                        );
                        Err(gate.refusal(&error))
                    }
                },
                Err(key) => Err(Refusal::Silent(key)),
            };
            let (client, object) = match read {
                Ok(read) => read,
                Err(refusal) => {
                    let told = RefusalView::of(&refusal, texts.as_ref(), lang);
                    return Ok(Shown::refused(&address, &gate, told));
                }
            };
            let viewer = Viewer {
                catalogue: call.require::<dyn PermissionCatalogue>()?,
                principal: call.principal(),
            };
            let now = call.require::<dyn Clock>()?.now();
            let mut shown = Shown::read(&address, &gate, &object, &viewer, now);
            let owner = shown.look(&client, &gate, &address, &object, until).await?;
            if let Some(owner) = owner {
                shown.owner = Some(OwnerView {
                    open: opening(call.db(), &address, &owner).await?,
                    kind: label(&owner.kind),
                    name: label(owner.name.as_str()),
                });
            }
            Ok(shown)
        })
}

pub(crate) async fn object(client: &Client, address: &ObjectAddress) -> Result<Object, Error> {
    let kinds = match &address.kind {
        AddressKind::Known(entry) => kinds(entry),
        AddressKind::Custom { group, plural } => served(client, address, group, plural).await?,
    };
    let mut read = Err(Error::NotFound {
        text: address.kind.to_string(),
    });
    for kind in &kinds {
        read = client
            .object(kind, address.namespace.as_ref(), &address.name)
            .await;
        if !matches!(read, Err(Error::NotFound { .. })) {
            break;
        }
    }
    read
}

fn kinds(entry: &Entry) -> Vec<ObjectKind> {
    entry
        .versions
        .iter()
        .map(|version| {
            ObjectKind::new(
                entry.group,
                version,
                entry.plural,
                entry.kind,
                entry.namespaced,
            )
        })
        .collect()
}

async fn served(
    client: &Client,
    address: &ObjectAddress,
    group: &str,
    plural: &str,
) -> Result<Vec<ObjectKind>, Error> {
    let unknown = || Error::Broken {
        status: None,
        text: "the cluster did not name its own kinds".to_owned(),
    };
    let Discovery::Known(found) = client.discovery().await? else {
        return Err(unknown());
    };
    let own = found.resources.iter().find(|own| {
        own.group == group && own.plural == plural && own.namespaced == address.namespace.is_some()
    });
    match own {
        Some(own) => own
            .versions
            .iter()
            .map(|version| ObjectKind::parse(group, version, plural, &own.kind, own.namespaced))
            .collect(),
        None if found.silent.iter().any(|silent| silent == group) => Err(unknown()),
        None => Ok(Vec::new()),
    }
}

async fn opening(db: &Db, address: &ObjectAddress, owner: &Parent) -> Result<Option<Opening>> {
    let kind = catalog::by_kind(&owner.group, &owner.kind)
        .and_then(|entry| WorkloadKind::parse(entry.kind));
    let (Some(kind), Some(namespace)) = (kind, &address.namespace) else {
        return Ok(None);
    };
    let row = workload::Entity::find()
        .filter(workload::Column::ClusterId.eq(address.cluster.to_string()))
        .filter(workload::Column::Namespace.eq(namespace.as_str()))
        .filter(workload::Column::Kind.eq(kind.as_str()))
        .filter(workload::Column::Name.eq(owner.name.as_str()))
        .one(db)
        .await?;
    Ok(row.map(|row| Opening::workload(row.id)))
}

fn known(address: &ObjectAddress) -> &str {
    match &address.kind {
        AddressKind::Known(entry) => entry.id,
        AddressKind::Custom { .. } => "",
    }
}

impl RefusalView {
    fn of(refusal: &Refusal, texts: &dyn Texts, lang: &str) -> Self {
        let said = |key: &str, params: &Value| {
            texts
                .text(lang, key, params)
                .unwrap_or_else(|| key.to_owned())
        };
        let own = |params: Value| {
            let reason = refusal.reason();
            ["title", "text"]
                .map(|part| said(&format!("kube.object.page.{reason}.{part}"), &params))
        };
        let [title, text] = match refusal {
            Refusal::Absent => own(json!({})),
            Refusal::Silent(reason) => own(json!({ "reason": said(reason, &json!({})) })),
            _ => refusal.words(texts, lang),
        };
        Self {
            reason: refusal.reason(),
            title,
            text,
            command: (*refusal == Refusal::Outdated).then_some(APPLY),
        }
    }
}

impl Viewer<'_> {
    fn stop(&self, function: &str, permission: &str) -> Option<&'static str> {
        let may = self.catalogue.holds(self.principal, permission)
            && self.principal.scope.admits(function);
        (!may).then_some(REASON_RIGHT)
    }

    fn stop_change(&self, function: &str, permission: &str) -> Option<&'static str> {
        self.stop(function, permission)
            .or_else(|| (!self.principal.scope.admits_write()).then_some(REASON_READ_ONLY))
    }
}

impl Offer {
    fn unless(reason: Option<&'static str>) -> Self {
        Self {
            allowed: reason.is_none(),
            reason,
        }
    }
}

impl Actions {
    fn none() -> Self {
        let closed = || Offer::unless(Some(REASON_UNREAD));
        Self {
            yaml: closed(),
            edit: closed(),
            delete: closed(),
            logs: closed(),
        }
    }

    fn of(viewer: &Viewer<'_>, cluster: &cluster::Model, address: &ObjectAddress) -> Self {
        let kind = known(address);
        let changed = |kinds: &[&str], function: &str, permission: &str| {
            Offer::unless(
                (!kinds.contains(&kind))
                    .then_some(REASON_KIND)
                    .or_else(|| fixed(cluster, address.namespace.as_ref()))
                    .or_else(|| viewer.stop_change(function, permission)),
            )
        };
        Self {
            yaml: Offer::unless(viewer.stop(YAML, EDIT_RIGHT)),
            edit: changed(&EDITED, APPLY_YAML, EDIT_RIGHT),
            delete: changed(&DELETED, DELETE, DELETE_RIGHT),
            logs: Offer::unless(if kind == POD {
                viewer.stop(LOG, LOGS)
            } else {
                Some(REASON_KIND)
            }),
        }
    }
}

fn fixed(cluster: &cluster::Model, namespace: Option<&Namespace>) -> Option<&'static str> {
    let granted = match Granted::stored(cluster) {
        Ok(granted) => granted,
        Err(refused) => return Some(refused.key()),
    };
    let covered = namespace.map_or(granted.scope == Scope::All, |namespace| {
        covers(&granted.scope, namespace)
    });
    match granted.rights {
        Rights::View => Some(REASON_VIEW_ONLY),
        Rights::Work | Rights::Full => (!covered).then_some(ERROR_NAMESPACE),
    }
}

impl Shown {
    fn new(address: &ObjectAddress, gate: &Gate, actions: Actions) -> Self {
        let row = gate.row();
        Self {
            id: address.to_string(),
            object: address.to_string(),
            cluster: ClusterView {
                id: row.id.clone(),
                name: row.name.clone(),
            },
            kind: match &address.kind {
                AddressKind::Known(entry) => entry.kind.to_owned(),
                AddressKind::Custom { plural, .. } => plural.clone(),
            },
            name: label(address.name.as_str()),
            namespace: address.namespace.as_ref().map(ToString::to_string),
            created_at: None,
            refusal: None,
            status: None,
            managed: None,
            owner: None,
            facts: Vec::new(),
            containers: Vec::new(),
            ports: Vec::new(),
            pods: Vec::new(),
            keys: Vec::new(),
            rules: Vec::new(),
            tls: Vec::new(),
            conditions: Vec::new(),
            labels: Vec::new(),
            events: Vec::new(),
            denied: Vec::new(),
            unread: Vec::new(),
            actions,
        }
    }

    fn refused(address: &ObjectAddress, gate: &Gate, refusal: RefusalView) -> Self {
        Self {
            refusal: Some(refusal),
            ..Self::new(address, gate, Actions::none())
        }
    }

    fn read(
        address: &ObjectAddress,
        gate: &Gate,
        object: &Object,
        viewer: &Viewer<'_>,
        now: DateTime<Utc>,
    ) -> Self {
        let pod = (known(address) == POD).then(|| object_facts::pod(object));
        let Facts {
            facts,
            containers,
            ports,
            keys,
            rules,
            tls,
        } = match (&pod, known(address)) {
            (Some(pod), _) => Facts::of_pod(address, object, pod),
            (None, SERVICE) => Facts::of_service(object),
            (None, CONFIG_MAP) => Facts::of_config_map(object),
            (None, INGRESS) => Facts::of_ingress(address, object),
            _ => Facts::default(),
        };
        let row = format!("{address}/{}", object.uid().unwrap_or_default());
        Self {
            id: ObjectRow::parse(&row).map_or_else(|_| address.to_string(), |row| row.to_string()),
            kind: label(object.kind().kind()),
            created_at: object_facts::moment(object.value(), "/metadata/creationTimestamp"),
            status: pod.as_ref().map(|pod| StatusView::of_pod(pod, object, now)),
            managed: object_facts::managed(object),
            facts,
            containers,
            ports,
            keys,
            rules,
            tls,
            conditions: object_facts::conditions(object),
            labels: object_facts::labels(object),
            ..Self::new(address, gate, Actions::of(viewer, gate.row(), address))
        }
    }

    async fn look(
        &mut self,
        client: &Client,
        gate: &Gate,
        address: &ObjectAddress,
        object: &Object,
        until: Instant,
    ) -> Result<Option<Parent>> {
        let reading = gate.reading()?;
        let (events, behind, (owner, unowned)) = tokio::join!(
            events(client, &reading, object, until),
            behind(client, address, object, until),
            owner(client, address, object, until),
        );
        match events {
            Some(Ok(events)) => {
                self.events = events.iter().take(EVENTS_CAP).map(EventView::of).collect();
            }
            Some(Err(error)) => self.miss(Part::Events, &error),
            None => self.denied.push(Part::Events),
        }
        if let Some(behind) = behind {
            self.stand(address, behind);
        }
        if let Some(error) = unowned {
            self.miss(Part::Owner, &error);
        }
        Ok(owner)
    }

    fn stand(&mut self, address: &ObjectAddress, behind: Behind) {
        let Behind { pods, missed } = behind;
        match missed {
            Some(error) => self.miss(Part::Pods, &error),
            None => {
                let ready = pods.values().filter(|pod| pod.ready).count();
                let count = format!("{ready} / {}", pods.len());
                self.facts
                    .push(FactView::new("kube.object.fact.pods_ready", count));
            }
        }
        let mut pods: Vec<(String, Stand)> = pods.into_iter().collect();
        pods.sort_by_key(|(_, pod)| pod.ready);
        self.pods = pods
            .into_iter()
            .take(PODS_CAP)
            .map(|(name, pod)| PodView {
                object: object_facts::neighbour(address, POD, address.namespace.as_ref(), &name)
                    .map(|pod| pod.to_string()),
                name: label(&name),
                ready: pod.ready,
                node: pod.node,
            })
            .collect();
    }

    fn miss(&mut self, part: Part, error: &Error) {
        if matches!(error.cause(), Error::Forbidden { .. }) {
            self.denied.push(part);
            return;
        }
        tracing::warn!(
            cluster = self.cluster.id,
            part = ?part,
            reason = probe::reason(error),
            "a part of the page of an object was not read"
        );
        self.unread.push(part);
    }
}

impl EventView {
    fn of(event: &Event) -> Self {
        Self {
            r#type: if event.warning { "Warning" } else { "Normal" },
            reason: label(&event.reason),
            message: clean(&event.text),
            count: event.count,
            last_at: event.last_at,
        }
    }
}

async fn events(
    client: &Client,
    reading: &Scope,
    object: &Object,
    until: Instant,
) -> Option<Result<Vec<Event>, Error>> {
    let home = match object.namespace() {
        Some(namespace) => namespace.clone(),
        None => Namespace::parse(EVENTS_HOME).ok()?,
    };
    if !covers(reading, &home) {
        return None;
    }
    let asked = client.object_events(
        object.kind(),
        object.namespace(),
        object.name(),
        object_facts::events_uid(object),
    );
    Some(within(until, asked).await)
}

async fn owner(
    client: &Client,
    address: &ObjectAddress,
    object: &Object,
    until: Instant,
) -> (Option<Parent>, Option<Error>) {
    let Some(direct) = object_facts::parent(object) else {
        return (None, None);
    };
    let Some(namespace) = address.namespace.as_ref().filter(|_| known(address) == POD) else {
        return (Some(direct), None);
    };
    let around = Scope::Named([namespace.clone()].into());
    let seat = object_facts::seat(object, direct.clone());
    let asked = async {
        Ok(client
            .pod_owners(&around, std::slice::from_ref(&seat))
            .await)
    };
    match within(until, asked).await {
        Ok(mut found) => (found.owners.pop().flatten().or(Some(direct)), found.unread),
        Err(error) => (Some(direct), Some(error)),
    }
}

async fn behind(
    client: &Client,
    address: &ObjectAddress,
    object: &Object,
    until: Instant,
) -> Option<Behind> {
    if known(address) != SERVICE || !object_facts::has_pods(object) {
        return None;
    }
    let (namespace, name) = (address.namespace.as_ref()?, address.name.as_str());
    let slices = kinds(catalog::by_id(ENDPOINT)?).into_iter().next()?;
    let around = Scope::Named([namespace.clone()].into());
    let query = TableQuery {
        rows: ROWS,
        labels: &[SERVICE_NAME],
    };
    let mut behind = Behind::default();
    let table = match within(until, client.table(&slices, &around, query)).await {
        Ok(table) => table,
        Err(error) => {
            behind.missed = Some(error);
            return Some(behind);
        }
    };
    let mut names: Vec<_> = table
        .rows
        .into_iter()
        .filter(|row| row.labels.get(SERVICE_NAME).is_some_and(|own| own == name))
        .filter_map(|row| row.object)
        .collect();
    if table.cut || names.len() > SLICES_CAP {
        behind.missed = Some(Error::TooLarge);
    }
    names.truncate(SLICES_CAP);
    let asked: Vec<_> = names
        .iter()
        .map(|name| within(until, client.object(&slices, Some(namespace), name)))
        .collect();
    let answers: Vec<_> = stream::iter(asked).buffered(ASKED_AT_ONCE).collect().await;
    for answer in answers {
        match answer {
            Ok(slice) => behind.count(&slice),
            Err(Error::NotFound { .. }) => {}
            Err(error) => behind.missed = Some(error),
        }
    }
    Some(behind)
}

impl Behind {
    fn count(&mut self, slice: &Object) {
        for endpoint in object_facts::parts(slice.value(), "/endpoints") {
            if object_facts::text(endpoint, "/targetRef/kind") != Some("Pod") {
                continue;
            }
            let Some(name) = object_facts::text(endpoint, "/targetRef/name") else {
                continue;
            };
            let pod = self.pods.entry(name.to_owned()).or_default();
            pod.ready |= endpoint["conditions"]["ready"] != false;
            if pod.node.is_none() {
                pod.node = object_facts::text(endpoint, "/nodeName").map(label);
            }
        }
    }
}
