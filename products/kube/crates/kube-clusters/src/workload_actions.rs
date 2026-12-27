use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};
use keel::sdk::serde_json::Map;
use keel::sdk::system::{
    AuditEvent, AuditOutcome, AuditSink, CallExt, Caller, CallerOptions, Client as Visitor, Texts,
};
use keel::sdk::tokio;
use keel::sdk::tokio::time::{Instant, timeout};
use keel::types::CallError;
use keel_kube_client::ownership::{Owner, Tool};
use keel_kube_client::status;
use keel_kube_client::{Client, Error, Kind as WorkloadKind, Name, Outcome, Scope, Workload};

use crate::access::is_withheld;
use crate::api::Clusters;
use crate::managers::owned;
use crate::poll::Herald;
use crate::snapshots::Sheets;
use crate::workload;
use crate::workload_page::{self, ERROR_GONE, LIMIT, Place, clean, label, opened, within};
use crate::workload_refusal::{self, REASONS};
use crate::workload_yaml::{self, Draft, Edit, Pen, Target};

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
pub(crate) const AGREED: &str = "agreed";
pub(crate) const RISKS: &str = "risks";
const POD: &str = "pod";
const POD_KIND: &str = "pod";
const NUMBER: &str = "number";
pub(crate) const REASON: &str = "reason";
pub(crate) const STATUS: &str = "status";
pub(crate) const ERROR_KIND: &str = "kube.workload.error.kind";
const ERROR_BUSY: &str = "kube.workload.error.busy";
pub(crate) const ERROR_CHANGED: &str = "kube.workload.error.changed";
const ERROR_MANAGED: &str = "kube.workload.error.managed";
const ERROR_SOURCE: &str = "kube.workload.error.source";
const ERROR_POD: &str = "kube.workload.error.pod";
const ERROR_POD_CHANGED: &str = "kube.workload.error.pod_changed";
const ERROR_UNAGREED: &str = "kube.workload.error.yaml_unagreed";
const ERROR_VERSION: &str = "kube.workload.error.version";
const ERROR_VERSION_CURRENT: &str = "kube.workload.error.version_current";
const ERROR_NOT_SENT: &str = "kube.workload.error.not_sent";
pub(crate) const ERROR_REFUSED: &str = "kube.workload.error.refused";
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
    Yaml { edit: Edit, agreed: bool },
}

impl Act {
    fn fits(&self, kind: WorkloadKind) -> bool {
        match self {
            Self::Restart => Offer::Restart.fits(kind),
            Self::Scale(_) => Offer::Scale.fits(kind),
            Self::DeletePod { .. } => Offer::DeletePod.fits(kind),
            Self::Rollback(_) => Offer::Rollback.fits(kind),
            Self::Yaml { .. } => true,
        }
    }

    fn function(&self) -> &'static str {
        match self {
            Self::Restart => RESTART,
            Self::Scale(_) => SCALE,
            Self::DeletePod { .. } => DELETE_POD,
            Self::Rollback(_) => ROLLBACK,
            Self::Yaml { .. } => workload_yaml::APPLY,
        }
    }

    fn told(&self) -> Map<String, Value> {
        let (key, value) = match self {
            Self::Restart => return Map::new(),
            Self::Scale(replicas) => ("to", json!(replicas)),
            Self::DeletePod { pod, .. } => (POD, json!(pod.as_str())),
            Self::Rollback(number) => ("to", json!(number)),
            Self::Yaml { agreed, .. } => (AGREED, json!(agreed)),
        };
        Map::from_iter([(key.to_owned(), value)])
    }

    fn rewrites_the_source(&self) -> bool {
        matches!(self, Self::Scale(_) | Self::Rollback(_) | Self::Yaml { .. })
    }

    async fn send(&self, client: &Client, place: &Place) -> Result<(), Error> {
        let (kind, namespace, name) = (place.kind, &place.namespace, &place.name);
        match self {
            Self::Restart => client.restart(kind, namespace, name).await,
            Self::Scale(replicas) => client.scale(kind, namespace, name, *replicas).await,
            Self::DeletePod { pod, uid } => client.delete_pod(namespace, pod, uid).await,
            Self::Rollback(number) => client.rollback(kind, namespace, name, *number).await,
            Self::Yaml { .. } => Err(Error::Invalid {
                status: None,
                fields: Vec::new(),
                text: "the object to write is missing".to_owned(),
            }),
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
    #[serde(default)]
    agreed: bool,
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

pub(crate) struct Lanes {
    taken: Mutex<BTreeSet<String>>,
    pub sheets: Arc<Sheets>,
}

impl Lanes {
    pub(crate) fn new(sheets: Arc<Sheets>) -> Self {
        Self {
            taken: Mutex::default(),
            sheets,
        }
    }

    fn forget_pods(&self, cluster: &str, error: Option<&KeelError>) {
        if landed(error) {
            self.sheets.forget(cluster, POD_KIND);
        }
    }
}

pub(crate) fn landed(error: Option<&KeelError>) -> bool {
    error.is_none_or(|error| error.key() == ERROR_LOST)
}

pub(crate) struct Lane {
    lanes: Arc<Lanes>,
    id: String,
}

impl Lane {
    pub(crate) fn take(lanes: &Arc<Lanes>, id: &str) -> Option<Self> {
        lanes
            .taken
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
            .taken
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
                let act = Act::Yaml {
                    edit: Edit {
                        version: params.version.clone(),
                        text: params.text.clone(),
                    },
                    agreed: params.agreed,
                };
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
        actor: Actor::of(call, lanes)?,
        managed,
        act,
    };
    let id = *id;
    tokio::spawn(async move { desk.run(id).await })
        .await
        .map_err(|error| KeelError::internal("keel.error.internal").source(error))?
}

pub(crate) struct Actor {
    pub db: Db,
    pub clusters: Arc<dyn Clusters>,
    pub lanes: Arc<Lanes>,
    clock: Arc<dyn Clock>,
    caller: Arc<dyn Caller>,
    texts: Arc<dyn Texts>,
    sink: Option<Arc<dyn AuditSink>>,
    principal: Principal,
    visitor: Option<Visitor>,
    request_id: String,
}

impl Actor {
    pub(crate) fn of<P>(call: &Call<P>, lanes: Arc<Lanes>) -> Result<Self> {
        Ok(Self {
            db: call.db().clone(),
            clusters: call.require::<dyn Clusters>()?,
            lanes,
            clock: call.require::<dyn Clock>()?,
            caller: call.require::<dyn Caller>()?,
            texts: call.require::<dyn Texts>()?,
            sink: call.require::<dyn AuditSink>().ok(),
            principal: call.principal().clone(),
            visitor: call.client().cloned(),
            request_id: call.request_id().to_owned(),
        })
    }

    pub(crate) fn may_write(&self, function: &str) -> Result<()> {
        if self.principal.scope.admits_write() {
            Ok(())
        } else {
            Err(KeelError::forbidden(READ_ONLY).param("function", function))
        }
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    pub(crate) fn herald(&self) -> Herald {
        Herald {
            caller: Arc::clone(&self.caller),
            principal: self.principal.clone(),
            request_id: self.request_id.clone(),
        }
    }

    pub(crate) async fn announce(&self, function: &str, params: Value) {
        let options = CallerOptions {
            request_id: Some(self.request_id.clone()),
            task: None,
        };
        let about = params.to_string();
        let announced = self
            .caller
            .call(self.principal.clone(), function, params, options)
            .await;
        if let Err(error) = announced {
            tracing::warn!(function, about, error = %error, "a change in a cluster was not announced");
        }
    }

    pub(crate) fn tell(
        &self,
        function: &str,
        subject: &str,
        mut params: Map<String, Value>,
        error: Option<&KeelError>,
        started: Instant,
    ) {
        let outcome = match error {
            None => AuditOutcome::Committed,
            Some(error) => AuditOutcome::Failed {
                error: without_words(error, &mut params),
            },
        };
        let params = Value::Object(params);
        let Some(sink) = &self.sink else {
            tracing::warn!(
                function,
                about = %params,
                "something in a cluster was acted on and there is no audit to name it"
            );
            return;
        };
        sink.record(AuditEvent {
            request_id: self.request_id.clone(),
            function: function.to_owned(),
            module: crate::MODULE.id.to_owned(),
            mode: Mode::Write,
            principal: self.principal.clone(),
            client: self.visitor.clone(),
            subject: Some(subject.to_owned()),
            params,
            result: None,
            nodes: Vec::new(),
            outcome,
            at: self.clock.now(),
            elapsed: started.elapsed(),
        });
    }

    pub(crate) fn unread(&self, error: &Error) -> KeelError {
        match error.cause() {
            Error::NotFound { .. } => KeelError::not_found(ERROR_GONE),
            _ => self.unsent(&workload_page::fault(error)),
        }
    }

    pub(crate) fn unsent(&self, key: &str) -> KeelError {
        KeelError::unavailable(ERROR_NOT_SENT).param("reason", self.words(key))
    }

    pub(crate) fn failed(&self, error: &Error, gone: &str) -> KeelError {
        let refused = |reason: String| {
            KeelError::conflict(ERROR_REFUSED)
                .param(REASON, reason)
                .param(STATUS, json!(error.status()))
        };
        match (error.outcome(), error.cause()) {
            (Outcome::Lost, _) => KeelError::conflict(ERROR_LOST),
            (Outcome::NotSent, _) => self.unread(error),
            (Outcome::Refused, Error::NotFound { .. }) => KeelError::not_found(gone),
            (Outcome::Refused, Error::Conflict { text } | Error::Invalid { text, .. }) => {
                refused(clean(text))
            }
            (Outcome::Refused, _) => refused(self.words(&workload_page::fault(error))),
        }
    }

    pub(crate) fn words(&self, key: &str) -> String {
        self.said(key, &json!({}))
    }

    pub(crate) fn said(&self, key: &str, params: &Value) -> String {
        self.texts
            .text(&self.principal.lang, key, params)
            .unwrap_or_else(|| key.to_owned())
    }
}

fn without_words(error: &KeelError, params: &mut Map<String, Value>) -> CallError {
    let mut told = error.to_call_error();
    if [ERROR_REFUSED, workload_refusal::ERROR_REFUSED].contains(&error.key()) {
        for words in [REASON, REASONS] {
            told.params.shift_remove(words);
        }
        if let Some(status) = told.params.get(STATUS) {
            params.insert(STATUS.to_owned(), status.clone());
        }
    }
    told
}

struct Desk {
    place: Place,
    actor: Actor,
    managed: bool,
    act: Act,
}

impl Desk {
    async fn run(self, id: Id) -> Result<Done> {
        let started = Instant::now();
        let mut told = self.act.told();
        if let Err(refused) = self.actor.may_write(self.act.function()) {
            self.tell(told, Some(&refused), started);
            return Err(refused);
        }
        let Some(_lane) = Lane::take(&self.actor.lanes, &self.place.row.id) else {
            let busy = KeelError::conflict(ERROR_BUSY);
            self.tell(told, Some(&busy), started);
            return Err(busy);
        };
        let ended = self.attempt(&mut told).await;
        let error = ended.as_ref().err();
        self.tell(told, error, started);
        let cluster = &self.place.cluster.id;
        self.actor.lanes.forget_pods(cluster, error);
        let client = ended?;
        let done = self.settle(&client).await;
        self.actor.announce(CHANGED, json!({ "id": id })).await;
        Ok(done)
    }

    async fn attempt(&self, told: &mut Map<String, Value>) -> Result<Client> {
        let place = &self.place;
        if !self.act.fits(place.kind) {
            return Err(KeelError::conflict(ERROR_KIND).param("kind", place.kind.as_str()));
        }
        let permitted = place.operable().map_err(|key| closed(place, key))?;
        let draft = match &self.act {
            Act::Yaml { edit, .. } => Some(edit.read().await?),
            _ => None,
        };
        let until = Instant::now() + LIMIT;
        let (db, clusters) = (&self.actor.db, self.actor.clusters.as_ref());
        let client = opened(clusters, db, &place.cluster.id, until)
            .await?
            .map_err(|key| self.actor.unsent(&key))?;
        let live = within(
            until,
            client.workload(place.kind, &place.namespace, &place.name),
        )
        .await
        .map_err(|error| self.actor.unread(&error))?;
        if self.act.rewrites_the_source()
            && let Some(owner) = self.owner(&client, &live, &permitted, until).await?
        {
            told.insert(MANAGED.to_owned(), json!(manager(owner.tool)));
            if !self.managed {
                return Err(KeelError::validation(ERROR_MANAGED)
                    .field(MANAGED)
                    .param("manager", manager(owner.tool))
                    .param("name", label(&owner.name)));
            }
        }
        if let (Act::Yaml { edit, agreed }, Some(draft)) = (&self.act, &draft) {
            self.write(&client, edit, *agreed, draft, until, told)
                .await?;
            return Ok(client);
        }
        self.aim(&client, &live, until, told).await?;
        if !place.stands(&self.actor.db).await? {
            return Err(KeelError::conflict(ERROR_CHANGED));
        }
        match timeout(ANSWER, self.act.send(&client, place))
            .await
            .unwrap_or(Err(Error::Timeout { sent: true }))
        {
            Ok(()) => Ok(client),
            Err(error) => Err(self.failed(&error)),
        }
    }

    async fn write(
        &self,
        client: &Client,
        edit: &Edit,
        agreed: bool,
        draft: &Draft,
        until: Instant,
        told: &mut Map<String, Value>,
    ) -> Result<()> {
        let place = &self.place;
        let live = within(until, client.get(place.kind, &place.namespace, &place.name))
            .await
            .map_err(|error| self.actor.unread(&error))?;
        let sent = draft.over(&live, &edit.version)?;
        let (paths, total) = workload_yaml::changed(&live, &sent);
        told.insert("fields".to_owned(), json!(paths));
        told.insert("fieldsTotal".to_owned(), json!(total));
        let codes: BTreeSet<_> = workload_yaml::risks(&live, &sent)
            .into_iter()
            .map(|risk| risk.code)
            .collect();
        if !codes.is_empty() {
            told.insert(RISKS.to_owned(), json!(codes));
            if !agreed {
                return Err(KeelError::conflict(ERROR_UNAGREED));
            }
        }
        if !place.stands(&self.actor.db).await? {
            return Err(KeelError::conflict(ERROR_CHANGED));
        }
        let pen = Pen {
            client,
            db: &self.actor.db,
            place,
            draft,
            version: &edit.version,
            dry: false,
        };
        pen.put(live, sent)
            .await
            .map(drop)
            .map_err(|miss| miss.told(|key| self.actor.words(key), |error| self.failed(error)))
    }

    async fn owner(
        &self,
        client: &Client,
        live: &Workload,
        permitted: &Scope,
        until: Instant,
    ) -> Result<Option<Owner>> {
        owned(client, live, permitted, until)
            .await
            .map_err(|doubt| doubt.refusal(&self.actor, ERROR_SOURCE))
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
            Act::Restart | Act::Yaml { .. } => Ok(()),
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
                .map_err(|error| self.actor.unread(&error))?;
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
                .map_err(|error| self.actor.unread(&error))?;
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

    fn failed(&self, error: &Error) -> KeelError {
        if let Some(withheld) = self.place.withheld().filter(|_| is_withheld(error)) {
            return withheld;
        }
        let gone = match self.act {
            Act::DeletePod { .. } => ERROR_POD,
            Act::Restart | Act::Scale(_) | Act::Rollback(_) | Act::Yaml { .. } => ERROR_GONE,
        };
        self.actor.failed(error, gone)
    }

    fn tell(&self, told: Map<String, Value>, error: Option<&KeelError>, started: Instant) {
        let mut params = self.place.named();
        params.extend(told);
        let (function, subject) = (self.act.function(), &self.place.row.id);
        self.actor.tell(function, subject, params, error, started);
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
            .exec(&self.actor.db)
            .await;
        if let Err(error) = stored {
            tracing::error!(workload = place.row.id, error = %error, "the state of a workload was not stored after an action");
        }
        done
    }

    fn fresh(&self, live: &Workload) -> (workload::ActiveModel, Done) {
        let now = self.actor.clock.now();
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
            Act::Restart | Act::DeletePod { .. } | Act::Rollback(_) | Act::Yaml { .. } => {
                row.wanted
            }
        };
        let change = workload::ActiveModel {
            wanted: Set(wanted),
            status: Set(PROGRESS.to_owned()),
            changed_at: Set(Some(self.actor.clock.now())),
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
    barred(&place.cluster.name, place.namespace.as_str(), key)
}

pub(crate) fn barred(cluster: &str, namespace: &str, key: &str) -> KeelError {
    KeelError::forbidden(key)
        .param("cluster", cluster)
        .param("namespace", namespace)
}

pub(crate) fn manager(tool: Tool) -> &'static str {
    match tool {
        Tool::FluxKustomization | Tool::FluxRelease => "Flux",
        Tool::ArgoApplication => "Argo CD",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster;
    use crate::snapshots::{Key, Sheet};

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn the_pods_are_read_again_after_an_action_that_may_have_reached_the_cluster() {
        let sheets = Arc::new(Sheets::default());
        let lanes = Lanes::new(Arc::clone(&sheets));
        let row = cluster::sample("work");
        let key = || Key::new(&row, "kube.pod.list", [(POD_KIND, &Scope::All)].into_iter());
        for (error, is_kept) in [
            (None, false),
            (Some(ERROR_LOST), false),
            (Some(ERROR_REFUSED), true),
        ] {
            let read = sheets.read(key(), |_| async {
                Ok(Sheet::new(Vec::new(), false, Vec::new()))
            });
            assert!(read.await.is_ok());
            let refusal = error.map(KeelError::conflict);
            lanes.forget_pods(&row.id, refusal.as_ref());
            assert_eq!(sheets.fresh(&key()).is_some(), is_kept, "{error:?}");
        }
    }
}
