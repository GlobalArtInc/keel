use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::futures::future::join_all;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json::Map;
use keel::sdk::tokio;
use keel::sdk::tokio::time::{Instant, timeout};
use keel_kube_client::ownership::Owner;
use keel_kube_client::{Client, Error, Namespace, Object, ObjectKind, Outcome, Scope};

use crate::access::{Granted, is_withheld, withheld};
use crate::cluster;
use crate::managers::Managers;
use crate::object_facts::{CONFIG_MAP, INGRESS, POD, SERVICE};
use crate::object_page::{known, object};
use crate::object_place::{AddressKind, Gate, ObjectAddress, ObjectRow};
use crate::probe::{self, withholds_kind, withholds_object};
use crate::snapshot::same;
use crate::workload_actions::{self, ANSWER, Actor, ERROR_KIND, Lane, Lanes, barred, manager};
use crate::workload_page::{self, LIMIT, label, opened, operable, within};
use crate::workload_yaml::{self, Target};

pub(crate) const DELETE: &str = "kube.object.delete";
pub(crate) const PREVIEW: &str = "kube.object.delete.preview";
pub(crate) const MANAGED: &str = "managed";
pub(crate) const ERROR_BUSY: &str = "kube.object.error.busy";
const CHANGED: &str = "kube.object.changed";
const IDS_MAX: usize = 50;
pub(crate) const AT_ONCE: usize = 5;
pub(crate) const WHOLE: Duration = Duration::from_secs(60);
pub(crate) const DELETED: [&str; 4] = [POD, CONFIG_MAP, SERVICE, INGRESS];
pub(crate) const ERROR_TIMEOUT: &str = "kube.cluster.error.timeout";
const ERROR_GONE: &str = "kube.object.error.gone";
const ERROR_MANAGED: &str = "kube.object.error.managed";
const ERROR_REPLACED: &str = "kube.object.error.replaced";
const ERROR_SOURCE: &str = "kube.object.error.source";
const OWN: [(&str, &str); 5] = [
    (workload_page::ERROR_GONE, ERROR_GONE),
    (
        workload_yaml::ERROR_CHANGED,
        "kube.object.error.yaml_changed",
    ),
    (workload_yaml::ERROR_LOSSY, "kube.object.error.yaml_lossy"),
    (workload_yaml::ERROR_OTHER, "kube.object.error.yaml_other"),
    (
        workload_yaml::ERROR_UNREAD_AGAIN,
        "kube.object.error.yaml_unread_again",
    ),
];

pub(crate) fn own(error: KeelError) -> KeelError {
    let Some((_, key)) = OWN.iter().find(|(shared, _)| *shared == error.key()) else {
        return error;
    };
    let own = error.params().iter().fold(
        KeelError::with_key(error.code(), *key),
        |own, (name, value)| own.param(name, value.clone()),
    );
    match error.field_path() {
        Some(path) => own.field(path),
        None => own,
    }
}

pub(crate) struct Seat {
    pub address: ObjectAddress,
    gate: Gate,
}

impl Seat {
    pub(crate) fn new(address: ObjectAddress, gate: Gate) -> Self {
        Self { address, gate }
    }

    pub(crate) async fn read(db: &Db, address: ObjectAddress, cluster: Option<Id>) -> Result<Self> {
        let gate = Gate::object(db, &address, cluster)
            .await?
            .map_err(KeelError::from)?;
        Ok(Self::new(address, gate))
    }

    pub(crate) fn operable(&self, kinds: &[&str]) -> Result<Scope> {
        let Some(namespace) = self.address.namespace.as_ref().filter(|_| self.is(kinds)) else {
            return Err(unfit(&self.address));
        };
        let row = self.gate.row();
        let granted = Granted::stored(row);
        operable(&granted, Some(namespace)).map_err(|key| match granted {
            Ok(_) => barred(&row.name, namespace.as_str(), key),
            Err(refused) => refused.into(),
        })
    }

    fn is(&self, kinds: &[&str]) -> bool {
        kinds.contains(&known(&self.address))
    }

    pub(crate) fn refusal(&self) -> KeelError {
        let row = self.gate.row();
        let namespace = self.address.namespace.as_ref();
        let namespace = namespace.map_or("", Namespace::as_str);
        barred(&row.name, namespace, withheld(row))
    }

    pub(crate) fn named(&self) -> Map<String, Value> {
        let (row, address) = (self.gate.row(), &self.address);
        [
            ("cluster", json!(row.name)),
            ("clusterId", json!(row.id)),
            (
                "namespace",
                json!(address.namespace.as_ref().map(Namespace::as_str)),
            ),
            ("kind", json!(kind_of(address))),
            ("name", json!(address.name.as_str())),
            ("object", json!(address.to_string())),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
    }
}

#[async_trait]
impl Target for Seat {
    fn cluster(&self) -> &str {
        self.gate.row().id.as_str()
    }

    async fn live(&self, client: &Client) -> Result<Object, Error> {
        object(client, &self.address).await
    }

    async fn holds(&self, db: &Db) -> Result<bool> {
        let now = cluster::Entity::find_by_id(self.cluster()).one(db).await?;
        Ok(now.is_some_and(|now| same(self.gate.row(), &now)))
    }

    fn withheld(&self) -> Option<KeelError> {
        Some(self.refusal())
    }
}

pub(crate) struct Site {
    pub client: Client,
    managers: Managers,
}

impl Site {
    pub(crate) async fn open(
        actor: &Actor,
        cluster: &str,
        permitted: Scope,
        until: Instant,
    ) -> Result<Self> {
        let client = opened(actor.clusters.as_ref(), &actor.db, cluster, until)
            .await?
            .map_err(|key| actor.unsent(&key))?;
        Ok(Self {
            client,
            managers: Managers::new(permitted),
        })
    }

    pub(crate) async fn owner(
        &self,
        actor: &Actor,
        live: &Object,
        until: Instant,
    ) -> Result<Option<Owner>> {
        self.managers
            .owner(&self.client, live, until)
            .await
            .map_err(|doubt| doubt.refusal(actor, ERROR_SOURCE))
    }
}

pub(crate) fn unagreed(owner: &Owner) -> KeelError {
    KeelError::validation(ERROR_MANAGED)
        .field(MANAGED)
        .param("manager", manager(owner.tool))
        .param("name", label(&owner.name))
}

pub(crate) async fn announce(actor: &Actor, objects: &[&ObjectAddress]) {
    let mut changed: BTreeMap<(String, &str), Vec<String>> = BTreeMap::new();
    for address in objects {
        let named = changed
            .entry((address.cluster.to_string(), known(address)))
            .or_default();
        if !address.kind.is_secret() {
            named.push(address.to_string());
        }
    }
    for ((cluster, kind), objects) in changed {
        actor.lanes.sheets.forget(&cluster, kind);
        let params = json!({ "cluster": cluster, "kind": kind, "objects": objects });
        actor.announce(CHANGED, params).await;
    }
}

fn kind_of(address: &ObjectAddress) -> String {
    match &address.kind {
        AddressKind::Known(entry) => entry.kind.to_owned(),
        AddressKind::Custom(_) => address.kind.to_string(),
    }
}

fn unfit(address: &ObjectAddress) -> KeelError {
    KeelError::conflict(ERROR_KIND).param("kind", kind_of(address))
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectDelete")]
struct ObjectDelete {
    #[schemars(length(min = 1, max = IDS_MAX))]
    ids: Vec<String>,
    #[serde(default)]
    managed: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectDeletePreview")]
struct ObjectDeletePreview {
    #[schemars(length(min = 1, max = IDS_MAX))]
    ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectFate",
    rename_all = "snake_case"
)]
enum Fate {
    Deleted,
    Gone,
    Replaced,
    Managed,
    Refused,
    Unsent,
    Lost,
}

impl Fate {
    fn is_news(self) -> bool {
        match self {
            Self::Deleted | Self::Gone | Self::Replaced | Self::Lost => true,
            Self::Managed | Self::Refused | Self::Unsent => false,
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectsDeleted")]
struct Swept {
    deleted: usize,
    results: Vec<Ended>,
    #[schemars(extend("x-ui" = json!({ "notice": true })))]
    notices: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectDeleted")]
struct Ended {
    id: String,
    object: String,
    kind: String,
    namespace: Option<String>,
    name: String,
    outcome: Fate,
    error: Option<String>,
    reason: Option<String>,
}

struct Kept {
    fate: Fate,
    error: KeelError,
}

impl Kept {
    fn unsent(error: KeelError) -> Self {
        Self {
            fate: Fate::Unsent,
            error,
        }
    }

    fn replaced() -> Self {
        Self {
            fate: Fate::Replaced,
            error: KeelError::conflict(ERROR_REPLACED),
        }
    }

    fn unread(actor: &Actor, error: &Error) -> Self {
        let fate = match error.cause() {
            Error::NotFound { .. } => Fate::Gone,
            _ => Fate::Unsent,
        };
        Self {
            fate,
            error: own(actor.unread(error)),
        }
    }

    fn refused(actor: &Actor, seat: &Seat, error: &Error) -> Self {
        let fate = match (error.outcome(), error.cause()) {
            (Outcome::NotSent, _) => return Self::unread(actor, error),
            (Outcome::Lost, _) => Fate::Lost,
            (Outcome::Refused, Error::NotFound { .. }) => Fate::Gone,
            (Outcome::Refused, _) => Fate::Refused,
        };
        Self {
            fate,
            error: if is_withheld(error) {
                seat.refusal()
            } else {
                actor.failed(error, ERROR_GONE)
            },
        }
    }

    fn conflicting(
        actor: &Actor,
        seat: &Seat,
        error: &Error,
        uid: &str,
        now: &Result<Object, Error>,
    ) -> Self {
        match now.as_ref().map(Object::uid) {
            Ok(Some(live)) if live != uid => Self::replaced(),
            Err(unread) if matches!(unread.cause(), Error::NotFound { .. }) => {
                Self::unread(actor, unread)
            }
            Ok(_) | Err(_) => Self::refused(actor, seat, error),
        }
    }
}

struct Asked {
    row: ObjectRow,
    seat: Seat,
}

struct Found {
    kind: ObjectKind,
    owner: Option<Owner>,
}

async fn asked(db: &Db, ids: &[String]) -> Result<Vec<Asked>> {
    let mut rows = Vec::with_capacity(ids.len());
    let mut met = BTreeSet::new();
    for (place, id) in ids.iter().enumerate() {
        let row = ObjectRow::parse(id)
            .map_err(|error| KeelError::validation(error.key()).field(format!("ids[{place}]")))?;
        if !DELETED.contains(&known(&row.address)) {
            return Err(unfit(&row.address));
        }
        if met.insert(id.as_str()) {
            rows.push(row);
        }
    }
    let mut gates: BTreeMap<String, Gate> = BTreeMap::new();
    let mut asked = Vec::with_capacity(rows.len());
    for row in rows {
        let cluster = row.address.cluster.to_string();
        let gate = match gates.get(&cluster) {
            Some(gate) => gate.clone(),
            None => {
                let gate = Gate::read(db, row.address.cluster).await?;
                gates.insert(cluster, gate.clone());
                gate
            }
        };
        asked.push(Asked {
            seat: Seat::new(row.address.clone(), gate),
            row,
        });
    }
    Ok(asked)
}

async fn sites(actor: &Actor, asked: &[Asked]) -> Result<Vec<Arc<Site>>> {
    let until = Instant::now() + LIMIT;
    let mut open: BTreeMap<&str, Arc<Site>> = BTreeMap::new();
    let mut sites = Vec::with_capacity(asked.len());
    for asked in asked {
        let permitted = asked.seat.operable(&DELETED)?;
        let cluster = asked.seat.cluster();
        let site = match open.get(cluster) {
            Some(site) => Arc::clone(site),
            None => {
                let site = Arc::new(Site::open(actor, cluster, permitted, until).await?);
                open.insert(cluster, Arc::clone(&site));
                site
            }
        };
        sites.push(site);
    }
    Ok(sites)
}

async fn closed<'s>(rows: &[(&'s Seat, &'s Site)], until: Instant) -> Option<&'s Seat> {
    let &(seat, site) = rows.first()?;
    if !withholds_kind(&site.client, probe::DELETE, &seat.address, until).await {
        return None;
    }
    for &(seat, site) in rows {
        if withholds_object(&site.client, probe::DELETE, &seat.address, until).await {
            return Some(seat);
        }
    }
    None
}

async fn permitted(steps: &[(&Asked, Arc<Site>)], until: Instant) -> Result<()> {
    let mut places: BTreeMap<_, Vec<(&Seat, &Site)>> = BTreeMap::new();
    for (asked, site) in steps {
        let seat = &asked.seat;
        let ObjectAddress {
            kind, namespace, ..
        } = &seat.address;
        places
            .entry((seat.cluster(), kind.resource(), namespace))
            .or_default()
            .push((seat, site.as_ref()));
    }
    let places: Vec<Vec<(&Seat, &Site)>> = places.into_values().collect();
    for part in places.chunks(AT_ONCE) {
        let mut going = Vec::with_capacity(part.len());
        for rows in part {
            going.push(closed(rows, until));
        }
        if let Some(seat) = join_all(going).await.into_iter().flatten().next() {
            return Err(seat.refusal());
        }
    }
    Ok(())
}

async fn looked(
    actor: &Actor,
    asked: &Asked,
    site: &Site,
    until: Instant,
    last: Instant,
) -> Result<Found, Kept> {
    let live = within(until, asked.seat.live(&site.client))
        .await
        .map_err(|error| Kept::unread(actor, &error))?;
    if live.uid() != Some(asked.row.uid.as_str()) {
        return Err(Kept::replaced());
    }
    let owner = site.owner(actor, &live, last).await;
    Ok(Found {
        kind: live.kind().clone(),
        owner: owner.map_err(Kept::unsent)?,
    })
}

struct Sweep {
    actor: Actor,
    asked: Vec<Asked>,
    managed: bool,
}

impl Sweep {
    async fn run(self) -> Result<Swept> {
        let started = Instant::now();
        let sites = match self.ready().await {
            Ok(sites) => sites,
            Err(error) => {
                for asked in &self.asked {
                    self.tell(asked, Map::new(), Some(&error), started);
                }
                return Err(error);
            }
        };
        let steps: Vec<(&Asked, Arc<Site>)> = self.asked.iter().zip(sites).collect();
        let mut kept = Vec::with_capacity(steps.len());
        for part in steps.chunks(AT_ONCE) {
            let mut going = Vec::with_capacity(part.len());
            for (asked, site) in part {
                going.push(self.one(asked, site, started + WHOLE));
            }
            kept.extend(join_all(going).await);
        }
        let ended: Vec<(&Asked, Option<Kept>)> = self.asked.iter().zip(kept).collect();
        let stale: Vec<&ObjectAddress> = ended
            .iter()
            .filter(|(_, kept)| kept.as_ref().is_none_or(|kept| kept.fate.is_news()))
            .map(|(asked, _)| &asked.seat.address)
            .collect();
        announce(&self.actor, &stale).await;
        Ok(self.answer(&ended))
    }

    async fn ready(&self) -> Result<Vec<Arc<Site>>> {
        self.actor.may_write(DELETE)?;
        sites(&self.actor, &self.asked).await
    }

    async fn one(&self, asked: &Asked, site: &Site, last: Instant) -> Option<Kept> {
        let started = Instant::now();
        let mut told = Map::new();
        let kept = self.attempt(asked, site, last, &mut told).await.err();
        let error = kept.as_ref().map(|kept| &kept.error);
        self.tell(asked, told, error, started);
        kept
    }

    async fn attempt(
        &self,
        asked: &Asked,
        site: &Site,
        last: Instant,
        told: &mut Map<String, Value>,
    ) -> Result<(), Kept> {
        let (actor, address) = (&self.actor, &asked.seat.address);
        if Instant::now() >= last {
            return Err(Kept::unsent(actor.unsent(ERROR_TIMEOUT)));
        }
        let Some(_lane) = Lane::take(&actor.lanes, &address.to_string()) else {
            return Err(Kept::unsent(KeelError::conflict(ERROR_BUSY)));
        };
        let found = looked(actor, asked, site, Instant::now() + LIMIT, last).await?;
        if let Some(owner) = &found.owner {
            told.insert(MANAGED.to_owned(), json!(manager(owner.tool)));
            if !self.managed {
                return Err(Kept {
                    fate: Fate::Managed,
                    error: unagreed(owner),
                });
            }
        }
        if !asked.seat.holds(&actor.db).await.map_err(Kept::unsent)? {
            let changed = KeelError::conflict(workload_actions::ERROR_CHANGED);
            return Err(Kept::unsent(changed));
        }
        let (namespace, uid) = (address.namespace.as_ref(), asked.row.uid.as_str());
        let sent = site
            .client
            .delete(&found.kind, namespace, &address.name, uid);
        let answered = timeout(ANSWER, sent)
            .await
            .unwrap_or(Err(Error::Timeout { sent: true }));
        match answered {
            Ok(()) => Ok(()),
            Err(error @ Error::Conflict { .. }) => {
                let until = Instant::now() + LIMIT;
                let now = within(until, asked.seat.live(&site.client)).await;
                Err(Kept::conflicting(actor, &asked.seat, &error, uid, &now))
            }
            Err(error) => Err(Kept::refused(actor, &asked.seat, &error)),
        }
    }

    fn tell(
        &self,
        asked: &Asked,
        told: Map<String, Value>,
        error: Option<&KeelError>,
        started: Instant,
    ) {
        let mut params = asked.seat.named();
        params.insert("uid".to_owned(), json!(asked.row.uid));
        params.extend(told);
        let subject = asked.seat.address.to_string();
        self.actor.tell(DELETE, &subject, params, error, started);
    }

    fn answer(&self, ended: &[(&Asked, Option<Kept>)]) -> Swept {
        let results: Vec<Ended> = ended
            .iter()
            .map(|(asked, kept)| {
                let address = &asked.seat.address;
                let namespace = address.namespace.as_ref();
                Ended {
                    id: asked.row.to_string(),
                    object: address.to_string(),
                    kind: kind_of(address),
                    namespace: namespace.map(|namespace| namespace.as_str().to_owned()),
                    name: address.name.as_str().to_owned(),
                    outcome: kept.as_ref().map_or(Fate::Deleted, |kept| kept.fate),
                    error: kept.as_ref().map(|kept| kept.error.key().to_owned()),
                    reason: kept.as_ref().map(|kept| why(&self.actor, &kept.error)),
                }
            })
            .collect();
        Swept {
            deleted: ended.iter().filter(|(_, kept)| kept.is_none()).count(),
            notices: ended
                .iter()
                .filter_map(|(asked, kept)| {
                    let kept = kept.as_ref()?;
                    Some(line(&self.actor, &asked.seat.address, &kept.error))
                })
                .collect(),
            results,
        }
    }
}

pub(crate) fn why(actor: &Actor, error: &KeelError) -> String {
    actor.said(error.key(), &Value::Object(error.params().clone()))
}

pub(crate) fn shown(address: &ObjectAddress) -> String {
    let name = label(address.name.as_str());
    match &address.namespace {
        Some(namespace) => format!("{} {namespace}/{name}", kind_of(address)),
        None => format!("{} {name}", kind_of(address)),
    }
}

fn line(actor: &Actor, address: &ObjectAddress, error: &KeelError) -> String {
    let params = json!({ "object": shown(address), "reason": why(actor, error) });
    actor.said("kube.object.delete.line", &params)
}

fn delete(lanes: &Arc<Lanes>) -> FunctionDef {
    let lanes = Arc::clone(lanes);
    function::<ObjectDelete, Swept>(DELETE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, DELETE)
        .key("ids")
        .unowned()
        .handler(move |call: Call<ObjectDelete>| {
            let lanes = Arc::clone(&lanes);
            async move {
                let params = call.params();
                let sweep = Sweep {
                    asked: asked(call.db(), &params.ids).await?,
                    actor: Actor::of(&call, lanes)?,
                    managed: params.managed,
                };
                tokio::spawn(async move { sweep.run().await })
                    .await
                    .map_err(|error| KeelError::internal("keel.error.internal").source(error))?
            }
        })
}

fn preview(lanes: &Arc<Lanes>) -> FunctionDef {
    let lanes = Arc::clone(lanes);
    function::<ObjectDeletePreview, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, DELETE)
        .key("ids")
        .unowned()
        .handler(move |call: Call<ObjectDeletePreview>| {
            let lanes = Arc::clone(&lanes);
            async move {
                let actor = Actor::of(&call, lanes)?;
                let asked = asked(call.db(), &call.params().ids).await?;
                let sites = sites(&actor, &asked).await?;
                let until = Instant::now() + LIMIT;
                let steps: Vec<(&Asked, Arc<Site>)> = asked.iter().zip(sites).collect();
                let looking = async {
                    let mut found = Vec::with_capacity(steps.len());
                    for part in steps.chunks(AT_ONCE) {
                        let mut going = Vec::with_capacity(part.len());
                        for (asked, site) in part {
                            going.push(looked(&actor, asked, site, until, until));
                        }
                        found.extend(join_all(going).await);
                    }
                    Ok::<_, KeelError>(found)
                };
                let (found, ()) = tokio::try_join!(looking, permitted(&steps, until))?;
                Ok(previewed(&actor, &asked, &found))
            }
        })
}

fn previewed(actor: &Actor, asked: &[Asked], found: &[Result<Found, Kept>]) -> ConfirmPreview {
    let said =
        |part: &str, params: &Value| actor.said(&format!("kube.object.delete.{part}"), params);
    let (mut apart, mut together) = (Vec::new(), Vec::new());
    let mut is_managed = false;
    for (asked, found) in asked.iter().zip(found) {
        let address = &asked.seat.address;
        match found {
            Ok(Found { owner: None, .. }) => {
                apart.push(shown(address));
                together.push(shown(address));
            }
            Ok(Found {
                owner: Some(owner), ..
            }) => {
                is_managed = true;
                let params = json!({
                    "object": shown(address),
                    "manager": manager(owner.tool),
                    "name": label(&owner.name),
                });
                apart.push(said("stays", &params));
                together.push(said("returns", &params));
            }
            Err(kept) => {
                let line = line(actor, address, &kept.error);
                apart.push(line.clone());
                together.push(line);
            }
        }
    }
    let title = match asked {
        [one] => {
            let name = label(one.seat.address.name.as_str());
            said("title", &json!({ "name": name }))
        }
        many => said("title_many", &json!({ "count": many.len() })),
    };
    let pods = asked.iter().all(|asked| asked.seat.is(&[POD]));
    let text = said(if pods { "text_pods" } else { "text" }, &json!({}));
    let agreed = |part: &str| is_managed.then(|| said(part, &json!({})));
    let status = is_managed.then_some(NoteTone::Warning);
    ConfirmPreview {
        title: Some(title),
        banner: agreed("kept"),
        banner_status: status,
        text: Some(text.clone()),
        items: apart,
        option: agreed("anyway").map(|label| ConfirmOption {
            param: MANAGED.to_owned(),
            label,
            hint: None,
            always: false,
            content: ConfirmContent {
                banner: agreed("undone"),
                banner_status: status,
                text: Some(text),
                items: together,
            },
        }),
        ..ConfirmPreview::default()
    }
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectsChanged")]
struct Changed {
    cluster: Id,
    kind: String,
    objects: Vec<String>,
}

fn changed() -> FunctionDef {
    function::<Changed, Changed>(CHANGED)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Changed>| async move {
            call.emit(CHANGED, call.params())?;
            Ok(call.params().clone())
        })
}

pub(crate) fn register(r: &mut Registrar, lanes: &Arc<Lanes>) {
    r.function(delete(lanes))
        .function(preview(lanes))
        .function(changed());
}
