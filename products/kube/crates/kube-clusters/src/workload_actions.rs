use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};
use keel::sdk::serde_json::Map;
use keel::sdk::system::{
    AuditEvent, AuditOutcome, AuditSink, CallExt, Caller, CallerOptions, Client as Visitor, Texts,
};
use keel::sdk::tokio;
use keel::sdk::tokio::time::{Instant, timeout};
use keel_kube_client::ownership::{Owner, Tool};
use keel_kube_client::status;
use keel_kube_client::{
    Client, Error, Kind as WorkloadKind, Name, Object, Outcome, Scope, Workload,
};

use crate::api::Clusters;
use crate::workload;
use crate::workload_page::{
    self, Doubt, ERROR_GONE, LIMIT, Place, clean, label, opened, owned, within,
};
use crate::workload_refusal;
use crate::workload_yaml::{self, Draft, Edit};

pub(crate) const RESTART: &str = "kube.workload.restart";
pub(crate) const SCALE: &str = "kube.workload.scale";
const DELETE_POD: &str = "kube.workload.pod.delete";
const ROLLBACK: &str = "kube.workload.rollback";
const CHANGED: &str = "kube.workload.changed";
const OPERATE: &str = "kube.workload.operate";
pub(crate) const READ_ONLY: &str = "keel.error.token_read_only";
const REPLICAS_MAX: u16 = 1000;
const NAME_MAX: usize = 253;
const UID_MAX: usize = 128;
pub(crate) const ANSWER: Duration = Duration::from_secs(60);
pub(crate) const AGAIN: Duration = Duration::from_secs(5);
const PROGRESS: &str = "progress";
const MANAGED: &str = "managed";
const POD: &str = "pod";
const NUMBER: &str = "number";
const ERROR_KIND: &str = "kube.workload.error.kind";
const ERROR_BUSY: &str = "kube.workload.error.busy";
pub(crate) const ERROR_CHANGED: &str = "kube.workload.error.changed";
const ERROR_MANAGED: &str = "kube.workload.error.managed";
const ERROR_SOURCE: &str = "kube.workload.error.source";
const ERROR_POD: &str = "kube.workload.error.pod";
const ERROR_POD_CHANGED: &str = "kube.workload.error.pod_changed";
const ERROR_VERSION: &str = "kube.workload.error.version";
const ERROR_VERSION_CURRENT: &str = "kube.workload.error.version_current";
const ERROR_NOT_SENT: &str = "kube.workload.error.not_sent";
const ERROR_REFUSED: &str = "kube.workload.error.refused";
const ERROR_LOST: &str = "kube.workload.error.lost";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadOffer",
    rename_all = "snake_case"
)]
pub(crate) enum Offer {
    Restart,
    Scale,
    DeletePod,
    Rollback,
}

impl Offer {
    pub(crate) fn fits(self, kind: WorkloadKind) -> bool {
        match self {
            Self::Restart | Self::Rollback => matches!(
                kind,
                WorkloadKind::Deployment | WorkloadKind::StatefulSet | WorkloadKind::DaemonSet
            ),
            Self::Scale => matches!(kind, WorkloadKind::Deployment | WorkloadKind::StatefulSet),
            Self::DeletePod => true,
        }
    }

    pub(crate) fn of(kind: WorkloadKind) -> Vec<Self> {
        [Self::Restart, Self::Scale, Self::DeletePod, Self::Rollback]
            .into_iter()
            .filter(|offer| offer.fits(kind))
            .collect()
    }
}

enum Act {
    Restart,
    Scale(u16),
    DeletePod { pod: Name, uid: String },
    Rollback(i64),
    Yaml(Edit),
}

impl Act {
    fn fits(&self, kind: WorkloadKind) -> bool {
        match self {
            Self::Restart => Offer::Restart.fits(kind),
            Self::Scale(_) => Offer::Scale.fits(kind),
            Self::DeletePod { .. } => Offer::DeletePod.fits(kind),
            Self::Rollback(_) => Offer::Rollback.fits(kind),
            Self::Yaml(_) => true,
        }
    }

    fn function(&self) -> &'static str {
        match self {
            Self::Restart => RESTART,
            Self::Scale(_) => SCALE,
            Self::DeletePod { .. } => DELETE_POD,
            Self::Rollback(_) => ROLLBACK,
            Self::Yaml(_) => workload_yaml::APPLY,
        }
    }

    fn told(&self) -> Map<String, Value> {
        let (key, value) = match self {
            Self::Restart => return Map::new(),
            Self::Scale(replicas) => ("to", json!(replicas)),
            Self::DeletePod { pod, .. } => (POD, json!(pod.as_str())),
            Self::Rollback(number) => ("to", json!(number)),
            Self::Yaml(edit) => ("version", json!(label(&edit.version))),
        };
        Map::from_iter([(key.to_owned(), value)])
    }

    fn rewrites_the_source(&self) -> bool {
        matches!(self, Self::Scale(_) | Self::Rollback(_) | Self::Yaml(_))
    }

    async fn send(
        &self,
        client: &Client,
        place: &Place,
        written: Option<&Object>,
    ) -> Result<(), Error> {
        let (kind, namespace, name) = (place.kind, &place.namespace, &place.name);
        match self {
            Self::Restart => client.restart(kind, namespace, name).await,
            Self::Scale(replicas) => client.scale(kind, namespace, name, *replicas).await,
            Self::DeletePod { pod, uid } => client.delete_pod(namespace, pod, uid).await,
            Self::Rollback(number) => client.rollback(kind, namespace, name, *number).await,
            Self::Yaml(_) => match written {
                Some(object) => client.apply(object).await.map(drop),
                None => Err(Error::Invalid {
                    sent: false,
                    fields: Vec::new(),
                    text: "the object to write is missing".to_owned(),
                }),
            },
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct WorkloadRestart {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct WorkloadScale {
    id: Id,
    #[schemars(range(min = 0, max = REPLICAS_MAX))]
    replicas: u16,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "help": "kube.workload.help.managed" })))]
    managed: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct WorkloadPodDelete {
    id: Id,
    #[schemars(length(min = 1, max = NAME_MAX))]
    pod: String,
    #[schemars(length(min = 1, max = UID_MAX))]
    uid: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct WorkloadRollback {
    id: Id,
    number: i64,
    #[serde(default)]
    managed: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct WorkloadYamlApply {
    id: Id,
    #[schemars(length(min = 1, max = workload_yaml::VERSION_MAX))]
    version: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "maxLength" = workload_yaml::TEXT_MAX))]
    text: Secret,
    #[serde(default)]
    managed: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "WorkloadDone",
    rename_all = "camelCase"
)]
struct Done {
    id: String,
    status: String,
    ready: i32,
    wanted: i32,
    seen: bool,
}

#[derive(Default)]
pub(crate) struct Lanes(Mutex<BTreeSet<String>>);

struct Lane {
    lanes: Arc<Lanes>,
    id: String,
}

impl Lane {
    fn take(lanes: &Arc<Lanes>, id: &str) -> Option<Self> {
        lanes
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned())
            .then(|| Self {
                lanes: Arc::clone(lanes),
                id: id.to_owned(),
            })
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.lanes
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

pub(crate) fn restart(lanes: &Arc<Lanes>) -> FunctionDef {
    let lanes = Arc::clone(lanes);
    function::<WorkloadRestart, Done>(RESTART)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, OPERATE)
        .key("id")
        .unowned()
        .handler(move |call: Call<WorkloadRestart>| {
            let lanes = Arc::clone(&lanes);
            async move { perform(&call, lanes, &call.params().id, false, Act::Restart).await }
        })
}

pub(crate) fn scale(lanes: &Arc<Lanes>) -> FunctionDef {
    let lanes = Arc::clone(lanes);
    function::<WorkloadScale, Done>(SCALE)
        .kind(Kind::Form)
        .mode(Mode::Read)
        .access(Level::Admin, OPERATE)
        .key("id")
        .unowned()
        .ui(Form::new("kube.workload.scale.title")
            .read(workload_page::GET)
            .page("main", ["replicas", MANAGED])
            .submit("kube.workload.scale.submit"))
        .handler(move |call: Call<WorkloadScale>| {
            let lanes = Arc::clone(&lanes);
            async move {
                let params = call.params();
                let act = Act::Scale(params.replicas);
                perform(&call, lanes, &params.id, params.managed, act).await
            }
        })
}

pub(crate) fn delete_pod(lanes: &Arc<Lanes>) -> FunctionDef {
    let lanes = Arc::clone(lanes);
    function::<WorkloadPodDelete, Done>(DELETE_POD)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, OPERATE)
        .key("id")
        .unowned()
        .handler(move |call: Call<WorkloadPodDelete>| {
            let lanes = Arc::clone(&lanes);
            async move {
                let params = call.params();
                let act = Act::DeletePod {
                    pod: Name::parse(&params.pod)
                        .map_err(|_| KeelError::validation(ERROR_POD).field(POD))?,
                    uid: params.uid.clone(),
                };
                perform(&call, lanes, &params.id, false, act).await
            }
        })
}

pub(crate) fn rollback(lanes: &Arc<Lanes>) -> FunctionDef {
    let lanes = Arc::clone(lanes);
    function::<WorkloadRollback, Done>(ROLLBACK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, OPERATE)
        .key("id")
        .unowned()
        .handler(move |call: Call<WorkloadRollback>| {
            let lanes = Arc::clone(&lanes);
            async move {
                let params = call.params();
                let act = Act::Rollback(params.number);
                perform(&call, lanes, &params.id, params.managed, act).await
            }
        })
}

pub(crate) fn apply_yaml(lanes: &Arc<Lanes>) -> FunctionDef {
    let lanes = Arc::clone(lanes);
    function::<WorkloadYamlApply, Done>(workload_yaml::APPLY)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, workload_yaml::EDIT)
        .key("id")
        .unowned()
        .handler(move |call: Call<WorkloadYamlApply>| {
            let lanes = Arc::clone(&lanes);
            async move {
                let params = call.params();
                let act = Act::Yaml(Edit {
                    version: params.version.clone(),
                    text: params.text.clone(),
                });
                perform(&call, lanes, &params.id, params.managed, act).await
            }
        })
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "WorkloadChanged")]
struct Changed {
    id: Id,
}

pub(crate) fn changed() -> FunctionDef {
    function::<Changed, Changed>(CHANGED)
        .kind(Kind::Action)
        .access(Level::Admin, OPERATE)
        .key("id")
        .unowned()
        .internal()
        .handler(|call: Call<Changed>| async move {
            let id = call.params().id;
            call.emit(CHANGED, &json!({ "id": id }))?;
            Ok(Changed { id })
        })
}

async fn perform<P>(
    call: &Call<P>,
    lanes: Arc<Lanes>,
    id: &Id,
    managed: bool,
    act: Act,
) -> Result<Done> {
    let desk = Desk {
        place: Place::read(call.db(), id).await?,
        db: call.db().clone(),
        clusters: call.require::<dyn Clusters>()?,
        clock: call.require::<dyn Clock>()?,
        caller: call.require::<dyn Caller>()?,
        texts: call.require::<dyn Texts>()?,
        sink: call.require::<dyn AuditSink>().ok(),
        principal: call.principal().clone(),
        visitor: call.client().cloned(),
        request_id: call.request_id().to_owned(),
        lanes,
        managed,
        act,
    };
    let id = *id;
    tokio::spawn(async move { desk.run(id).await })
        .await
        .map_err(|error| KeelError::internal("keel.error.internal").source(error))?
}

struct Desk {
    place: Place,
    db: Db,
    clusters: Arc<dyn Clusters>,
    clock: Arc<dyn Clock>,
    caller: Arc<dyn Caller>,
    texts: Arc<dyn Texts>,
    sink: Option<Arc<dyn AuditSink>>,
    principal: Principal,
    visitor: Option<Visitor>,
    request_id: String,
    lanes: Arc<Lanes>,
    managed: bool,
    act: Act,
}

impl Desk {
    async fn run(self, id: Id) -> Result<Done> {
        let started = Instant::now();
        let mut told = self.act.told();
        if !self.principal.scope.admits_write() {
            let refused = KeelError::forbidden(READ_ONLY).param("function", self.act.function());
            self.tell(told, Some(&refused), started);
            return Err(refused);
        }
        let Some(_lane) = Lane::take(&self.lanes, &self.place.row.id) else {
            let busy = KeelError::conflict(ERROR_BUSY);
            self.tell(told, Some(&busy), started);
            return Err(busy);
        };
        let ended = self.attempt(&mut told).await;
        self.tell(told, ended.as_ref().err(), started);
        let client = ended?;
        let done = self.settle(&client).await;
        let options = CallerOptions {
            request_id: Some(self.request_id.clone()),
            task: None,
        };
        let announced = self
            .caller
            .call(
                self.principal.clone(),
                CHANGED,
                json!({ "id": id }),
                options,
            )
            .await;
        if let Err(error) = announced {
            tracing::warn!(workload = self.place.row.id, error = %error, "the change of a workload was not announced");
        }
        Ok(done)
    }

    async fn attempt(&self, told: &mut Map<String, Value>) -> Result<Client> {
        let place = &self.place;
        if !self.act.fits(place.kind) {
            return Err(KeelError::conflict(ERROR_KIND).param("kind", place.kind.as_str()));
        }
        let reading = place.operable().map_err(|key| closed(place, key))?;
        let draft = match &self.act {
            Act::Yaml(edit) => Some(edit.read().await?),
            _ => None,
        };
        let until = Instant::now() + LIMIT;
        let client = opened(self.clusters.as_ref(), &self.db, &place.cluster.id, until)
            .await?
            .map_err(|key| self.unsent(&key))?;
        let live = within(
            until,
            client.workload(place.kind, &place.namespace, &place.name),
        )
        .await
        .map_err(|error| self.unread(&error))?;
        if self.act.rewrites_the_source()
            && let Some(owner) = self.owner(&client, &live, &reading, until).await?
        {
            told.insert(MANAGED.to_owned(), json!(manager(owner.tool)));
            if !self.managed {
                return Err(KeelError::validation(ERROR_MANAGED)
                    .field(MANAGED)
                    .param("manager", manager(owner.tool))
                    .param("name", label(&owner.name)));
            }
        }
        let written = match (&self.act, draft) {
            (Act::Yaml(edit), Some(draft)) => {
                let object = self.compose(&client, edit, draft, until, told).await?;
                Some(object)
            }
            _ => {
                self.aim(&client, &live, until, told).await?;
                None
            }
        };
        if !place.stands(&self.db).await? {
            return Err(KeelError::conflict(ERROR_CHANGED));
        }
        match timeout(ANSWER, self.act.send(&client, place, written.as_ref()))
            .await
            .unwrap_or(Err(Error::Timeout { sent: true }))
        {
            Ok(()) => Ok(client),
            Err(error) => Err(written
                .as_ref()
                .and_then(|object| workload_refusal::refused(&error, object))
                .unwrap_or_else(|| self.failed(&error))),
        }
    }

    async fn compose(
        &self,
        client: &Client,
        edit: &Edit,
        draft: Draft,
        until: Instant,
        told: &mut Map<String, Value>,
    ) -> Result<Object> {
        let place = &self.place;
        let live = within(until, client.get(place.kind, &place.namespace, &place.name))
            .await
            .map_err(|error| self.unread(&error))?;
        let object = draft.over(&live, &edit.version)?;
        let (paths, total) = workload_yaml::changed(&live, &object);
        told.insert("fields".to_owned(), json!(paths));
        told.insert("fieldsTotal".to_owned(), json!(total));
        Ok(object)
    }

    async fn owner(
        &self,
        client: &Client,
        live: &Workload,
        reading: &Scope,
        until: Instant,
    ) -> Result<Option<Owner>> {
        match owned(client, live, reading, until).await {
            Ok(owner) => Ok(owner),
            Err(Doubt::Unread(error)) => Err(self.unread(&error)),
            Err(Doubt::Partial) => Err(KeelError::conflict(ERROR_SOURCE)),
        }
    }

    async fn aim(
        &self,
        client: &Client,
        live: &Workload,
        until: Instant,
        told: &mut Map<String, Value>,
    ) -> Result<()> {
        let place = &self.place;
        match &self.act {
            Act::Restart | Act::Yaml(_) => Ok(()),
            Act::Scale(_) => {
                told.insert("from".to_owned(), json!(live.wanted));
                Ok(())
            }
            Act::DeletePod { pod, uid } => {
                let pods = within(
                    until,
                    client.pods(place.kind, &place.namespace, &place.name),
                )
                .await
                .map_err(|error| self.unread(&error))?;
                let found = pods
                    .iter()
                    .find(|found| {
                        found.name == pod.as_str() && found.namespace == place.namespace.as_str()
                    })
                    .ok_or_else(|| KeelError::validation(ERROR_POD).field(POD))?;
                if found.uid == *uid {
                    Ok(())
                } else {
                    Err(KeelError::conflict(ERROR_POD_CHANGED).param("pod", pod.as_str()))
                }
            }
            Act::Rollback(number) => {
                let versions = within(
                    until,
                    client.history(place.kind, &place.namespace, &place.name),
                )
                .await
                .map_err(|error| self.unread(&error))?;
                if let Some(current) = versions.iter().find(|version| version.current) {
                    told.insert("from".to_owned(), json!(current.number));
                }
                match versions.iter().find(|version| version.number == *number) {
                    None => Err(KeelError::validation(ERROR_VERSION)
                        .field(NUMBER)
                        .param(NUMBER, *number)),
                    Some(version) if version.current => {
                        Err(KeelError::validation(ERROR_VERSION_CURRENT)
                            .field(NUMBER)
                            .param(NUMBER, *number))
                    }
                    Some(_) => Ok(()),
                }
            }
        }
    }

    fn unread(&self, error: &Error) -> KeelError {
        match error.cause() {
            Error::NotFound { .. } => KeelError::not_found(ERROR_GONE),
            _ => self.unsent(&workload_page::fault(error)),
        }
    }

    fn unsent(&self, key: &str) -> KeelError {
        KeelError::unavailable(ERROR_NOT_SENT).param("reason", self.words(key))
    }

    fn failed(&self, error: &Error) -> KeelError {
        match (error.outcome(), error.cause()) {
            (Outcome::Lost, _) => KeelError::conflict(ERROR_LOST),
            (Outcome::NotSent, _) => self.unread(error),
            (Outcome::Refused, Error::NotFound { .. }) => KeelError::not_found(match self.act {
                Act::DeletePod { .. } => ERROR_POD,
                Act::Restart | Act::Scale(_) | Act::Rollback(_) | Act::Yaml(_) => ERROR_GONE,
            }),
            (Outcome::Refused, Error::Conflict { text } | Error::Invalid { text, .. }) => {
                KeelError::conflict(ERROR_REFUSED).param("reason", clean(text))
            }
            (Outcome::Refused, _) => KeelError::conflict(ERROR_REFUSED)
                .param("reason", self.words(&workload_page::fault(error))),
        }
    }

    fn words(&self, key: &str) -> String {
        self.texts
            .text(&self.principal.lang, key, &json!({}))
            .unwrap_or_else(|| key.to_owned())
    }

    fn tell(&self, told: Map<String, Value>, error: Option<&KeelError>, started: Instant) {
        let mut params = self.place.named();
        params.extend(told);
        let params = Value::Object(params);
        let Some(sink) = &self.sink else {
            tracing::warn!(
                function = self.act.function(),
                workload = %params,
                "a workload was acted on and there is no audit to name it"
            );
            return;
        };
        sink.record(AuditEvent {
            request_id: self.request_id.clone(),
            function: self.act.function().to_owned(),
            module: crate::MODULE.id.to_owned(),
            mode: Mode::Write,
            principal: self.principal.clone(),
            client: self.visitor.clone(),
            subject: Some(self.place.row.id.clone()),
            params,
            result: None,
            outcome: match error {
                None => AuditOutcome::Committed,
                Some(error) => AuditOutcome::Failed {
                    error: error.to_call_error(),
                },
            },
            at: self.clock.now(),
            elapsed: started.elapsed(),
        });
    }

    async fn settle(&self, client: &Client) -> Done {
        let place = &self.place;
        let until = Instant::now() + AGAIN;
        let asked = client.workload(place.kind, &place.namespace, &place.name);
        let live = match within(until, asked).await {
            Ok(live) => Some(live),
            Err(error) => {
                tracing::warn!(workload = place.row.id, error = %error, "a workload was not read again after an action");
                None
            }
        };
        let (change, done) = match &live {
            Some(live) => self.fresh(live),
            None => self.expected(),
        };
        let stored = workload::Entity::update_many()
            .set(change)
            .filter(workload::Column::Id.eq(place.row.id.as_str()))
            .exec(&self.db)
            .await;
        if let Err(error) = stored {
            tracing::error!(workload = place.row.id, error = %error, "the state of a workload was not stored after an action");
        }
        done
    }

    fn fresh(&self, live: &Workload) -> (workload::ActiveModel, Done) {
        let now = self.clock.now();
        let status = status::of(live, &[], now).key();
        let images: Vec<String> = live.images.iter().map(|image| clean(image)).collect();
        let change = workload::ActiveModel {
            uid: Set(label(&live.uid)),
            ready: Set(live.ready),
            wanted: Set(live.wanted),
            status: Set(status.to_owned()),
            image: Set(images.first().cloned().unwrap_or_default()),
            images: Set(json!(images)),
            changed_at: Set(live.changed_at),
            seen_at: Set(now),
            ..workload::ActiveModel::default()
        };
        let done = Done {
            id: self.place.row.id.clone(),
            status: status.to_owned(),
            ready: live.ready,
            wanted: live.wanted,
            seen: true,
        };
        (change, done)
    }

    fn expected(&self) -> (workload::ActiveModel, Done) {
        let row = &self.place.row;
        let wanted = match &self.act {
            Act::Scale(replicas) => i32::from(*replicas),
            Act::Restart | Act::DeletePod { .. } | Act::Rollback(_) | Act::Yaml(_) => row.wanted,
        };
        let change = workload::ActiveModel {
            wanted: Set(wanted),
            status: Set(PROGRESS.to_owned()),
            changed_at: Set(Some(self.clock.now())),
            ..workload::ActiveModel::default()
        };
        let done = Done {
            id: row.id.clone(),
            status: PROGRESS.to_owned(),
            ready: row.ready,
            wanted,
            seen: false,
        };
        (change, done)
    }
}

pub(crate) fn closed(place: &Place, key: &str) -> KeelError {
    KeelError::forbidden(key)
        .param("cluster", place.cluster.name.as_str())
        .param("namespace", place.namespace.as_str())
}

fn manager(tool: Tool) -> &'static str {
    match tool {
        Tool::FluxKustomization | Tool::FluxRelease => "Flux",
        Tool::ArgoApplication => "Argo CD",
    }
}
