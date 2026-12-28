use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::{ActiveModelTrait, Set};
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{SecretCipher, Texts};
use keel::sdk::tokio::time::{Instant, sleep};
use keel_containers_rules::names::{AdoptedName, ContainerId, Digest, FileName};
use keel_containers_rules::spec::{Restart, Spec};

use super::{
    Accepted, Closing, Courier, EXISTS, EXPIRED, Ending, Errand, FAILED, Hidden, LEFT_NETWORK,
    LEFT_VOLUME, MAKING, MAKING_NETWORK, MAKING_VOLUMES, NOT_FOUND, NOT_RETURNED, Order, PATIENCE,
    PAUSE, Place, ROLLED_BACK, Silence, State, kept, may_leave_a_container, start_with, written,
};
use crate::api::{StackEnd, StackLedger, StackOrder, StackOutcome, StackStep, StackValues, Until};
use crate::busy::{IN_PROGRESS, of_network, of_new, of_row, of_stack, of_volume};
use crate::entity::operation;
use crate::jobs::BUSY;
use crate::ops;
use crate::read::ask;
use crate::store::HEALTH;
use crate::text::say;
use crate::wire::{ContainerDetail, Told};
use crate::words::{Reason, SEVERAL};

pub(crate) const OP: &str = "stack";
const ERROR_PLAN: &str = "containers.container.error.stack_plan";
const UNTOUCHED: &str = "containers.container.error.stack_untouched";
const PARTLY: &str = "containers.container.error.stack_partly";
const NOT_UP: &str = "containers.container.error.not_up";
const NOT_COMPLETED: &str = "containers.container.error.not_completed";
const MORE: &str = "containers.container.left.more";
const MAKING_FOLDER: &str = "containers.container.progress.folder";
const STARTING: &str = "containers.container.progress.starting";
const STOPPING: &str = "containers.container.progress.stopping";
const RESTARTING: &str = "containers.container.progress.restarting";
const REMOVING: &str = "containers.container.progress.removing";
const REMOVING_NETWORK: &str = "containers.container.progress.removing_network";
const WAITING: &str = "containers.container.progress.waiting";
const NO_CONTAINER: &str = "containers.failed.no_container";
const EXITED: &str = "containers.failed.exited";
const FALLS: &str = "containers.failed.falls";
const IS_UNHEALTHY: &str = "containers.failed.unhealthy";
const NOT_HEALTHY: &str = "containers.failed.not_healthy";
const NOT_RUNNING: &str = "containers.failed.not_running";
const GONE: [&str; 2] = [NO_CONTAINER, NOT_FOUND];
const BEFORE_BEGUN: [&str; 7] = [
    BUSY,
    IN_PROGRESS,
    NOT_FOUND,
    NO_CONTAINER,
    SEVERAL,
    "containers.failed.grace",
    "containers.failed.previous_container",
];
const DONE: &str = "done";
const SENT: &str = "sent";
const HEALTHY: &str = "healthy";
const UNHEALTHY: &str = "unhealthy";
const NOT_AT_WORK: [&str; 2] = ["paused", "restarting"];
const ENDED: [&str; 3] = ["dead", "exited", "stopped"];
const GLANCE: Duration = Duration::from_secs(3);
const STEADY_FOR: TimeDelta = TimeDelta::seconds(10);
const UP_PATIENCE: TimeDelta = TimeDelta::minutes(5);
const HEALTHY_PATIENCE: TimeDelta = TimeDelta::minutes(15);
const COMPLETED_PATIENCE: TimeDelta = TimeDelta::minutes(30);
const DOWNS: u32 = 2;
const NAMES_SHOWN: usize = 5;

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Plan {
    stack: String,
    #[serde(default)]
    awaits: Vec<String>,
    steps: Vec<Planned>,
    done: Vec<Finished>,
    sent: Option<usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Planned {
    op: String,
    step: StackStep,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Finished {
    id: Option<ContainerId>,
    image: Option<Digest>,
    #[serde(default)]
    is_new: bool,
}

struct Way<'a> {
    steps: &'a [Planned],
    done: &'a [Finished],
}

type Held = (Vec<String>, fn(&str) -> String);

pub(super) struct Given {
    pub(super) variables: Value,
    pub(super) files: Value,
}

pub(super) struct Trail {
    name: String,
    changed: Vec<String>,
    is_begun: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trace {
    Nothing,
    Undone,
    Changed,
}

#[derive(Default)]
struct Watch {
    run: Option<(String, DateTime<Utc>)>,
    downs: u32,
    has_check: bool,
}

pub async fn start_stack<P>(call: &Call<P>, order: StackOrder) -> Result<Accepted> {
    call.require::<dyn StackLedger>()?;
    if !is_sound(&order) {
        return Err(KeelError::internal(ERROR_PLAN).param("name", order.name));
    }
    let sealed = call
        .require::<dyn SecretCipher>()?
        .seal(&serde_json::to_vec(&order.values)?)?;
    let held: [Held; 4] = [
        (order.containers, of_row),
        (order.new_containers, of_new),
        (order.volumes, of_volume),
        (order.networks, of_network),
    ];
    let held = held
        .into_iter()
        .flat_map(|(names, object)| names.into_iter().map(move |name| object(&name)));
    let objects = [of_stack(&order.stack)].into_iter().chain(held).collect();
    let steps = order.steps.into_iter().map(|step| Planned {
        op: Id::generate().to_string(),
        step,
    });
    let plan = Plan {
        stack: order.stack,
        awaits: order.awaits,
        steps: steps.collect(),
        done: Vec::new(),
        sent: None,
    };
    start_with(
        call,
        Order {
            server: order.server,
            function: order.function,
            name: order.name,
            objects,
            op: OP,
            args: serde_json::to_value(plan)?,
        },
        Some(sealed),
    )
    .await
}

fn is_sound(order: &StackOrder) -> bool {
    let mut pulled = BTreeSet::new();
    let mut made = BTreeSet::new();
    AdoptedName::new(&order.name).is_ok()
        && order.steps.iter().all(|step| match step {
            StackStep::Pull { reference } => {
                pulled.insert(reference);
                true
            }
            StackStep::Create { service, spec } | StackStep::Recreate { service, spec, .. } => {
                made.insert(service.as_str());
                spec.variables.is_empty()
                    && pulled.contains(&spec.image.reference)
                    && files_of(spec)
                        .iter()
                        .all(|name| order.values.files.contains_key(name.as_str()))
            }
            StackStep::Wait { service, id, .. } => id.is_some() || made.contains(service.as_str()),
            _ => true,
        })
}

fn files_of(spec: &Spec) -> BTreeSet<&FileName> {
    let mounts = spec.files.iter().chain(&spec.secrets);
    mounts.map(|mount| &mount.name).collect()
}

pub(super) fn given(mut values: StackValues, service: &str, spec: &Spec) -> Option<Given> {
    let mut files = Vec::new();
    for name in files_of(spec) {
        let Some(file) = values.files.get(name.as_str()) else {
            tracing::error!(
                service,
                file = name.as_str(),
                "a file of a stack is not kept"
            );
            return None;
        };
        files.push(json!({ "name": name, "content": file.content, "secret": file.secret }));
    }
    let variables = values.variables.remove(service).unwrap_or_default();
    Some(Given {
        variables: json!(variables),
        files: Value::Array(files),
    })
}

pub(super) fn awaits(row: &operation::Model) -> Result<Vec<String>> {
    let plan: Plan = serde_json::from_value(row.args.clone())?;
    Ok(plan.awaits)
}

pub(crate) fn brought_up(row: &operation::Model) -> Result<(Vec<String>, Vec<Spec>)> {
    let plan: Plan = serde_json::from_value(row.args.clone())?;
    let mut ids = Vec::new();
    let mut specs = Vec::new();
    for Planned { step, .. } in plan.steps {
        match step {
            StackStep::Start { id, .. } | StackStep::Restart { id, .. } => {
                ids.push(id.to_string());
            }
            StackStep::Recreate { id, spec, .. } => {
                ids.push(id.to_string());
                specs.push(spec);
            }
            StackStep::Create { spec, .. } => specs.push(spec),
            _ => {}
        }
    }
    Ok((ids, specs))
}

pub(super) fn end_of(row: &operation::Model, closing: &Closing) -> Result<StackEnd> {
    let plan: Plan = serde_json::from_value(row.args.clone())?;
    let mut end = StackEnd {
        stack: plan.stack,
        function: row.function.clone(),
        outcome: match closing.outcome {
            State::Done => StackOutcome::Done,
            State::Failed => StackOutcome::Failed,
            State::Cancelled => StackOutcome::Cancelled,
            State::Lost => StackOutcome::Lost,
            State::Waiting | State::Sent => return Err(KeelError::internal(ERROR_PLAN)),
        },
        reason: closing.reason.clone(),
        made: BTreeMap::new(),
        removed: Vec::new(),
        touched: closing.begun,
    };
    for (Planned { step, .. }, done) in plan.steps.iter().zip(plan.done) {
        end.touched |= is_change(step);
        match step {
            StackStep::Create { service, .. } | StackStep::Recreate { service, .. } => {
                end.removed.retain(|removed| removed != service.as_str());
                let made = done.id.map(|id| (service.to_string(), id.to_string()));
                end.made.extend(made);
            }
            StackStep::Remove { service, .. } => end.removed.push(service.clone()),
            _ => {}
        }
    }
    Ok(end)
}

pub(super) async fn told_of<P>(
    call: &Call<P>,
    row: &operation::Model,
    outcome: State,
) -> Result<()> {
    let end = match abandoned(row, outcome) {
        Ok(end) => end,
        Err(error) => {
            tracing::error!(operation = row.id, %error, "it is not told how far a stack went");
            return Ok(());
        }
    };
    let ledger = call.require::<dyn StackLedger>()?;
    ledger.closed(call.tx()?, &end).await
}

pub(super) fn may_have_begun(row: &operation::Model) -> Result<bool> {
    let plan: Plan = serde_json::from_value(row.args.clone())?;
    let sent = plan.sent.filter(|place| *place >= plan.done.len());
    let sent = sent.and_then(|place| plan.steps.get(place));
    Ok(sent.is_some_and(|sent| is_change(&sent.step)))
}

fn abandoned(row: &operation::Model, outcome: State) -> Result<StackEnd> {
    let reason = (outcome == State::Cancelled).then(|| Reason::plain(EXPIRED));
    let closing = Closing {
        begun: may_have_begun(row)?,
        ..Closing::of(row, outcome, reason)
    };
    end_of(row, &closing)
}

impl Courier<'_> {
    pub(super) async fn go_through(
        &self,
        row: &operation::Model,
        left: &mut Vec<Reason>,
    ) -> Result<(Ending, Trail)> {
        let mut trail = Trail {
            name: row.name.clone(),
            changed: Vec::new(),
            is_begun: false,
        };
        let Plan {
            steps,
            mut done,
            sent,
            ..
        } = match written(row) {
            Ok(plan) => plan,
            Err(ending) => return Ok((ending, trail)),
        };
        let services = services_of(&steps);
        let mut args = row.args.clone();
        for (place, Planned { op, step }) in steps.iter().enumerate() {
            if done.len() <= place {
                name_of(step).clone_into(&mut trail.name);
                let is_sent = sent == Some(place);
                if !is_sent {
                    if let Some(ending) = self.halted() {
                        return Ok((ending, trail));
                    }
                    if !self.is_fresh {
                        return Ok((Ending::Refused(Told::plain(EXPIRED)), trail));
                    }
                    if !matches!(step, StackStep::Wait { .. }) {
                        args[SENT] = json!(place);
                        self.written_down(row, &args).await?;
                    }
                }
                let courier = Courier {
                    is_sent,
                    service: place_of(step, &services),
                    ..*self
                };
                let way = Way {
                    steps: &steps,
                    done: &done,
                };
                let finished = courier.go(row, op, step, &way).await;
                match finished {
                    Ok(finished) => done.push(finished),
                    Err(ending) => {
                        trail.broken_by(step, &ending);
                        return Ok((ending, trail));
                    }
                }
                args[DONE] = serde_json::to_value(&done)?;
                self.written_down(row, &args).await?;
            }
            if done[place].is_new {
                left.extend(left_by(step));
            }
            if is_change(step) {
                trail.changed_by(step);
            }
        }
        Ok((Ending::Done(Value::Null), trail))
    }

    async fn written_down(&self, row: &operation::Model, args: &Value) -> Result<()> {
        operation::ActiveModel {
            id: Set(row.id.clone()),
            args: Set(args.clone()),
            updated_at: Set(self.clock.now()),
            ..Default::default()
        }
        .update(self.call.db())
        .await?;
        Ok(())
    }

    async fn go(
        &self,
        row: &operation::Model,
        op: &str,
        step: &StackStep,
        way: &Way<'_>,
    ) -> Result<Finished, Ending> {
        match step {
            StackStep::Pull { reference } => {
                let image = self.pulled(row, op, reference).await?;
                Ok(Finished {
                    image: Some(image),
                    ..Finished::default()
                })
            }
            StackStep::Volume { name } => {
                let args = json!({ "name": name });
                let made = self.act(ops::VOLUME_CREATE, op, args, None, MAKING_VOLUMES);
                match made.await {
                    Ok(_) => Ok(Finished::anew()),
                    Err(Ending::Refused(told)) if told.key == EXISTS => Ok(Finished::default()),
                    Err(ending) => Err(ending),
                }
            }
            StackStep::Network { name } => {
                let args = json!({ "name": name, "internal": false });
                self.act(ops::NETWORK_CREATE, op, args, None, MAKING_NETWORK)
                    .await?;
                Ok(Finished::anew())
            }
            StackStep::Folder { folder, uid, gid } => {
                let inside = json!({ "uid": uid, "gid": gid });
                let args = json!({ "stack": row.name, "folder": folder, "inside": inside });
                self.act(ops::FOLDER_CREATE, op, args, None, MAKING_FOLDER)
                    .await
            }
            StackStep::Create { service, spec } => {
                self.report(0, None, MAKING).await;
                let args = json!({
                    "op": op,
                    "stack": row.name,
                    "service": service,
                    "spec": way.pinned(spec)?,
                    "files": [],
                    "start": true,
                });
                let hidden = of_service(row, service, spec);
                let answer = self.carry(&errand(ops::CREATE, op, args, hidden)).await?;
                Finished::told(op, answer)
            }
            StackStep::Recreate { service, id, spec } => {
                let args = json!({ "op": op, "id": id, "spec": way.pinned(spec)?, "files": [] });
                let hidden = of_service(row, service, spec);
                let errand = errand(ops::RECREATE, op, args, hidden);
                match self.change(&errand).await {
                    Ending::Done(answer) => Finished::told(op, answer),
                    ending => Err(ending),
                }
            }
            StackStep::Start { id, .. } => {
                let args = json!({ "id": id });
                self.act(ops::START, op, args, None, STARTING).await
            }
            StackStep::Stop { id, grace, .. } => {
                let args = json!({ "id": id, "grace": grace });
                self.act(ops::STOP, op, args, *grace, STOPPING).await
            }
            StackStep::Restart { id, grace, .. } => {
                let args = json!({ "id": id, "grace": grace });
                self.act(ops::RESTART, op, args, *grace, RESTARTING).await
            }
            StackStep::Remove { container, .. } => {
                let args = json!({ "container": container });
                match self.act(ops::REMOVE, op, args, None, REMOVING).await {
                    Err(Ending::Refused(told)) if GONE.contains(&told.key.as_str()) => {
                        Ok(Finished::default())
                    }
                    removed => removed,
                }
            }
            StackStep::RemoveNetwork { name, id } => {
                let args = json!({ "id": id });
                let removed = self.act(ops::NETWORK_REMOVE, op, args, None, REMOVING_NETWORK);
                match removed.await {
                    Err(Ending::Refused(told)) => {
                        tracing::warn!(
                            network = name,
                            key = told.key,
                            "a network of a stack stays"
                        );
                        Ok(Finished::default())
                    }
                    removed => removed,
                }
            }
            StackStep::Wait {
                service, id, until, ..
            } => {
                let id = id.as_ref().or_else(|| way.id_of(service));
                self.watch(id.ok_or_else(broken)?, *until).await?;
                Ok(Finished::default())
            }
        }
    }

    async fn act(
        &self,
        what: &str,
        op: &str,
        mut args: Value,
        grace: Option<u32>,
        words: &str,
    ) -> Result<Finished, Ending> {
        self.report(0, None, words).await;
        args["op"] = json!(op);
        let grace = Duration::from_secs(grace.unwrap_or_default().into());
        self.carry(&Errand {
            patience: PATIENCE + grace,
            ..errand(what, op, args, Hidden::Nothing)
        })
        .await?;
        Ok(Finished::default())
    }

    async fn watch(&self, id: &ContainerId, until: Until) -> Result<(), Ending> {
        self.report(0, None, WAITING).await;
        let since = self.clock.now();
        let mut watch = Watch::default();
        let mut silence = Silence::default();
        loop {
            if let Some(ending) = self.halted() {
                return Err(ending);
            }
            let seen = ask::<ContainerDetail>(self.host, ops::GET, json!({ "id": id })).await;
            silence.heard(&seen);
            let now = self.clock.now();
            let over = |watch: &Watch| watch.is_over(until, now - since);
            let pause = match seen {
                Ok(seen) => {
                    silence.tries = 0;
                    match watch.verdict(until, &seen, now) {
                        Some(verdict) => return verdict.map_err(Ending::Refused),
                        None => match over(&watch) {
                            Some(told) => return Err(Ending::Refused(told)),
                            None => GLANCE,
                        },
                    }
                }
                Err(error) => {
                    let told = Told::by_the_agent(&error);
                    let is_gone = told
                        .as_ref()
                        .is_some_and(|told| GONE.contains(&told.key.as_str()));
                    tracing::warn!(container = %id, %error, "a container that is waited for is not seen");
                    let is_silent = silence.is_too_long(&error, true, Instant::now());
                    if is_gone || is_silent || over(&watch).is_some() {
                        return Err(told.map_or(Ending::Lost, Ending::Refused));
                    }
                    PAUSE
                }
            };
            sleep(pause).await;
        }
    }
}

impl Finished {
    fn anew() -> Self {
        Self {
            is_new: true,
            ..Self::default()
        }
    }

    fn told(op: &str, answer: Value) -> Result<Self, Ending> {
        let made: Option<Self> = serde_json::from_value(answer).ok();
        made.filter(|made| made.id.is_some()).ok_or_else(|| {
            tracing::error!(operation = op, "it is not told which container was made");
            broken()
        })
    }
}

impl Way<'_> {
    fn finished(&self) -> impl Iterator<Item = (&StackStep, &Finished)> {
        self.steps.iter().map(|one| &one.step).zip(self.done)
    }

    fn pinned(&self, spec: &Spec) -> Result<Spec, Ending> {
        let digest = self.finished().find_map(|(step, done)| match step {
            StackStep::Pull { reference } if *reference == spec.image.reference => {
                done.image.clone()
            }
            _ => None,
        });
        let mut spec = spec.clone();
        spec.image.digest = Some(digest.ok_or_else(broken)?);
        Ok(spec)
    }

    fn id_of(&self, wanted: &str) -> Option<&ContainerId> {
        let made = self.finished().filter_map(|(step, done)| match step {
            StackStep::Create { service, .. } | StackStep::Recreate { service, .. }
                if service.as_str() == wanted =>
            {
                done.id.as_ref()
            }
            _ => None,
        });
        made.last()
    }
}

impl Trail {
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn is_begun(&self) -> bool {
        self.is_begun
    }

    fn changed_by(&mut self, step: &StackStep) {
        let name = name_of(step);
        if !self.changed.iter().any(|changed| changed == name) {
            self.changed.push(name.to_owned());
        }
    }

    fn broken_by(&mut self, step: &StackStep, ending: &Ending) {
        let trace = trace_of(step, ending);
        self.is_begun = trace != Trace::Nothing;
        if trace == Trace::Changed {
            self.changed_by(step);
        }
    }

    pub(super) fn told(&self, reason: &Reason, texts: &dyn Texts, lang: &str) -> Reason {
        let cause = reason.spoken(texts, lang);
        let cause = cause
            .strip_prefix(&self.name)
            .and_then(|rest| rest.strip_prefix(": "))
            .unwrap_or(&cause)
            .trim_end_matches('.');
        let mut params = Map::from_iter([
            ("name".to_owned(), json!(self.name)),
            ("cause".to_owned(), json!(cause)),
        ]);
        let key = if self.changed.is_empty() {
            UNTOUCHED
        } else {
            let changed = some_of(&self.changed, texts, lang);
            params.insert("changed".to_owned(), json!(changed));
            PARTLY
        };
        Reason {
            key: key.to_owned(),
            params,
        }
    }
}

impl Watch {
    fn verdict(
        &mut self,
        until: Until,
        seen: &ContainerDetail,
        now: DateTime<Utc>,
    ) -> Option<Result<(), Told>> {
        let one = &seen.view;
        let health = one.health.as_deref();
        let health = health.filter(|health| HEALTH.contains(health));
        self.has_check = health.is_some();
        if one.running && !NOT_AT_WORK.contains(&one.status.as_str()) {
            self.downs = 0;
            let former = self.run.take();
            let former = former.filter(|(started, _)| *started == one.started_at);
            let (started, since) = former.unwrap_or_else(|| (one.started_at.clone(), now));
            self.run = Some((started, since));
            return match health {
                Some(UNHEALTHY) => Some(Err(Told::plain(IS_UNHEALTHY))),
                _ if until == Until::Completed => None,
                Some(HEALTHY) => Some(Ok(())),
                None if now - since >= STEADY_FOR => Some(Ok(())),
                _ => None,
            };
        }
        self.run = None;
        self.downs += 1;
        let spec = seen.spec.as_ref();
        let is_kept_up = spec.is_none_or(|spec| spec.restart == Restart::Always);
        let has_ended = ENDED.contains(&one.status.as_str());
        let may_end = match until {
            Until::Up => !is_kept_up,
            Until::Healthy => !is_kept_up && !self.has_check,
            Until::Completed => true,
        };
        if has_ended && one.exit_code == 0 && may_end {
            return Some(Ok(()));
        }
        let is_down = if is_kept_up {
            self.downs >= DOWNS
        } else {
            has_ended
        };
        is_down.then(|| {
            Err(match (has_ended, is_kept_up) {
                (false, _) => Told::plain(NOT_RUNNING),
                (true, true) => with_code(FALLS, one.exit_code),
                (true, false) => with_code(EXITED, one.exit_code),
            })
        })
    }

    fn is_over(&self, until: Until, waited: TimeDelta) -> Option<Told> {
        let (patience, key) = match (until, self.has_check) {
            (Until::Completed, _) => (COMPLETED_PATIENCE, NOT_COMPLETED),
            (Until::Up | Until::Healthy, true) => (HEALTHY_PATIENCE, NOT_HEALTHY),
            (Until::Up | Until::Healthy, false) => (UP_PATIENCE, NOT_UP),
        };
        (waited >= patience).then(|| Told::plain(key))
    }
}

fn with_code(key: &str, code: i64) -> Told {
    Told {
        params: Map::from_iter([("code".to_owned(), json!(code))]),
        ..Told::plain(key)
    }
}

fn broken() -> Ending {
    Ending::Refused(Told::plain(ops::BAD_ANSWER))
}

fn errand<'a>(op: &'a str, number: &'a str, args: Value, hidden: Hidden<'a>) -> Errand<'a> {
    Errand {
        op,
        number,
        args,
        patience: PATIENCE,
        hidden,
    }
}

fn of_service<'a>(
    row: &'a operation::Model,
    service: &'a AdoptedName,
    spec: &'a Spec,
) -> Hidden<'a> {
    Hidden::OfService {
        sealed: row.values_sealed.as_deref(),
        service: service.as_str(),
        spec,
    }
}

fn trace_of(step: &StackStep, ending: &Ending) -> Trace {
    let is_unknown = matches!(
        ending,
        Ending::Doubtful(_) | Ending::Lost | Ending::Stalled | Ending::Stuck(..)
    );
    let refused = match ending {
        Ending::Refused(told) => Some(told.key.as_str()),
        _ => None,
    };
    let is_changed = match step {
        StackStep::Create { .. } => may_leave_a_container(ending),
        StackStep::Recreate { .. } if refused == Some(ROLLED_BACK) => return Trace::Undone,
        StackStep::Recreate { .. } => {
            is_unknown || refused.is_some_and(|key| [NOT_RETURNED, ops::BAD_ANSWER].contains(&key))
        }
        StackStep::Start { .. }
        | StackStep::Stop { .. }
        | StackStep::Restart { .. }
        | StackStep::Remove { .. } => {
            is_unknown
                || refused
                    .is_some_and(|key| key.starts_with(FAILED) && !BEFORE_BEGUN.contains(&key))
        }
        StackStep::Pull { .. }
        | StackStep::Volume { .. }
        | StackStep::Network { .. }
        | StackStep::Folder { .. }
        | StackStep::RemoveNetwork { .. }
        | StackStep::Wait { .. } => false,
    };
    if is_changed {
        Trace::Changed
    } else {
        Trace::Nothing
    }
}

fn is_change(step: &StackStep) -> bool {
    matches!(
        step,
        StackStep::Create { .. }
            | StackStep::Recreate { .. }
            | StackStep::Start { .. }
            | StackStep::Stop { .. }
            | StackStep::Restart { .. }
            | StackStep::Remove { .. }
    )
}

fn left_by(step: &StackStep) -> Option<Reason> {
    match step {
        StackStep::Volume { name } => Some(kept(LEFT_VOLUME, name.as_str())),
        StackStep::Network { name } => Some(kept(LEFT_NETWORK, name.as_str())),
        _ => None,
    }
}

fn name_of(step: &StackStep) -> &str {
    match step {
        StackStep::Pull { reference } => reference.as_str(),
        StackStep::Volume { name } | StackStep::Network { name } => name.as_str(),
        StackStep::Folder { folder, .. } => folder.as_str(),
        StackStep::Create { spec, .. } | StackStep::Recreate { spec, .. } => spec.name.as_str(),
        StackStep::Start { name, .. }
        | StackStep::Stop { name, .. }
        | StackStep::Restart { name, .. }
        | StackStep::Remove { name, .. }
        | StackStep::RemoveNetwork { name, .. }
        | StackStep::Wait { name, .. } => name,
    }
}

fn service_of(step: &StackStep) -> Option<&str> {
    match step {
        StackStep::Create { service, .. } | StackStep::Recreate { service, .. } => {
            Some(service.as_str())
        }
        StackStep::Start { service, .. }
        | StackStep::Stop { service, .. }
        | StackStep::Restart { service, .. }
        | StackStep::Remove { service, .. }
        | StackStep::Wait { service, .. } => Some(service),
        StackStep::Pull { .. }
        | StackStep::Volume { .. }
        | StackStep::Network { .. }
        | StackStep::Folder { .. }
        | StackStep::RemoveNetwork { .. } => None,
    }
}

fn services_of(steps: &[Planned]) -> Vec<&str> {
    let mut services = Vec::new();
    for service in steps.iter().filter_map(|one| service_of(&one.step)) {
        if !services.contains(&service) {
            services.push(service);
        }
    }
    services
}

fn place_of(step: &StackStep, services: &[&str]) -> Option<Place> {
    let service = service_of(step)?;
    let place = services.iter().position(|one| *one == service)?;
    Some(Place {
        number: place + 1,
        count: services.len(),
    })
}

pub(super) fn some_of(names: &[String], texts: &dyn Texts, lang: &str) -> String {
    let (shown, more) = names.split_at(names.len().min(NAMES_SHOWN));
    let shown = shown.join(", ");
    if more.is_empty() {
        return shown;
    }
    say(
        texts,
        lang,
        MORE,
        json!({ "names": shown, "count": more.len() }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl Texts for Echo {
        fn text(&self, _: &str, key: &str, params: &Value) -> Option<String> {
            (key == MORE).then(|| format!("{} +{}", params["names"], params["count"]))
        }
    }

    fn view(
        status: &str,
        health: Option<&str>,
        code: i64,
        restart: &str,
        start: &str,
    ) -> ContainerDetail {
        let is_running = ["paused", "running"].contains(&status);
        let seen = json!({
            "id": "a", "name": "web", "kind": "own", "reasons": [], "shares_ids": false,
            "is_previous": false, "status": status,
            "running": is_running,
            "health": health, "exit_code": code, "started_at": start, "image": "nginx",
            "labels": {}, "ports": [], "record": null, "previous": null, "mounts": [],
            "spec": {
                "name": "web", "image": { "reference": "docker.io/library/nginx:1.29" },
                "restart": restart,
            },
        });
        serde_json::from_value(seen).expect("a container")
    }

    fn told(verdict: Option<Result<(), Told>>) -> Option<Result<(), String>> {
        verdict.map(|verdict| verdict.map_err(|told| told.key))
    }

    #[test]
    fn a_container_without_a_check_works_after_ten_seconds_of_one_run() {
        let mut watch = Watch::default();
        let mut at = |second: i64, start: &str| {
            let now = DateTime::<Utc>::UNIX_EPOCH + TimeDelta::seconds(second);
            let view = view("running", None, 0, "always", start);
            told(watch.verdict(Until::Up, &view, now))
        };
        assert_eq!(at(0, "first"), None);
        assert_eq!(at(9, "first"), None);
        assert_eq!(at(12, "second"), None);
        assert_eq!(at(21, "second"), None);
        assert_eq!(at(22, "second"), Some(Ok(())));
    }

    #[test]
    fn a_container_that_is_down_is_judged_by_its_code_and_by_what_it_is_waited_for() {
        let failed = |key: &str| Some(Err(key.to_owned()));
        for (until, health, code, restart, first, second) in [
            (Until::Up, None, 0, "no", Some(Ok(())), None),
            (Until::Up, None, 2, "no", failed(EXITED), None),
            (Until::Up, None, 0, "always", None, failed(FALLS)),
            (
                Until::Healthy,
                Some("starting"),
                0,
                "no",
                failed(EXITED),
                None,
            ),
            (Until::Healthy, None, 0, "no", Some(Ok(())), None),
            (Until::Completed, None, 0, "always", Some(Ok(())), None),
            (
                Until::Completed,
                None,
                2,
                "on-failure",
                failed(EXITED),
                None,
            ),
        ] {
            let mut watch = Watch::default();
            let now = DateTime::<Utc>::UNIX_EPOCH;
            let view = view("exited", health, code, restart, "first");
            let mut glance = || told(watch.verdict(until, &view, now));
            assert_eq!(glance(), first, "{until:?} {code} {restart}");
            if first.is_none() {
                assert_eq!(glance(), second, "{until:?} {code} {restart}");
            }
        }
    }

    #[test]
    fn a_paused_container_does_not_work() {
        let mut watch = Watch::default();
        let now = DateTime::<Utc>::UNIX_EPOCH;
        let paused = view("paused", Some("healthy"), 0, "always", "first");
        assert_eq!(told(watch.verdict(Until::Up, &paused, now)), None);
        let failed = Some(Err(NOT_RUNNING.to_owned()));
        assert_eq!(told(watch.verdict(Until::Up, &paused, now)), failed);
    }

    #[test]
    fn a_change_that_may_have_begun_is_a_change() {
        let on = |step: &str| -> StackStep {
            let id = "a".repeat(64);
            let one = json!({
                "service": "web", "name": "web", "id": id, "container": { "id": id },
            });
            serde_json::from_value(json!({ step: one })).expect("a step")
        };
        let spec = json!({
            "name": "web", "image": { "reference": "docker.io/library/nginx:1.29" },
            "restart": "always",
        });
        let create = json!({ "create": { "service": "web", "spec": spec } });
        let create: StackStep = serde_json::from_value(create).expect("a step");
        let recreate =
            json!({ "recreate": { "service": "web", "id": "a".repeat(64), "spec": spec } });
        let recreate: StackStep = serde_json::from_value(recreate).expect("a step");
        let off = || Told::plain("containers.failed.engine_off");
        for (step, ending, is_changed) in [
            (on("stop"), Ending::Refused(off()), true),
            (on("start"), Ending::Refused(Told::plain(BUSY)), false),
            (on("restart"), Ending::Stopped, false),
            (on("remove"), Ending::Unsent(off()), false),
            (on("remove"), Ending::Lost, true),
            (create.clone(), Ending::Refused(Told::plain(BUSY)), false),
            (create, Ending::Refused(off()), true),
            (recreate.clone(), Ending::Refused(off()), false),
            (recreate, Ending::Doubtful(off()), true),
        ] {
            let trace = trace_of(&step, &ending);
            assert_eq!(trace == Trace::Changed, is_changed, "{step:?}");
        }
    }

    #[test]
    fn patience_depends_on_what_is_waited_for() {
        for (until, has_check, minutes, key) in [
            (Until::Up, false, 5, NOT_UP),
            (Until::Up, true, 15, NOT_HEALTHY),
            (Until::Healthy, true, 15, NOT_HEALTHY),
            (Until::Completed, false, 30, NOT_COMPLETED),
        ] {
            let watch = Watch {
                has_check,
                ..Watch::default()
            };
            let limit = TimeDelta::minutes(minutes);
            assert!(
                watch
                    .is_over(until, limit - TimeDelta::seconds(1))
                    .is_none()
            );
            let told = watch.is_over(until, limit).expect("the end of patience");
            assert_eq!(told.key, key);
        }
    }

    #[test]
    fn no_more_than_five_names_are_told() {
        let names: Vec<String> = ('a'..='g').map(String::from).collect();
        assert_eq!(some_of(&names[..5], &Echo, "en"), "a, b, c, d, e");
        assert_eq!(some_of(&names, &Echo, "en"), "\"a, b, c, d, e\" +2");
    }
}
