use std::collections::BTreeMap;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel::sdk::tokio;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::account::CustomKind;
use keel_kube_client::catalog::{self, Entry};
use keel_kube_client::ownership::Parent;
use keel_kube_client::{
    Client, Error, Event, Kind as WorkloadKind, Namespace, Object, ObjectKind, Pod, Scope,
    ServicePod,
};

use crate::access::{Granted, withheld};
use crate::api::Clusters;
use crate::custom_kinds::{Declared, Unfound};
use crate::managers::{Doubt, Managers};
use crate::namespace_facts::{self, NAMESPACE};
use crate::node_facts;
use crate::object_actions::{DELETE, DELETED};
use crate::object_facts::{
    self, CONFIG_MAP, ConditionView, ContainerView, FactView, Facts, INGRESS, KeyView, LabelView,
    ManagedView, NODE, Opening, POD, PortView, ReadinessView, RuleView, SERVICE, StatusView,
    TlsView,
};
use crate::object_list::READ;
use crate::object_place::{
    AddressKind, ERROR_ADDRESS, Gate, ObjectAddress, ObjectRow, REASON_KIND, Refusal, placed,
};
use crate::object_yaml::{self, EDIT, EDITED};
use crate::pod_list::printed;
use crate::pod_log::LOG;
use crate::pod_terminal::OPEN;
use crate::probe::{UPDATE, withholds};
use crate::workload_log::LOGS;
use crate::workload_page::{LIMIT, clean, label, opened, operable, within};
use crate::{cluster, probe, workload};

pub(crate) const GET: &str = "kube.object.get";
pub(crate) const ID_MAX: usize = 512;
const REASON_READ_ONLY: &str = "kube.object.action.read_only";
const REASON_RIGHT: &str = "kube.object.action.right";
const REASON_SOURCE: &str = "kube.object.action.source";
const REASON_TERMINAL_OFF: &str = "kube.object.refusal.terminal_off.text";
const REASON_TERMINAL_OWN: &str = "kube.object.refusal.terminal_own.text";
const REASON_OUTSIDE: &str = "kube.object.refusal.outside.text";
const REASON_LEFT_OUT: &str = "kube.object.refusal.left_out.text";
pub(crate) const REASON_UNREAD: &str = "kube.object.action.unread";
const PODS_LEFT_OUT: &str = "kube.object.fact.pods_left_out";
const EVENTS_LEFT_OUT: &str = "kube.object.fact.events_left_out";
const EVENTS_HOME: &str = "default";
pub(crate) const EVENTS_CAP: usize = 50;
const PODS_CAP: usize = 500;
const AGES_LIMIT: Duration = Duration::from_secs(3);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectPick")]
pub(crate) struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster: Option<Id>,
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
    phase: Option<String>,
    restarts: Option<i32>,
    readiness: Option<ReadinessView>,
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
    events_total: usize,
    denied: Vec<Part>,
    unread: Vec<Part>,
    left_out: Vec<Part>,
    actions: Actions,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectCluster")]
pub(crate) struct ClusterView {
    id: String,
    name: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectRefusal")]
pub(crate) struct RefusalView {
    reason: &'static str,
    title: String,
    text: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectOwner")]
pub(crate) struct OwnerView {
    kind: String,
    name: String,
    open: Option<Opening>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectPod",
    rename_all = "camelCase"
)]
struct PodView {
    name: String,
    namespace: String,
    ready: bool,
    node: Option<String>,
    created_at: Option<DateTime<Utc>>,
    object: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectEvent",
    rename_all = "camelCase"
)]
pub(crate) struct EventView {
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
pub(crate) enum Part {
    Status,
    Owner,
    Pods,
    Events,
    Managed,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectActions")]
struct Actions {
    yaml: Offer,
    edit: Offer,
    delete: Offer,
    logs: Offer,
    terminal: Offer,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectAction")]
pub(crate) struct Offer {
    allowed: bool,
    reason: Option<&'static str>,
}

pub(crate) struct Placed {
    pub namespace: Option<Namespace>,
    pub pod: ServicePod,
    pub created_at: Option<DateTime<Utc>>,
}

struct Behind {
    pods: Vec<Placed>,
    left_out: usize,
}

pub(crate) struct Viewer<'c> {
    catalogue: Arc<dyn PermissionCatalogue>,
    principal: &'c Principal,
}

struct Read {
    client: Client,
    object: Object,
    pod: Option<Pod>,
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
                Ok(client) => match within(until, live(client, &address)).await {
                    Ok(read) => Ok(read),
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
            let read = match read {
                Ok(read) => read,
                Err(refusal) => {
                    let told = RefusalView::of(&refusal, texts.as_ref(), lang);
                    return Ok(Shown::refused(&address, &gate, told));
                }
            };
            let viewer = Viewer::of(&call)?;
            let now = call.require::<dyn Clock>()?.now();
            let mut shown = Shown::read(&address, &gate, &read, &viewer);
            let (db, object) = (call.db(), &read.object);
            match known(&address) {
                NODE => shown.facts = node_facts::facts(object, texts.as_ref(), lang),
                NAMESPACE => {
                    shown.facts =
                        namespace_facts::facts(db, &gate, &address, object, texts.as_ref(), lang)
                            .await?;
                }
                _ => {}
            }
            let owner = shown.look(&gate, &address, &read, now, until).await?;
            if let Some(owner) = owner {
                shown.owner = Some(OwnerView::of(call.db(), &address, &owner).await?);
            }
            Ok(shown)
        })
}

async fn live(client: Client, address: &ObjectAddress) -> Result<Read, Error> {
    let object = object(&client, address).await?;
    let pod = (known(address) == POD)
        .then(|| client.pod(&object))
        .transpose()?;
    Ok(Read {
        client,
        object,
        pod,
    })
}

pub(crate) async fn object(client: &Client, address: &ObjectAddress) -> Result<Object, Error> {
    let kinds = match &address.kind {
        AddressKind::Known(entry) => kinds(entry),
        AddressKind::Custom(own) => served(client, address, own).await?,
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
    own: &CustomKind,
) -> Result<Vec<ObjectKind>, Error> {
    match Declared::find(&client.discovery().await?, own) {
        Ok(found) if found.is_namespaced() == address.namespace.is_some() => {
            Ok(found.served().to_vec())
        }
        Ok(_) | Err(Unfound::Absent) => Ok(Vec::new()),
        Err(Unfound::Unnamed) => Err(Error::Broken {
            status: None,
            text: "the cluster did not name its own kinds".to_owned(),
        }),
        Err(Unfound::Closed) => Err(Error::Closed),
    }
}

async fn opening(db: &Db, address: &ObjectAddress, owner: &Parent) -> Result<Option<Opening>> {
    let kind = catalog::by_kind(&owner.group, &owner.kind)
        .and_then(|entry| WorkloadKind::parse(entry.kind));
    match kind {
        Some(kind) => stored(db, address, kind, owner.name.as_str()).await,
        None => Ok(None),
    }
}

pub(crate) async fn stored(
    db: &Db,
    beside: &ObjectAddress,
    kind: WorkloadKind,
    name: &str,
) -> Result<Option<Opening>> {
    let Some(namespace) = &beside.namespace else {
        return Ok(None);
    };
    let row = workload::Entity::find()
        .filter(workload::Column::ClusterId.eq(beside.cluster.to_string()))
        .filter(workload::Column::Namespace.eq(namespace.as_str()))
        .filter(workload::Column::Kind.eq(kind.as_str()))
        .filter(workload::Column::Name.eq(name))
        .one(db)
        .await?;
    Ok(row.map(|row| Opening::workload(row.id)))
}

pub(crate) fn known(address: &ObjectAddress) -> &'static str {
    match &address.kind {
        AddressKind::Known(entry) => entry.id,
        AddressKind::Custom(_) => "",
    }
}

impl ClusterView {
    pub(crate) fn of(row: &cluster::Model) -> Self {
        Self {
            id: row.id.clone(),
            name: row.name.clone(),
        }
    }
}

impl OwnerView {
    pub(crate) async fn of(db: &Db, address: &ObjectAddress, owner: &Parent) -> Result<Self> {
        Ok(Self {
            open: opening(db, address, owner).await?,
            kind: label(&owner.kind),
            name: label(owner.name.as_str()),
        })
    }
}

impl RefusalView {
    pub(crate) fn of(refusal: &Refusal, texts: &dyn Texts, lang: &str) -> Self {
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
        }
    }
}

impl<'c> Viewer<'c> {
    pub(crate) fn of<P>(call: &'c Call<P>) -> Result<Self> {
        Ok(Self {
            catalogue: call.require::<dyn PermissionCatalogue>()?,
            principal: call.principal(),
        })
    }

    pub(crate) fn stop(&self, function: &str, permission: &str) -> Option<&'static str> {
        let may = self.catalogue.holds(self.principal, permission)
            && self.principal.scope.admits(function);
        (!may).then_some(REASON_RIGHT)
    }

    pub(crate) fn stop_change(&self, function: &str, permission: &str) -> Option<&'static str> {
        self.stop(function, permission)
            .or_else(|| (!self.principal.scope.admits_write()).then_some(REASON_READ_ONLY))
    }
}

impl Offer {
    pub(crate) fn unless(reason: Option<&'static str>) -> Self {
        Self {
            allowed: reason.is_none(),
            reason,
        }
    }

    pub(crate) fn close(&mut self, reason: &'static str) {
        if self.allowed {
            *self = Self::unless(Some(reason));
        }
    }
}

fn terminal_reason(refusal: &Refusal) -> &'static str {
    match refusal {
        Refusal::Kind => REASON_KIND,
        Refusal::TerminalOff => REASON_TERMINAL_OFF,
        Refusal::TerminalOwn => REASON_TERMINAL_OWN,
        Refusal::Outside => REASON_OUTSIDE,
        Refusal::LeftOut => REASON_LEFT_OUT,
        _ => REASON_UNREAD,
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
            terminal: closed(),
        }
    }

    fn of(viewer: &Viewer<'_>, gate: &Gate, address: &ObjectAddress) -> Self {
        let kind = known(address);
        let granted = Granted::stored(gate.row());
        let changed = |kinds: &[&str], function: &str, permission: &str| {
            Offer::unless(
                (!kinds.contains(&kind))
                    .then_some(REASON_KIND)
                    .or_else(|| operable(&granted, address.namespace.as_ref()).err())
                    .or_else(|| viewer.stop_change(function, permission)),
            )
        };
        Self {
            yaml: Offer::unless(viewer.stop(object_yaml::GET, EDIT)),
            edit: changed(&EDITED, object_yaml::APPLY, EDIT),
            delete: changed(&DELETED, DELETE, DELETE),
            logs: Offer::unless(if kind == POD {
                viewer.stop(LOG, LOGS)
            } else {
                Some(REASON_KIND)
            }),
            terminal: Offer::unless(
                gate.terminal(address)
                    .err()
                    .map(|refusal| terminal_reason(&refusal))
                    .or_else(|| viewer.stop_change(OPEN, OPEN)),
            ),
        }
    }
}

impl Shown {
    fn new(address: &ObjectAddress, gate: &Gate, actions: Actions) -> Self {
        Self {
            id: address.to_string(),
            object: address.to_string(),
            cluster: ClusterView::of(gate.row()),
            kind: match &address.kind {
                AddressKind::Known(entry) => entry.kind.to_owned(),
                AddressKind::Custom(own) => own.plural().to_owned(),
            },
            name: label(address.name.as_str()),
            namespace: address.namespace.as_ref().map(ToString::to_string),
            created_at: None,
            refusal: None,
            status: None,
            phase: None,
            restarts: None,
            readiness: None,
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
            events_total: 0,
            denied: Vec::new(),
            unread: Vec::new(),
            left_out: Vec::new(),
            actions,
        }
    }

    fn refused(address: &ObjectAddress, gate: &Gate, refusal: RefusalView) -> Self {
        Self {
            refusal: Some(refusal),
            ..Self::new(address, gate, Actions::none())
        }
    }

    fn read(address: &ObjectAddress, gate: &Gate, read: &Read, viewer: &Viewer<'_>) -> Self {
        let Read { object, pod, .. } = read;
        let Facts {
            facts,
            readiness,
            containers,
            ports,
            keys,
            rules,
            tls,
        } = match (pod, known(address)) {
            (Some(pod), _) => Facts::of_pod(address, gate, object, pod),
            (None, SERVICE) => Facts::of_service(object),
            (None, CONFIG_MAP) => Facts::of_config_map(object),
            (None, INGRESS) => Facts::of_ingress(address, object),
            _ => Facts::default(),
        };
        let row = format!("{address}/{}", object.uid().unwrap_or_default());
        let row = ObjectRow::parse(&row).ok();
        let mut actions = Actions::of(viewer, gate, address);
        if row.is_none() {
            actions.delete.close(ERROR_ADDRESS);
        }
        Self {
            id: row.map_or_else(|| address.to_string(), |row| row.to_string()),
            kind: label(object.kind().kind()),
            created_at: object_facts::moment(object.value(), "/metadata/creationTimestamp"),
            phase: object_facts::word(object_facts::status_of(object), "/phase")
                .filter(|_| pod.is_some()),
            restarts: pod.as_ref().map(|pod| pod.restarts),
            readiness,
            facts,
            containers,
            ports,
            keys,
            rules,
            tls,
            conditions: object_facts::conditions(object),
            labels: object_facts::labels(object),
            ..Self::new(address, gate, actions)
        }
    }

    async fn look(
        &mut self,
        gate: &Gate,
        address: &ObjectAddress,
        read: &Read,
        now: DateTime<Utc>,
        until: Instant,
    ) -> Result<Option<Parent>> {
        let (permitted, reading) = (gate.permitted()?, gate.reading()?);
        let Read {
            client,
            object,
            pod,
        } = read;
        let managers = Managers::new(permitted.clone());
        let (edits, deletes) = (self.actions.edit.allowed, self.actions.delete.allowed);
        let (status, events, pods, (owner, unowned), managed, no_edit, no_delete) = tokio::join!(
            status(client, object, pod.as_ref(), now, until),
            events(client, object, (&permitted, &reading), until),
            pods(client, address, object, (&permitted, &reading), until),
            owner(client, object, pod.is_some(), until),
            managers.owner(client, object, until),
            async { edits && withholds(client, UPDATE, address, until).await },
            async { deletes && withholds(client, probe::DELETE, address, until).await },
        );
        if no_edit {
            self.actions.edit.close(withheld(gate.row()));
        }
        if no_delete {
            self.actions.delete.close(withheld(gate.row()));
        }
        match status {
            Ok(Some((status, restarts))) => {
                self.status = Some(status);
                self.restarts = restarts.or(self.restarts);
            }
            Ok(None) => {}
            Err(error) => self.miss(Part::Status, &error),
        }
        match events {
            Ok(Ok(events)) => {
                self.events_total = events.len();
                self.events = events.iter().take(EVENTS_CAP).map(EventView::of).collect();
            }
            Ok(Err(error)) => self.miss(Part::Events, &error),
            Err(Refusal::LeftOut) => {
                self.left_out.push(Part::Events);
                self.facts
                    .push(FactView::new(EVENTS_LEFT_OUT, EVENTS_HOME.to_owned()));
            }
            Err(_) => self.denied.push(Part::Events),
        }
        match pods {
            Ok(Some(behind)) => self.stand(address, behind),
            Ok(None) if known(address) == NODE => self.denied.push(Part::Pods),
            Ok(None) => {}
            Err(error) => self.miss(Part::Pods, &error),
        }
        if let Some(error) = unowned {
            self.miss(Part::Owner, &error);
        }
        match managed {
            Ok(owner) => self.managed = owner.as_ref().map(ManagedView::of),
            Err(doubt) => self.doubt(doubt),
        }
        Ok(owner)
    }

    fn doubt(&mut self, doubt: Doubt) {
        match doubt {
            Doubt::Partial => self.denied.push(Part::Managed),
            Doubt::Unread(error) => self.miss(Part::Managed, &error),
        }
        self.actions.edit.close(REASON_SOURCE);
        self.actions.delete.close(REASON_SOURCE);
    }

    fn stand(&mut self, address: &ObjectAddress, Behind { mut pods, left_out }: Behind) {
        let ready = pods.iter().filter(|placed| placed.pod.ready).count();
        self.facts.push(FactView::new(
            "kube.object.fact.pods_ready",
            format!("{ready} / {}", pods.len()),
        ));
        self.readiness = Some(ReadinessView {
            ready,
            total: pods.len(),
        });
        if known(address) == SERVICE {
            self.status = Some(StatusView::of_service(ready));
        }
        if left_out > 0 {
            let fact = FactView::new(PODS_LEFT_OUT, left_out.to_string());
            self.facts.push(fact);
        }
        pods.sort_by_key(|placed| placed.pod.ready);
        self.pods = pods
            .into_iter()
            .take(PODS_CAP)
            .map(|placed| {
                let Placed {
                    namespace,
                    pod,
                    created_at,
                } = placed;
                PodView {
                    object: object_facts::neighbour(address, POD, namespace.as_ref(), &pod.name)
                        .map(|pod| pod.to_string()),
                    name: label(&pod.name),
                    namespace: namespace.map_or_else(String::new, |own| own.to_string()),
                    ready: pod.ready,
                    node: pod.node.as_deref().map(label),
                    created_at,
                }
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
    pub(crate) fn of(event: &Event) -> Self {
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
    object: &Object,
    (permitted, reading): (&Scope, &Scope),
    until: Instant,
) -> Result<Result<Vec<Event>, Error>, Refusal> {
    let home = match object.namespace() {
        Some(namespace) => namespace.clone(),
        None => Namespace::parse(EVENTS_HOME).map_err(|_| Refusal::Outside)?,
    };
    placed(permitted, reading, &home)?;
    let asked = client.object_events(
        object.kind(),
        object.namespace(),
        object.name(),
        object_facts::events_uid(object),
    );
    Ok(within(until, asked).await)
}

async fn status(
    client: &Client,
    object: &Object,
    pod: Option<&Pod>,
    now: DateTime<Utc>,
    until: Instant,
) -> Result<Option<(StatusView, Option<i32>)>, Error> {
    let Some(pod) = pod else {
        return Ok(None);
    };
    let table = within(until, client.table_of(object)).await?;
    Ok(printed(&table).map(|told| (StatusView::of(&told, pod, object, now), told.restarts)))
}

async fn pods(
    client: &Client,
    address: &ObjectAddress,
    object: &Object,
    (permitted, reading): (&Scope, &Scope),
    until: Instant,
) -> Result<Option<Behind>, Error> {
    match known(address) {
        SERVICE => {
            let Some(found) = within(until, client.service_pods(object)).await? else {
                return Ok(None);
            };
            let ages = if found.is_empty() {
                BTreeMap::new()
            } else {
                let until = until.min(Instant::now() + AGES_LIMIT);
                ages(client, object, (permitted, reading), until).await
            };
            let placed = |pod: ServicePod| Placed {
                namespace: address.namespace.clone(),
                created_at: ages.get(&pod.name).copied(),
                pod,
            };
            Ok(Some(Behind {
                pods: found.into_iter().map(placed).collect(),
                left_out: 0,
            }))
        }
        NODE if *permitted == Scope::All => {
            let mut pods = within(until, node_facts::pods(client, address)).await?;
            let all = pods.len();
            pods.retain(|placed| reading.keeps(placed.namespace.as_ref()));
            Ok(Some(Behind {
                left_out: all - pods.len(),
                pods,
            }))
        }
        _ => Ok(None),
    }
}

async fn ages(
    client: &Client,
    service: &Object,
    (permitted, reading): (&Scope, &Scope),
    until: Instant,
) -> BTreeMap<String, DateTime<Utc>> {
    let home = service.namespace();
    if home.is_none_or(|home| placed(permitted, reading, home).is_err()) {
        return BTreeMap::new();
    }
    match within(until, client.service_pod_ages(service, PODS_CAP)).await {
        Ok(ages) => ages,
        Err(error) => {
            tracing::warn!(
                service = ?service,
                reason = probe::reason(&error),
                "the ages of the pods of a service were not read"
            );
            BTreeMap::new()
        }
    }
}

async fn owner(
    client: &Client,
    object: &Object,
    is_pod: bool,
    until: Instant,
) -> (Option<Parent>, Option<Error>) {
    let direct = match object.owner() {
        Ok(direct) => direct,
        Err(error) => return (None, Some(error)),
    };
    if !is_pod {
        return (direct, None);
    }
    match within(until, client.pod_owner(object)).await {
        Ok(owner) => (owner, None),
        Err(error) => (direct, Some(error)),
    }
}
