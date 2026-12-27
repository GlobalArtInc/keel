use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::future::join_all;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel::sdk::tokio;
use keel::sdk::tokio::time::{Instant, timeout};
use keel_kube_client::account::CustomKind;
use keel_kube_client::catalog::{self, Change};
use keel_kube_client::ownership::Owner;
use keel_kube_client::{
    Client, Discovery, Error, Kind as WorkloadKind, Namespace, NewObject, ObjectKind, ObjectName,
    Outcome, SecretText,
};

use crate::access::is_withheld;
use crate::api::{CLUSTER_PARAM, Clusters, NAMESPACES_PARAM};
use crate::clusters;
use crate::custom_kinds::{Declared, UNNAMED, Unfound};
use crate::object_actions::{
    AT_ONCE, ERROR_BUSY, ERROR_TIMEOUT, MANAGED, Seat, WHOLE, announce, shown, why,
};
use crate::object_draft::{self, Draft, KindName, OBJECTS_MAX};
use crate::object_facts::{NODE, Opening};
use crate::object_page::{ClusterView, RefusalView, stored};
use crate::object_place::{
    AddressKind, ERROR_KIND, Gate, KIND_PARAM, Making, ObjectAddress, Refusal, Spot,
};
use crate::object_risks::Risk;
use crate::poll::Poller;
use crate::samples;
use crate::secrets;
use crate::showing::{self, Showing};
use crate::workload_actions::{
    AGAIN, ANSWER, Actor, ERROR_REFUSED, Lane, Lanes, REASON, STATUS, manager,
};
use crate::workload_page::{LIMIT, fault, label, opened, within};
use crate::workload_refusal::{self, REASONS, denied, hushed};
use crate::workload_yaml::{TEXT_MAX, Target, aside, without_keys};

pub(crate) const CREATE: &str = "kube.object.create";
const START: &str = "kube.object.create.start";
const CHECK: &str = "kube.object.create.check";
const AGREED: &str = "agreed";
const NAMESPACE_PARAM: &str = "namespace";
const NAMESPACE_MAX: usize = 63;
const KIND_MAX: usize = 253;
const WARNING_CUT: usize = 300;
const NO_NAMESPACE: &str = "namespaces \"";
const PATH: &str = "path";
const PATH_API: &str = "apiVersion";
const PATH_KIND: &str = "kind";
const PATH_NAME: &str = "metadata.name";
const PATH_NAMESPACE: &str = "metadata.namespace";
const ERROR_ABSENT: &str = "kube.object.create.error.absent";
const ERROR_CHANGED: &str = "kube.object.create.error.changed";
const ERROR_DEFINITION: &str = "kube.object.create.error.definition";
const ERROR_EXISTS: &str = "kube.object.create.error.exists";
const ERROR_FORBIDDEN: &str = "kube.object.create.error.forbidden";
const ERROR_HOME: &str = "kube.object.create.error.home";
const ERROR_INTERNAL: &str = "keel.error.internal";
const ERROR_LATE: &str = "kube.object.create.error.late";
const ERROR_LIST: &str = "kube.object.create.error.list";
const ERROR_LOST: &str = "kube.object.create.error.lost";
const ERROR_NAME: &str = "kube.object.create.error.name";
const ERROR_NAMESPACE: &str = "kube.object.create.error.namespace";
const ERROR_NO_KIND: &str = "kube.object.create.error.no_kind";
const ERROR_NO_NAMESPACE: &str = "kube.object.create.error.no_namespace";
const ERROR_SILENT: &str = "kube.object.create.error.silent";
const ERROR_STOPPED: &str = "kube.object.create.error.stopped";
const ERROR_STOPPED_LOST: &str = "kube.object.create.error.stopped_lost";
const ERROR_TWICE: &str = "kube.object.create.error.twice";
const ERROR_UNAGREED: &str = "kube.object.create.error.unagreed";
const ERROR_UNCHECKED: &str = "kube.object.create.error.unchecked";
const ERROR_UNSENT: &str = "kube.object.create.error.unsent";
const ERROR_VERSION: &str = "kube.object.create.error.version";
const ERROR_WHOLE: &str = "kube.object.create.error.whole";
const OVERLOADED: &str = "kube.object.create.overloaded";
const TOO_MANY: u16 = 429;
const UNKNOWN_FIELD: &str = "kube.object.create.unknown_field";
const UNSPOKEN: &str = "kube.object.create.unspoken";
const WARNED: &str = "kube.object.create.warned";
const WRONG_TYPE: &str = "kube.object.create.wrong_type";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectCreateStart")]
struct CreateStart {
    cluster: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = KIND_MAX))]
    kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = showing::LONGEST))]
    namespaces: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectCreateCheck")]
struct CreateCheck {
    cluster: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = NAMESPACE_MAX))]
    namespace: Option<String>,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "maxLength" = TEXT_MAX))]
    text: Secret,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectCreate")]
struct ObjectCreate {
    #[schemars(extend("x-keel" = json!({ "options": clusters::OPTIONS })))]
    cluster: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = NAMESPACE_MAX), extend("x-ui" = json!({ "help": "kube.object.create.help.namespace" })))]
    namespace: Option<String>,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "kube.object.create.help.text" }), "maxLength" = TEXT_MAX))]
    text: Secret,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "help": "kube.object.create.help.agreed" })))]
    agreed: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectCreateStarted")]
struct Started {
    cluster: ClusterView,
    text: String,
    namespace: Option<String>,
    refusal: Option<RefusalView>,
    limits: Limits,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectCreateLimits")]
struct Limits {
    objects: usize,
    kib: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectCreateOutcome",
    rename_all = "snake_case"
)]
enum Fate {
    Ready,
    Later,
    Exists,
    Refused,
    Closed,
    Unchecked,
    Created,
    Unsent,
    Lost,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectsMade",
    rename_all = "camelCase"
)]
struct Answered {
    created: usize,
    objects: Vec<Made>,
    checked_at: DateTime<Utc>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "KubeObjectMade",
    rename_all = "camelCase"
)]
struct Made {
    line: usize,
    end_line: usize,
    kind: String,
    namespace: Option<String>,
    name: String,
    outcome: Fate,
    error: Option<String>,
    reason: Option<String>,
    reasons: Vec<ReasonView>,
    warnings: Vec<String>,
    risks: Vec<Risk>,
    manager: Option<String>,
    left_out: Vec<&'static str>,
    open: Option<Opening>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectCreateReason")]
struct ReasonView {
    path: String,
    text: String,
}

struct End {
    fate: Fate,
    error: Option<KeelError>,
    status: Option<u16>,
    uid: Option<String>,
    warnings: Vec<String>,
}

impl End {
    fn of(fate: Fate) -> Self {
        Self {
            fate,
            error: None,
            status: None,
            uid: None,
            warnings: Vec::new(),
        }
    }

    fn because(fate: Fate, error: KeelError) -> Self {
        Self {
            error: Some(error),
            ..Self::of(fate)
        }
    }

    fn wrong(key: &str, path: &str) -> Self {
        Self::because(Fate::Refused, KeelError::validation(key).param(PATH, path))
    }

    fn closed(refusal: Refusal) -> Self {
        Self::because(Fate::Closed, refusal.into())
    }

    fn unchecked(actor: &Actor, key: &str) -> Self {
        let error = KeelError::unavailable(ERROR_UNCHECKED).param(REASON, actor.words(key));
        Self::because(Fate::Unchecked, error)
    }

    fn not_sent(actor: &Actor, key: &str) -> Self {
        let error = KeelError::unavailable(ERROR_UNSENT).param(REASON, actor.words(key));
        Self::unsent(error)
    }

    fn unsent(error: KeelError) -> Self {
        Self::because(Fate::Unsent, error)
    }

    fn late() -> Self {
        Self::unsent(KeelError::conflict(ERROR_LATE))
    }

    fn is_passed(&self) -> bool {
        matches!(self.fate, Fate::Ready | Fate::Later)
    }

    fn is_silent(&self) -> bool {
        self.fate == Fate::Unchecked && self.status.is_none()
    }

    fn stops(&self) -> Option<&'static str> {
        let is_late = |error: &KeelError| error.key() == ERROR_LATE;
        match self.fate {
            Fate::Created => None,
            Fate::Lost => Some(ERROR_STOPPED_LOST),
            _ if self.error.as_ref().is_some_and(is_late) => Some(ERROR_LATE),
            _ => Some(ERROR_STOPPED),
        }
    }

    fn is_news(&self) -> bool {
        matches!(self.fate, Fate::Created | Fate::Lost)
    }
}

struct Seated {
    seat: Seat,
    object: NewObject,
    owner: Option<Owner>,
    declared: Option<Declared>,
}

struct Step {
    draft: Draft,
    seated: Option<Seated>,
    end: End,
    open: Option<Opening>,
}

impl Step {
    fn is_risky(&self) -> bool {
        let owner = self
            .seated
            .as_ref()
            .and_then(|seated| seated.owner.as_ref());
        !self.draft.risks.is_empty() || owner.is_some()
    }
}

struct Checked {
    client: Option<Client>,
    steps: Vec<Step>,
}

impl Checked {
    fn is_passed(&self) -> bool {
        self.steps.iter().all(|step| step.end.is_passed())
    }

    fn is_risky(&self) -> bool {
        self.steps.iter().any(Step::is_risky)
    }

    fn failure(&self) -> Option<&KeelError> {
        self.steps
            .iter()
            .filter(|step| !step.end.is_passed())
            .find_map(|step| step.end.error.as_ref())
    }
}

struct Promised {
    namespaces: BTreeSet<String>,
    kinds: BTreeSet<KindName>,
}

impl Promised {
    fn by(drafts: &[Draft]) -> Self {
        Self {
            namespaces: drafts
                .iter()
                .filter_map(|draft| draft.new_namespace().map(str::to_owned))
                .collect(),
            kinds: drafts.iter().filter_map(Draft::defines).collect(),
        }
    }
}

struct Desk {
    actor: Actor,
    gate: Gate,
    cluster: Id,
    home: Option<Namespace>,
    text: Arc<SecretText>,
    sees_secrets: bool,
}

impl Desk {
    async fn of<P>(
        call: &Call<P>,
        lanes: Arc<Lanes>,
        cluster: Id,
        namespace: Option<&str>,
        text: &Secret,
    ) -> Result<Self> {
        let home = namespace
            .filter(|namespace| !namespace.is_empty())
            .map(Namespace::parse)
            .transpose()
            .map_err(|_| KeelError::validation(ERROR_NAMESPACE).field(NAMESPACE_PARAM))?;
        Ok(Self {
            gate: Gate::read(call.db(), cluster).await?,
            actor: Actor::of(call, lanes)?,
            cluster,
            home,
            text: Arc::new(SecretText::new(text.expose())),
            sees_secrets: secrets::are_seen_by(call)?,
        })
    }

    async fn checked(&self, function: &str, until: Instant) -> Result<Checked> {
        self.actor.may_write(function)?;
        let text = Arc::clone(&self.text);
        let drafts = aside(move || object_draft::read(text.whole())).await?;
        let promised = Promised::by(&drafts);
        let is_foreign = |draft: &Draft| {
            let making = draft.making();
            matches!(making, Making::Custom) && self.gate.creates(making, Spot::Open).is_ok()
        };
        let mut client = None;
        let mut named = None;
        if drafts.iter().any(is_foreign) {
            let asked = client.insert(self.opened(until).await?);
            named = Some(within(until, asked.discovery()).await);
        }
        let mut met = BTreeSet::new();
        let mut steps: Vec<Step> = drafts
            .into_iter()
            .map(|draft| self.step(draft, named.as_ref(), &promised, &mut met))
            .collect();
        let is_any_seated = steps.iter().any(|step| step.seated.is_some());
        if let Some(Err(error)) = &named
            && is_unanswered(error)
            && !is_any_seated
        {
            return Err(silent(self.actor.words(&fault(error))));
        }
        if client.is_none() && is_any_seated {
            client = Some(self.opened(until).await?);
        }
        if let Some(client) = &client {
            self.rehearse(client, &mut steps, &promised, until).await?;
        }
        Ok(Checked { client, steps })
    }

    async fn opened(&self, until: Instant) -> Result<Client> {
        let until = until.min(Instant::now() + LIMIT);
        let (clusters, db) = (self.actor.clusters.as_ref(), &self.actor.db);
        opened(clusters, db, self.gate.id(), until)
            .await?
            .map_err(|key| silent(self.actor.words(&key)))
    }

    fn step(
        &self,
        mut draft: Draft,
        named: Option<&Result<Discovery, Error>>,
        promised: &Promised,
        met: &mut BTreeSet<String>,
    ) -> Step {
        let seated = self.seated(&mut draft, named, promised);
        let (seated, end) = match seated {
            Ok(seated) if met.insert(seated.seat.address.to_string()) => {
                (Some(seated), End::of(Fate::Ready))
            }
            Ok(_) => (None, End::wrong(ERROR_TWICE, PATH_NAME)),
            Err(end) => (None, end),
        };
        Step {
            draft,
            seated,
            end,
            open: None,
        }
    }

    fn seated(
        &self,
        draft: &mut Draft,
        named: Option<&Result<Discovery, Error>>,
        promised: &Promised,
    ) -> Result<Seated, End> {
        if draft.is_list() {
            return Err(End::wrong(ERROR_LIST, PATH_KIND));
        }
        if !draft.is_named() {
            return Err(End::wrong(ERROR_NO_KIND, PATH_KIND));
        }
        let making = draft.making();
        admitted(&self.gate, making, self.sees_secrets).map_err(End::closed)?;
        let (kind, declared) = match making {
            Making::Known(entry) => {
                let version = draft.version.as_str();
                let kind = ObjectKind::of(entry, version)
                    .ok()
                    .filter(|_| !making.is_secret() || entry.versions.contains(&version))
                    .ok_or_else(|| End::wrong(ERROR_VERSION, PATH_API))?;
                (kind, None)
            }
            Making::Custom | Making::Unknown | Making::Any => {
                let (kind, declared) = self.declared(draft, named, promised)?;
                (kind, Some(declared))
            }
        };
        let namespace = self.namespace(draft, &kind)?;
        draft.namespace = namespace.as_ref().map(ToString::to_string);
        let spot = match &namespace {
            Some(namespace) => Spot::In(namespace),
            None => Spot::Whole(draft.name.as_deref().unwrap_or_default()),
        };
        self.gate.creates(making, spot).map_err(End::closed)?;
        let name = draft
            .name
            .as_deref()
            .and_then(|name| ObjectName::parse(name).ok())
            .ok_or_else(|| End::wrong(ERROR_NAME, PATH_NAME))?;
        let address = match (making, &declared) {
            (Making::Known(entry), _) => {
                ObjectAddress::of(self.cluster, entry, namespace.clone(), name)
            }
            (_, Some(own)) => ObjectAddress::custom(self.cluster, own, namespace.clone(), name),
            (_, None) => None,
        }
        .ok_or_else(|| End::closed(Refusal::CreateUnknown))?;
        let (object, owner) = draft
            .take(&kind, namespace.as_ref())
            .map_err(|error| End::because(Fate::Refused, error))?;
        Ok(Seated {
            seat: Seat::new(address, self.gate.clone()),
            object,
            owner,
            declared,
        })
    }

    fn declared(
        &self,
        draft: &Draft,
        named: Option<&Result<Discovery, Error>>,
        promised: &Promised,
    ) -> Result<(ObjectKind, Declared), End> {
        let unchecked = |key: &str| End::unchecked(&self.actor, key);
        let answer = match named {
            Some(Ok(answer)) => answer,
            Some(Err(error)) => return Err(unchecked(&fault(error))),
            None => return Err(unchecked(UNNAMED)),
        };
        let Discovery::Known(found) = answer else {
            return Err(unchecked(UNNAMED));
        };
        let served = found
            .resources
            .iter()
            .find(|own| own.group == draft.group && own.kind == draft.kind);
        let Some(served) = served else {
            let own = (draft.group.clone(), draft.kind.clone());
            return Err(if promised.kinds.contains(&own) {
                End::wrong(ERROR_DEFINITION, PATH_KIND)
            } else if found.silent.contains(&draft.group) {
                unchecked(UNNAMED)
            } else {
                End::wrong(ERROR_ABSENT, PATH_KIND)
            });
        };
        let nowhere = || End::closed(Refusal::CreateUnknown);
        let name = CustomKind::new(&served.group, &served.plural).map_err(|_| nowhere())?;
        let declared = Declared::find(answer, &name).map_err(|_| nowhere())?;
        let kind = declared
            .served()
            .iter()
            .find(|kind| kind.version() == draft.version)
            .cloned()
            .ok_or_else(|| End::wrong(ERROR_VERSION, PATH_API))?;
        Ok((kind, declared))
    }

    fn namespace(&self, draft: &Draft, kind: &ObjectKind) -> Result<Option<Namespace>, End> {
        match (&draft.namespace, kind.is_namespaced()) {
            (Some(_), false) => Err(End::wrong(ERROR_WHOLE, PATH_NAMESPACE)),
            (None, false) => Ok(None),
            (Some(own), true) => Namespace::parse(own)
                .map(Some)
                .map_err(|_| End::wrong(ERROR_NAMESPACE, PATH_NAMESPACE)),
            (None, true) => match &self.home {
                Some(home) => Ok(Some(home.clone())),
                None => Err(End::wrong(ERROR_HOME, PATH_NAMESPACE)),
            },
        }
    }

    async fn rehearse(
        &self,
        client: &Client,
        steps: &mut [Step],
        promised: &Promised,
        until: Instant,
    ) -> Result<()> {
        let mut asked = Vec::new();
        for (place, step) in steps.iter_mut().enumerate() {
            let Some(seated) = &step.seated else {
                continue;
            };
            let namespace = seated.seat.address.namespace.as_ref();
            let is_promised =
                namespace.is_some_and(|own| promised.namespaces.contains(own.as_str()));
            if is_promised {
                step.end = End::of(Fate::Later);
            } else {
                asked.push(place);
            }
        }
        let mut answered = Vec::with_capacity(asked.len());
        for part in asked.chunks(AT_ONCE) {
            let mut going = Vec::with_capacity(part.len());
            for place in part {
                if let Some(seated) = &steps[*place].seated {
                    going.push(async move { (*place, self.tried(client, seated, until).await) });
                }
            }
            answered.extend(join_all(going).await);
        }
        let is_silent = answered.iter().all(|(_, end)| end.is_silent());
        for (place, end) in answered {
            if let Some(error) = end.error.as_ref().filter(|_| is_silent) {
                let reason = error.params().get(REASON).cloned();
                return Err(silent(reason.unwrap_or_default()));
            }
            let step = &mut steps[place];
            if end.fate == Fate::Exists
                && let Some(seated) = &step.seated
            {
                step.open = self.opening(&seated.seat.address).await;
            }
            step.end = end;
        }
        Ok(())
    }

    async fn tried(&self, client: &Client, seated: &Seated, until: Instant) -> End {
        if Instant::now() >= until {
            return End::unchecked(&self.actor, ERROR_TIMEOUT);
        }
        match within(until, client.dry_run_create(&seated.object)).await {
            Ok(taken) => End {
                warnings: self.warned(&taken.warnings, seated),
                ..End::of(Fate::Ready)
            },
            Err(error) if error.is_unrehearsed() => End::of(Fate::Later),
            Err(error) => match error.cause() {
                Error::Broken {
                    status: Some(TOO_MANY | 500..=599),
                    text,
                } => self.unable(seated, &error, text),
                _ if is_unanswered(&error) => End::unchecked(&self.actor, &fault(&error)),
                _ => self.refused(seated, &error),
            },
        }
    }

    fn unable(&self, seated: &Seated, error: &Error, text: &str) -> End {
        let said = match (seated.object.value(), text.trim()) {
            (None, _) => json!(self.actor.words(&unspoken(error))),
            (_, "") => json!(self.actor.words(&fault(error))),
            (Some(sent), text) => {
                let told = denied(text, &without_keys(sent));
                told.params().get(REASON).cloned().unwrap_or_default()
            }
        };
        let unchecked = KeelError::unavailable(ERROR_UNCHECKED).param(REASON, said);
        End {
            status: error.status(),
            ..End::because(Fate::Unchecked, unchecked)
        }
    }

    fn refused(&self, seated: &Seated, error: &Error) -> End {
        let address = &seated.seat.address;
        let end = match error.cause() {
            Error::Exists { .. } => {
                let exists = KeelError::conflict(ERROR_EXISTS).param("object", shown(address));
                End::because(Fate::Exists, exists)
            }
            Error::NotFound { text } if address.kind.is_secret() || text.contains(NO_NAMESPACE) => {
                End::wrong(ERROR_NO_NAMESPACE, PATH_NAMESPACE)
            }
            Error::NotFound { .. } => End::wrong(ERROR_VERSION, PATH_API),
            _ if is_withheld(error) => End::because(Fate::Refused, seated.seat.refusal()),
            _ => End::because(Fate::Refused, self.told(seated, error)),
        };
        End {
            status: error.status(),
            ..end
        }
    }

    fn told(&self, seated: &Seated, error: &Error) -> KeelError {
        let refused =
            |key: &str| KeelError::conflict(ERROR_REFUSED).param(REASON, self.actor.words(key));
        let Some(sent) = seated.object.value().map(without_keys) else {
            return match error.cause() {
                Error::Forbidden { .. } => KeelError::conflict(ERROR_FORBIDDEN),
                _ => refused(&unspoken(error)),
            };
        };
        let told = match error.cause() {
            Error::Conflict { text } | Error::Broken { text, .. } => Some(denied(text, &sent)),
            _ => workload_refusal::refused(error, &sent),
        };
        let told = told.unwrap_or_else(|| refused(&fault(error)));
        if told.key() != workload_refusal::ERROR_REFUSED {
            return told;
        }
        told.params()
            .iter()
            .fold(KeelError::conflict(ERROR_REFUSED), |own, (name, value)| {
                own.param(name, value.clone())
            })
    }

    fn warned(&self, warnings: &[String], seated: &Seated) -> Vec<String> {
        if warnings.is_empty() {
            return Vec::new();
        }
        let Some(sent) = seated.object.value().map(without_keys) else {
            return vec![self.actor.words(WARNED)];
        };
        warnings
            .iter()
            .map(|warning| hushed(warning, &sent, WARNING_CUT))
            .filter(|warning| !warning.is_empty())
            .collect()
    }

    async fn opening(&self, address: &ObjectAddress) -> Option<Opening> {
        if address.kind.is_secret() {
            return Some(Opening::secret(address));
        }
        if !self.gate.opens(address) {
            return None;
        }
        let row = match workload(address) {
            Some(kind) => stored(&self.actor.db, address, kind, address.name.as_str()).await,
            None => Ok(None),
        };
        let row = row.unwrap_or_else(|error| {
            tracing::warn!(object = %address, error = %error, "the row of a workload was not looked up");
            None
        });
        Some(row.unwrap_or_else(|| Opening::object(address)))
    }

    async fn check(&self) -> Result<Answered> {
        let checked = self.checked(CHECK, Instant::now() + WHOLE).await?;
        Ok(self.answer(checked.steps))
    }

    async fn create(self, poller: &Poller, agreed: bool) -> Result<Answered> {
        let started = Instant::now();
        let last = started + WHOLE;
        let mut checked = match self.agreed(agreed, last).await {
            Ok(checked) => checked,
            Err(error) => {
                self.tell_of_none(agreed, Some(&error), started);
                return Err(error);
            }
        };
        if !checked.is_passed() {
            self.tell_of_none(agreed, checked.failure(), started);
        } else if let Some(client) = &checked.client {
            let steps = &mut checked.steps;
            self.write(client, steps, agreed, last).await;
            self.spread(poller, steps).await;
        }
        Ok(self.answer(checked.steps))
    }

    async fn agreed(&self, agreed: bool, until: Instant) -> Result<Checked> {
        let checked = self.checked(CREATE, until).await?;
        if checked.is_passed() && checked.is_risky() && !agreed {
            return Err(KeelError::validation(ERROR_UNAGREED).field(AGREED));
        }
        Ok(checked)
    }

    async fn write(&self, client: &Client, steps: &mut [Step], agreed: bool, last: Instant) {
        let mut stopped = None;
        for step in steps {
            let Some(seated) = &step.seated else {
                continue;
            };
            if let Some(key) = stopped {
                step.end = End::unsent(KeelError::conflict(key));
                continue;
            }
            let started = Instant::now();
            let end = self.attempt(client, seated, last).await;
            self.tell(&step.draft, seated, &end, agreed, started);
            stopped = end.stops();
            step.end = end;
        }
    }

    async fn attempt(&self, client: &Client, seated: &Seated, last: Instant) -> End {
        let (actor, seat) = (&self.actor, &seated.seat);
        if Instant::now() >= last {
            return End::late();
        }
        let Some(_lane) = Lane::take(&actor.lanes, &seat.address.to_string()) else {
            return End::unsent(KeelError::conflict(ERROR_BUSY));
        };
        match seat.holds(&actor.db).await {
            Ok(true) => {}
            Ok(false) => return End::unsent(KeelError::conflict(ERROR_CHANGED)),
            Err(error) => return End::unsent(error),
        }
        let answered = timeout(ANSWER, client.create(&seated.object))
            .await
            .unwrap_or(Err(Error::Timeout { sent: true }));
        match answered {
            Ok(taken) => End {
                warnings: self.warned(&taken.warnings, seated),
                uid: Some(taken.uid),
                ..End::of(Fate::Created)
            },
            Err(error) => match error.outcome() {
                Outcome::NotSent => End::not_sent(actor, &fault(&error)),
                Outcome::Refused => self.refused(seated, &error),
                Outcome::Lost => End {
                    status: error.status(),
                    ..End::because(Fate::Lost, KeelError::conflict(ERROR_LOST))
                },
            },
        }
    }

    async fn spread(&self, poller: &Poller, steps: &mut [Step]) {
        let news: Vec<&Seated> = steps
            .iter()
            .filter(|step| step.end.is_news())
            .filter_map(|step| step.seated.as_ref())
            .collect();
        for declared in news.iter().filter_map(|seated| seated.declared.as_ref()) {
            let sheets = &self.actor.lanes.sheets;
            sheets.forget(self.gate.id(), &declared.print());
        }
        let addresses: Vec<&ObjectAddress> =
            news.iter().map(|seated| &seated.seat.address).collect();
        announce(&self.actor, &addresses).await;
        if addresses.iter().any(|address| workload(address).is_some()) {
            self.poll(poller).await;
        }
        for step in steps {
            if matches!(step.end.fate, Fate::Created | Fate::Exists)
                && let Some(seated) = &step.seated
            {
                step.open = self.opening(&seated.seat.address).await;
            }
        }
    }

    async fn poll(&self, poller: &Poller) {
        let cluster = self.gate.id();
        let unread = |error: &KeelError| {
            tracing::warn!(cluster, error = %error, "the workloads of a cluster were not read again after a creation");
        };
        let polled = poller.once(self.actor.db.clone(), cluster, self.actor.herald());
        let visit = match polled {
            Ok(Ok(visit)) => visit,
            Ok(Err(_)) => {
                tracing::debug!(
                    cluster,
                    "a cluster is being read already or is not read any more"
                );
                return;
            }
            Err(error) => return unread(&error),
        };
        match timeout(AGAIN, visit).await {
            Ok(Ok(Ok(_))) => {}
            Ok(Ok(Err(error))) => unread(&error),
            Ok(Err(_)) | Err(_) => {
                tracing::debug!(cluster, "the reading of a cluster goes on after the answer");
            }
        }
    }

    fn tell(&self, draft: &Draft, seated: &Seated, end: &End, agreed: bool, started: Instant) {
        let mut params = seated.seat.named();
        params.extend(consent(agreed));
        let codes: BTreeSet<_> = draft.risks.iter().map(|risk| risk.code).collect();
        params.insert("risks".to_owned(), json!(codes));
        if let Some(owner) = &seated.owner {
            params.insert(MANAGED.to_owned(), json!(manager(owner.tool)));
        }
        if let Some(uid) = &end.uid {
            params.insert("uid".to_owned(), json!(uid));
        }
        if let Some(status) = end.status {
            params.insert(STATUS.to_owned(), json!(status));
        }
        let error = end.error.as_ref().map(key_alone);
        let subject = seated.seat.address.to_string();
        self.actor
            .tell(CREATE, &subject, params, error.as_ref(), started);
    }

    fn tell_of_none(&self, agreed: bool, error: Option<&KeelError>, started: Instant) {
        let mut params = consent(agreed);
        params.insert("cluster".to_owned(), json!(self.gate.name()));
        params.insert("clusterId".to_owned(), json!(self.gate.id()));
        let error = error.map_or_else(|| KeelError::internal(ERROR_INTERNAL), key_alone);
        self.actor
            .tell(CREATE, self.gate.id(), params, Some(&error), started);
    }

    fn answer(&self, steps: Vec<Step>) -> Answered {
        Answered {
            created: steps
                .iter()
                .filter(|step| step.end.fate == Fate::Created)
                .count(),
            objects: steps.into_iter().map(|step| self.made(step)).collect(),
            checked_at: self.actor.now(),
        }
    }

    fn made(&self, step: Step) -> Made {
        let Step {
            draft,
            seated,
            end,
            open,
        } = step;
        let owner = seated.and_then(|seated| seated.owner);
        let error = end.error.as_ref();
        Made {
            line: draft.line,
            end_line: draft.end_line,
            kind: label(&draft.kind),
            namespace: draft
                .namespace
                .as_deref()
                .filter(|namespace| !namespace.is_empty())
                .map(label),
            name: draft.name.as_deref().map(label).unwrap_or_default(),
            outcome: end.fate,
            error: error.map(|error| error.key().to_owned()),
            reason: error.map(|error| why(&self.actor, error)),
            reasons: error.map(|error| self.reasons(error)).unwrap_or_default(),
            warnings: end.warnings,
            risks: draft.risks.into_iter().collect(),
            manager: owner.map(|owner| format!("{} ({})", manager(owner.tool), label(&owner.name))),
            left_out: draft.left_out,
            open,
        }
    }

    fn reasons(&self, error: &KeelError) -> Vec<ReasonView> {
        let params = error.params();
        let text = |from: &Value, key: &str| from[key].as_str().unwrap_or_default().to_owned();
        if let Some(Value::Array(rows)) = params.get(REASONS) {
            let row = |row: &Value| ReasonView {
                path: text(row, PATH),
                text: text(row, "text"),
            };
            return rows.iter().map(row).collect();
        }
        let Some(path) = params.get(PATH).and_then(Value::as_str) else {
            return Vec::new();
        };
        let because = |path: &str, text: String| ReasonView {
            path: path.to_owned(),
            text,
        };
        match error.key() {
            workload_refusal::ERROR_UNKNOWN => path
                .split(", ")
                .map(|path| because(path, self.actor.words(UNKNOWN_FIELD)))
                .collect(),
            workload_refusal::ERROR_TYPE => {
                let params = Value::Object(params.clone());
                vec![because(path, self.actor.said(WRONG_TYPE, &params))]
            }
            _ => vec![because(path, why(&self.actor, error))],
        }
    }
}

fn silent(reason: impl Into<Value>) -> KeelError {
    KeelError::unavailable(ERROR_SILENT).param(REASON, reason)
}

fn consent(agreed: bool) -> Map<String, Value> {
    Map::from_iter([(AGREED.to_owned(), json!(agreed))])
}

fn key_alone(error: &KeelError) -> KeelError {
    KeelError::with_key(error.code(), error.key())
}

fn workload(address: &ObjectAddress) -> Option<WorkloadKind> {
    match &address.kind {
        AddressKind::Known(entry) => WorkloadKind::parse(entry.kind),
        AddressKind::Custom(_) => None,
    }
}

fn unspoken(error: &Error) -> String {
    match error.cause() {
        Error::Broken {
            status: Some(TOO_MANY),
            ..
        } => OVERLOADED.to_owned(),
        Error::Conflict { .. } | Error::Invalid { .. } | Error::Broken { .. } => {
            UNSPOKEN.to_owned()
        }
        _ => fault(error),
    }
}

fn admitted(gate: &Gate, making: Making, sees_secrets: bool) -> Result<(), Refusal> {
    gate.creates(making, Spot::Open)?;
    if making.is_secret() && !sees_secrets {
        return Err(Refusal::CreateUnseen);
    }
    Ok(())
}

fn is_unanswered(error: &Error) -> bool {
    matches!(error.cause(), Error::Unauthorized { .. }) || error.outcome() != Outcome::Refused
}

struct Beginning {
    text: String,
    refusal: Option<Refusal>,
}

impl Beginning {
    fn closed(refusal: Refusal) -> Self {
        Self {
            text: String::new(),
            refusal: Some(refusal),
        }
    }
}

async fn beginning(
    clusters: &dyn Clusters,
    db: &Db,
    gate: &Gate,
    kind: Option<&AddressKind>,
    sees_secrets: bool,
) -> Result<Beginning> {
    let making = match kind {
        None => Making::Any,
        Some(AddressKind::Known(entry)) => Making::Known(entry),
        Some(AddressKind::Custom(_)) => Making::Custom,
    };
    if let Err(refusal) = admitted(gate, making, sees_secrets) {
        return Ok(Beginning::closed(refusal));
    }
    let text = match kind {
        None => String::new(),
        Some(AddressKind::Known(entry)) => samples::of(entry)?,
        Some(AddressKind::Custom(own)) => match declared(clusters, db, gate, own).await? {
            Ok(kind) => samples::of_custom(&kind)?,
            Err(refusal) => return Ok(Beginning::closed(refusal)),
        },
    };
    Ok(Beginning {
        text,
        refusal: None,
    })
}

async fn declared(
    clusters: &dyn Clusters,
    db: &Db,
    gate: &Gate,
    own: &CustomKind,
) -> Result<Result<ObjectKind, Refusal>> {
    let until = Instant::now() + LIMIT;
    let client = match opened(clusters, db, gate.id(), until).await? {
        Ok(client) => client,
        Err(key) => return Ok(Err(Refusal::Silent(key))),
    };
    let answer = match within(until, client.discovery()).await {
        Ok(answer) => answer,
        Err(error) => return Ok(Err(gate.refusal(&error))),
    };
    let found = Declared::find(&answer, own).map_err(|unfound| match unfound {
        Unfound::Absent => Refusal::Absent,
        Unfound::Unnamed => Refusal::Silent(UNNAMED.to_owned()),
        Unfound::Closed => Refusal::CreateUnknown,
    });
    Ok(found.and_then(|own| own.served().first().cloned().ok_or(Refusal::Absent)))
}

pub(crate) fn button(kind: Option<&str>) -> Action {
    let chosen = [
        (CLUSTER_PARAM, "$screen.params.cluster"),
        (NAMESPACES_PARAM, "$screen.params.namespaces"),
    ];
    let kind = kind.map(|kind| (KIND_PARAM, kind));
    Action::new("create", ActionRole::New)
        .screen(CREATE)
        .params(chosen.into_iter().chain(kind))
        .icon("plus")
}

pub(crate) fn button_of(kinds: &[&str]) -> Option<Action> {
    let is_offered = kinds.iter().all(|kind| {
        catalog::by_id(kind).is_some_and(|entry| entry.change != Change::Never && entry.id != NODE)
    });
    is_offered.then(|| match kinds {
        [kind] => button(Some(*kind)),
        _ => button(None),
    })
}

fn start() -> FunctionDef {
    function::<CreateStart, Started>(START)
        .kind(Kind::Get)
        .access(Level::Admin, CREATE)
        .key(CLUSTER_PARAM)
        .unowned()
        .handler(|call: Call<CreateStart>| async move {
            let params = call.params();
            let showing = Showing::of_param(params.namespaces.as_deref())?;
            let kind = match params.kind.as_deref() {
                None => None,
                Some(text) => Some(
                    AddressKind::read(text)
                        .ok_or_else(|| KeelError::validation(ERROR_KIND).field(PATH_KIND))?,
                ),
            };
            let gate = Gate::read(call.db(), params.cluster).await?;
            let clusters = call.require::<dyn Clusters>()?;
            let sees_secrets = secrets::are_seen_by(&call)?;
            let begun = beginning(
                clusters.as_ref(),
                call.db(),
                &gate,
                kind.as_ref(),
                sees_secrets,
            )
            .await?;
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            let one = |names: &BTreeSet<Namespace>| match names.len() {
                1 => names.first().map(ToString::to_string),
                _ => None,
            };
            Ok(Started {
                cluster: ClusterView::of(gate.row()),
                text: begun.text,
                namespace: showing.names().and_then(one),
                refusal: begun
                    .refusal
                    .map(|refusal| RefusalView::of(&refusal, texts.as_ref(), lang)),
                limits: Limits {
                    objects: OBJECTS_MAX,
                    kib: TEXT_MAX >> 10,
                },
            })
        })
}

fn check(lanes: &Arc<Lanes>) -> FunctionDef {
    let lanes = Arc::clone(lanes);
    function::<CreateCheck, Answered>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, CREATE)
        .unowned()
        .handler(move |call: Call<CreateCheck>| {
            let lanes = Arc::clone(&lanes);
            async move {
                let params = call.params();
                let namespace = params.namespace.as_deref();
                let desk = Desk::of(&call, lanes, params.cluster, namespace, &params.text).await?;
                desk.check().await
            }
        })
}

fn create(lanes: &Arc<Lanes>, poller: &Arc<Poller>) -> FunctionDef {
    let (lanes, poller) = (Arc::clone(lanes), Arc::clone(poller));
    function::<ObjectCreate, Answered>(CREATE)
        .kind(Kind::Form)
        .mode(Mode::Read)
        .access(Level::Admin, CREATE)
        .unowned()
        .ui(Form::new("kube.object.create.title")
            .page("main", [CLUSTER_PARAM, NAMESPACE_PARAM, "text", AGREED])
            .submit("kube.object.create.submit"))
        .handler(move |call: Call<ObjectCreate>| {
            let (lanes, poller) = (Arc::clone(&lanes), Arc::clone(&poller));
            async move {
                let params = call.params();
                let (namespace, agreed) = (params.namespace.as_deref(), params.agreed);
                let desk = Desk::of(&call, lanes, params.cluster, namespace, &params.text).await?;
                tokio::spawn(async move { desk.create(&poller, agreed).await })
                    .await
                    .map_err(|error| KeelError::internal(ERROR_INTERNAL).source(error))?
            }
        })
}

pub(crate) fn register(r: &mut Registrar, lanes: &Arc<Lanes>, poller: &Arc<Poller>) {
    r.function(start())
        .function(check(lanes))
        .function(create(lanes, poller))
        .permission(CREATE, &[]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_object_that_is_not_created_names_why_the_next_ones_are_not_sent() {
        let end = |fate, key: &str| End::because(fate, KeelError::conflict(key));
        for (end, expected) in [
            (End::of(Fate::Created), None),
            (end(Fate::Refused, ERROR_REFUSED), Some(ERROR_STOPPED)),
            (end(Fate::Unsent, ERROR_CHANGED), Some(ERROR_STOPPED)),
            (end(Fate::Lost, ERROR_LOST), Some(ERROR_STOPPED_LOST)),
            (End::late(), Some(ERROR_LATE)),
        ] {
            assert_eq!(end.stops(), expected);
        }
    }
}
