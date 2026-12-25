use std::time::{Duration, SystemTime};

use keel_containers_engine::ContainerState;
use keel_containers_rules::body;
use keel_containers_rules::gate::{self, Operation as Wanted};
use keel_containers_rules::kind::Kind;
use keel_containers_rules::names::{
    AdoptedName, ContainerId, Digest, ImageRef, Name, OperationId, Text,
};
use keel_containers_rules::policy::ContainerIds;
use keel_containers_rules::spec::{Image, RecordedSpec, Restart, Spec, Variable};
use keel_containers_rules::taint::Seen;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::changes::{in_progress, kind as kind_of, remove, stop};
use crate::containers::{ContainerRecord, Former, Made, Number, Numbered, Pending, Want};
use crate::create::{NewFile, engine_name, name_is_free, secrets_of};
use crate::error::Error;
use crate::files::{HeldFile, Owner};
use crate::keys::Mark;
use crate::lock::Guard;
use crate::look::{Look, Watched, ids_of};
use crate::operations::{Done, Failure, Operation, Outcome};
use crate::refused::Refused;
use crate::secrets::Secrets;
use crate::server::{CHANGING, Held, READING, Server};
use crate::store::Entry;

const HEALTHY_FOR: Duration = Duration::from_secs(60);
const MOST_PATIENCE: Duration = Duration::from_secs(15 * 60);
const USUAL_GRACE: u64 = 10;
const MOST_GRACE: u64 = 600;
const NANO: u64 = 1_000_000_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateStart {
    pub op: OperationId,
    pub id: ContainerId,
    pub reference: Option<ImageRef>,
    pub digest: Digest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recreate {
    pub op: OperationId,
    pub id: ContainerId,
    pub spec: Spec,
    #[serde(default)]
    pub files: Vec<NewFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adopt {
    pub op: OperationId,
    pub id: ContainerId,
    pub stack: Option<AdoptedName>,
    pub service: Option<AdoptedName>,
    pub spec: Spec,
    #[serde(default)]
    pub files: Vec<NewFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRevert {
    pub op: OperationId,
    pub id: ContainerId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    Going { step: Step },
    Waiting { until: u64 },
    Finished(Outcome),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Stop,
    Rename,
    Create,
    Start,
    Check,
    Commit,
    UndoStop,
    UndoRemove,
    UndoRename,
    UndoStart,
}

impl Step {
    const EVERY: [Self; 10] = [
        Self::Stop,
        Self::Rename,
        Self::Create,
        Self::Start,
        Self::Check,
        Self::Commit,
        Self::UndoStop,
        Self::UndoRemove,
        Self::UndoRename,
        Self::UndoStart,
    ];

    fn text(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Rename => "rename",
            Self::Create => "create",
            Self::Start => "start",
            Self::Check => "check",
            Self::Commit => "commit",
            Self::UndoStop => "undo-stop",
            Self::UndoRemove => "undo-remove",
            Self::UndoRename => "undo-rename",
            Self::UndoStart => "undo-start",
        }
    }

    fn of(operation: &Operation) -> Result<Self, Refused> {
        let step = operation.step.as_ref().map(Name::as_str);
        Self::EVERY
            .into_iter()
            .find(|known| Some(known.text()) == step)
            .ok_or_else(|| Refused::new("containers.failed.not_a_change"))
    }

    fn name(self) -> Result<Name, Refused> {
        kind_of(self.text())
    }

    fn is_undoing(self) -> bool {
        matches!(
            self,
            Self::UndoStop | Self::UndoRemove | Self::UndoRename | Self::UndoStart
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Update,
    Recreate,
    Adopt,
    Revert,
}

impl Change {
    const EVERY: [Self; 4] = [Self::Update, Self::Recreate, Self::Adopt, Self::Revert];

    fn text(self) -> &'static str {
        match self {
            Self::Update => "update.start",
            Self::Recreate => "recreate",
            Self::Adopt => "adopt",
            Self::Revert => "update.revert",
        }
    }

    fn of(operation: &Operation) -> Option<Self> {
        Self::EVERY
            .into_iter()
            .find(|known| known.text() == operation.kind.as_str())
    }

    fn wanted(self, target: &Seen) -> Wanted<'_> {
        match self {
            Self::Adopt => Wanted::Adopt { target },
            Self::Recreate => Wanted::Recreate { target },
            Self::Revert => Wanted::UpdateRevert {
                target,
                recorded: None,
            },
            Self::Update => Wanted::UpdateStart { target },
        }
    }
}

struct Underway {
    change: Change,
    number: Number,
    record: ContainerRecord,
    pending: Pending,
}

struct Old<'a> {
    container: &'a Watched,
    entry: &'a Numbered,
    made: &'a Made,
}

struct Replaced {
    id: String,
    name: String,
}

impl Underway {
    fn replaced(&self) -> Result<Replaced, Refused> {
        let former = self.pending.former.as_ref();
        former
            .map(|former| Replaced {
                id: former.id.to_string(),
                name: former.name.to_string(),
            })
            .or_else(|| {
                let current = &self.record.current;
                Some(Replaced {
                    id: current.bound.as_ref()?.id.to_string(),
                    name: current.engine_name.to_string(),
                })
            })
            .ok_or_else(broken)
    }

    fn parked(&self) -> String {
        let tail = self.pending.operation.as_str().to_ascii_lowercase();
        format!("{}-previous-{tail}", self.record.current.spec.name)
    }

    fn successor(&self) -> Result<&Made, Refused> {
        match self.change {
            Change::Update | Change::Recreate => self.pending.next.as_ref(),
            Change::Adopt => Some(&self.record.current),
            Change::Revert => self.record.previous.as_ref(),
        }
        .ok_or_else(broken)
    }

    fn successor_id(&self) -> Result<Option<&str>, Refused> {
        let bound = self.successor()?.bound.as_ref();
        Ok(bound.map(|bound| bound.id.as_str()))
    }

    fn bind(&mut self, made: Made) {
        match self.change {
            Change::Update | Change::Recreate => self.pending.next = Some(made),
            Change::Adopt => self.record.current = made,
            Change::Revert => self.record.previous = Some(made),
        }
        self.record.pending = Some(self.pending.clone());
    }
}

pub(crate) fn goes_on(operation: &Operation) -> bool {
    Change::of(operation).is_some() && operation.step.is_some()
}

pub(crate) fn is_driven(operation: &Operation) -> bool {
    matches!(
        Step::of(operation),
        Ok(Step::Stop | Step::Rename | Step::Create | Step::Start)
    )
}

fn broken() -> Refused {
    Refused::new("containers.failed.state").with("message", "the change has lost its containers")
}

impl Server {
    pub fn update_start(&self, request: &UpdateStart) -> Result<Progress, Refused> {
        self.change(Change::Update, &request.op, request, |held| {
            let look = &held.look;
            let old = self.own(look, &request.id, Change::Update)?;
            let mut spec = known_spec(&old.made.spec, &old.container.inspect.raw)?;
            spec.image = Image {
                reference: request.reference.clone().unwrap_or(spec.image.reference),
                digest: Some(request.digest.clone()),
            };
            self.replace(
                held,
                &old,
                spec,
                &old.made.files,
                &request.op,
                Change::Update,
            )
        })
    }

    pub fn recreate(&self, request: &Recreate) -> Result<Progress, Refused> {
        let secrets = secrets_of(&request.spec, &request.files);
        let changed = self.change(Change::Recreate, &request.op, request, |held| {
            let look = &held.look;
            let old = self.own(look, &request.id, Change::Recreate)?;
            let (number, record) = (old.entry.number, &old.entry.container);
            if !request.files.is_empty() {
                self.may_change(look, &Owner::Container(number), Wanted::FilePut)?;
            }
            let files = self.put_files(held, number, record, &request.spec, &request.files)?;
            let (spec, op) = (request.spec.clone(), &request.op);
            self.replace(held, &old, spec, &files, op, Change::Recreate)
        });
        changed.map_err(|refused| refused.hiding(&secrets))
    }

    pub fn adopt(&self, request: &Adopt) -> Result<Progress, Refused> {
        let secrets = secrets_of(&request.spec, &request.files);
        let changed = self.change(Change::Adopt, &request.op, request, |held| {
            self.take(held, request)
        });
        changed.map_err(|refused| refused.hiding(&secrets))
    }

    pub fn update_revert(&self, request: &UpdateRevert) -> Result<Progress, Refused> {
        self.change(Change::Revert, &request.op, request, |held| {
            let look = &held.look;
            let Old {
                container, entry, ..
            } = self.own(look, &request.id, Change::Revert)?;
            let recorded = entry.container.previous.as_ref();
            let recorded = recorded
                .and_then(|made| made.bound.as_ref())
                .map(|bound| bound.id.as_str())
                .ok_or_else(|| Refused::new("containers.failed.no_previous"))?;
            let target = look.expect(recorded)?;
            gate::allowed(
                Wanted::UpdateRevert {
                    target: &target.seen,
                    recorded: Some(recorded),
                },
                &container.seen,
                &look.taint,
                &look.facts.bounds,
            )?;
            let mut record = entry.container.clone();
            record.pending = Some(Pending {
                operation: request.op.clone(),
                next: None,
                former: None,
                was_running: container.is_running(),
            });
            let containers = self.store.containers();
            containers.save(&held.guard, entry.number, &record)?;
            Ok((entry.number, None))
        })
    }

    pub fn advance(&self, op: &OperationId, now: SystemTime) -> Result<Progress, Refused> {
        self.advance_with(op, now, None)
    }

    pub fn unfinished_changes(&self) -> Result<Vec<OperationId>, Refused> {
        let mut found = Vec::new();
        for entry in self.store.operations().list()? {
            match entry {
                Entry::Whole(operation) => {
                    if goes_on(&operation) && operation.outcome.is_none() {
                        found.push(operation.id);
                    }
                }
                Entry::Broken(broken) => {
                    tracing::warn!(file = broken.file, reason = %broken.reason, "an operation is not read");
                }
            }
        }
        Ok(found)
    }

    pub fn settle(&self) -> Result<(), Refused> {
        let held = self.hold()?;
        for entry in &held.look.records {
            let Some(pending) = &entry.container.pending else {
                continue;
            };
            let operation = self.store.operations().get(&pending.operation)?;
            if operation.is_some_and(|operation| operation.outcome.is_none()) {
                continue;
            }
            let made = &entry.container.current;
            if made.bound.is_none() && pending.former.is_none() {
                if let Some(id) = self.id_of(&held.look, made.engine_name.as_str())? {
                    remove(&held.look, &id)?;
                }
                self.store.containers().remove(&held.guard, entry.number)?;
            } else {
                self.forget_change(&held, entry)?;
            }
        }
        let (volumes, networks) = (&held.look.volumes, &held.look.networks);
        self.store
            .ours()
            .forget_gone(&held.guard, volumes, networks)?;
        Ok(())
    }

    fn change<R: Serialize>(
        &self,
        change: Change,
        op: &OperationId,
        request: &R,
        prepare: impl FnOnce(&Held<'_>) -> Result<(Number, Option<Spec>), Refused>,
    ) -> Result<Progress, Refused> {
        let args = self.args(request)?;
        let kind = kind_of(change.text())?;
        let spec = match self.begin_change(op, &kind, &args, prepare)? {
            Some(spec) => spec,
            None => return self.advance(op, SystemTime::now()),
        };
        loop {
            let progress = self.advance_with(op, SystemTime::now(), spec.as_ref())?;
            match progress {
                Progress::Going { step } if !step.is_undoing() && step != Step::Check => {}
                other => return Ok(other),
            }
        }
    }

    fn begin_change(
        &self,
        op: &OperationId,
        kind: &Name,
        args: &Mark,
        prepare: impl FnOnce(&Held<'_>) -> Result<(Number, Option<Spec>), Refused>,
    ) -> Result<Option<Option<Spec>>, Refused> {
        let guard = self.lock()?;
        let operations = self.store.operations();
        if let Some(earlier) = operations.earlier(op, kind, args)?
            && (earlier.outcome.is_some() || earlier.step.is_some())
        {
            return Ok(None);
        }
        let held = self.held(guard)?;
        operations.begin(&held.guard, op, kind, args, SystemTime::now())?;
        if let Some(entry) = held.look.records.iter().find(|entry| {
            let pending = entry.container.pending.as_ref();
            pending.is_some_and(|pending| pending.operation == *op)
        }) {
            self.forget_change(&held, entry)?;
        }
        let held = self.held(held.guard)?;
        match prepare(&held) {
            Ok((number, spec)) => {
                let (step, now) = (Step::Stop.name()?, SystemTime::now());
                operations.step(&held.guard, op, &step, Some(number), now)?;
                Ok(Some(spec))
            }
            Err(refused) => {
                self.finish(&held.guard, op, Err(refused.clone()))?;
                Err(refused)
            }
        }
    }

    fn forget_change(&self, held: &Held<'_>, entry: &Numbered) -> Result<(), Refused> {
        let containers = self.store.containers();
        let mut record = entry.container.clone();
        let is_adopted = record
            .pending
            .take()
            .is_some_and(|pending| pending.former.is_some());
        if is_adopted {
            containers.remove(&held.guard, entry.number)?;
        } else {
            containers.save(&held.guard, entry.number, &record)?;
        }
        Ok(())
    }

    fn own<'a>(
        &self,
        look: &'a Look,
        id: &ContainerId,
        change: Change,
    ) -> Result<Old<'a>, Refused> {
        let container = look.expect(id.as_str())?;
        self.is_at_rest(look, container)?;
        let Some((entry, made)) = look.recorded(&container.seen.id) else {
            let target = &container.seen;
            gate::allowed(
                change.wanted(target),
                target,
                &look.taint,
                &look.facts.bounds,
            )?;
            return Err(Refused::new("containers.denied.adopt_first"));
        };
        self.is_current(look, container)?;
        Ok(Old {
            container,
            entry,
            made,
        })
    }

    fn replace(
        &self,
        held: &Held<'_>,
        old: &Old<'_>,
        spec: Spec,
        files: &[HeldFile],
        op: &OperationId,
        change: Change,
    ) -> Result<(Number, Option<Spec>), Refused> {
        let look = &held.look;
        let Old {
            container, entry, ..
        } = old;
        let image = self.image(look, &spec.image)?;
        let ids = self.recorded_ids(&entry.container)?;
        let ready = self.ready(look, &spec, op, &image, ids, files)?;
        name_is_free(look, ready.engine_name())?;
        gate::allowed(
            change.wanted(&ready.target),
            &container.seen,
            &look.taint,
            &look.facts.bounds,
        )?;
        let mut record = entry.container.clone();
        record.pending = Some(Pending {
            operation: op.clone(),
            next: Some(Made {
                engine_name: engine_name(ready.engine_name())?,
                image: ready.digest.clone(),
                spec: ready.recorded_spec(),
                files: files.to_vec(),
                bound: None,
            }),
            former: None,
            was_running: container.is_running(),
        });
        let containers = self.store.containers();
        containers.save(&held.guard, entry.number, &record)?;
        Ok((entry.number, Some(spec)))
    }

    fn take(&self, held: &Held<'_>, request: &Adopt) -> Result<(Number, Option<Spec>), Refused> {
        let look = &held.look;
        let container = look.expect(request.id.as_str())?;
        self.is_at_rest(look, container)?;
        if container.seen.verdict.kind != Kind::Foreign {
            gate::allowed(
                Wanted::Adopt {
                    target: &container.seen,
                },
                &container.seen,
                &look.taint,
                &look.facts.bounds,
            )?;
        }
        let keeps_data = !request.spec.volumes.is_empty() || !request.spec.folders.is_empty();
        if keeps_data && !ids_of(&container.inspect.raw).is_empty() {
            return Err(Refused::new("containers.failed.other_user_numbers"));
        }
        let refusals = request.spec.check_before_resolving(&self.policy);
        if !refusals.is_empty() {
            return Err(refusals.into());
        }
        let image = self.image(look, &request.spec.image)?;
        let ids = self.new_ids(held)?;
        let name = body::engine_name(&request.spec.name, &request.op);
        name_is_free(look, &name)?;
        let mut record = ContainerRecord {
            want: Want::Running,
            stack: request.stack.clone(),
            service: request.service.clone(),
            first_id: ids.map(ContainerIds::first),
            current: Made {
                engine_name: engine_name(&name)?,
                image: image.digest.clone(),
                spec: request.spec.without_secrets(),
                files: Vec::new(),
                bound: None,
            },
            previous: None,
            pending: Some(Pending {
                operation: request.op.clone(),
                next: None,
                former: Some(Former {
                    id: request.id.clone(),
                    name: engine_name(&container.seen.name)?,
                }),
                was_running: container.is_running(),
            }),
        };
        let containers = self.store.containers();
        let number = containers.add(&held.guard, &record)?;
        let taken = self
            .put_files(held, number, &record, &request.spec, &request.files)
            .and_then(|files| {
                let ready = self.ready(look, &request.spec, &request.op, &image, ids, &files)?;
                gate::allowed(
                    Wanted::Adopt {
                        target: &ready.target,
                    },
                    &container.seen,
                    &look.taint,
                    &look.facts.bounds,
                )?;
                record.current.files = files;
                record.current.spec = ready.recorded_spec();
                Ok(containers.save(&held.guard, number, &record)?)
            });
        if let Err(refused) = taken {
            containers.remove(&held.guard, number)?;
            return Err(refused);
        }
        Ok((number, Some(request.spec.clone())))
    }

    fn recorded_ids(&self, record: &ContainerRecord) -> Result<Option<ContainerIds>, Refused> {
        let Some(first) = record.first_id else {
            return Ok(None);
        };
        let ids = self.policy.id_range().recorded(first);
        ids.map(Some)
            .ok_or_else(|| Refused::new("containers.failed.range_moved"))
    }

    fn underway(&self, operation: &Operation) -> Result<Underway, Refused> {
        let change =
            Change::of(operation).ok_or_else(|| Refused::new("containers.failed.not_a_change"))?;
        let number = operation.container.ok_or_else(broken)?;
        let record = self.store.containers().get(number)?;
        let record = record.ok_or(Error::UnknownContainer(number))?;
        let pending = record.pending.clone().ok_or_else(broken)?;
        if pending.operation != operation.id {
            return Err(in_progress(&pending.operation));
        }
        Ok(Underway {
            change,
            number,
            record,
            pending,
        })
    }

    fn advance_with(
        &self,
        op: &OperationId,
        now: SystemTime,
        spec: Option<&Spec>,
    ) -> Result<Progress, Refused> {
        let operation = self
            .store
            .operations()
            .get(op)?
            .ok_or_else(|| Error::UnknownOperation(op.clone()))?;
        if let Some(outcome) = operation.outcome {
            return Ok(Progress::Finished(outcome));
        }
        let step = Step::of(&operation)?;
        match self.act(&operation, step, now, spec) {
            Err(refused) if refused.is_passing() => Err(refused),
            Err(refused) => {
                let guard = self.lock()?;
                if self.has_moved(op, step)? {
                    return Ok(Progress::Going { step });
                }
                self.turn_back(&guard, &operation, step, &refused, now)
            }
            done => done,
        }
    }

    fn has_moved(&self, op: &OperationId, step: Step) -> Result<bool, Refused> {
        let operation = self.store.operations().get(op)?;
        let operation = operation.ok_or_else(|| Error::UnknownOperation(op.clone()))?;
        Ok(operation.outcome.is_some() || Step::of(&operation)? != step)
    }

    fn act(
        &self,
        operation: &Operation,
        step: Step,
        now: SystemTime,
        spec: Option<&Spec>,
    ) -> Result<Progress, Refused> {
        match step {
            Step::Stop => self.stop_replaced(operation, now),
            Step::Check => self.check_new(operation, now),
            Step::UndoStop => self.stop_new(operation, now),
            _ => {
                let held = self.hold()?;
                if self.has_moved(&operation.id, step)? {
                    return Ok(Progress::Going { step });
                }
                match step {
                    Step::Rename => self.park(&held, operation, now),
                    Step::Create => self.create_next(&held, operation, now, spec),
                    Step::Start => self.start_new(&held, operation, now),
                    Step::Commit => self.commit(&held, operation, now),
                    Step::UndoRemove => self.remove_new(&held, operation, now),
                    Step::UndoRename => self.unpark(&held, operation, now),
                    Step::UndoStart => self.start_replaced(&held, operation, now),
                    Step::Stop | Step::Check | Step::UndoStop => Err(broken()),
                }
            }
        }
    }

    fn go(
        &self,
        guard: &Guard<'_>,
        op: &OperationId,
        step: Step,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let operations = self.store.operations();
        operations.step(guard, op, &step.name()?, None, now)?;
        Ok(Progress::Going { step })
    }

    fn turn_back(
        &self,
        guard: &Guard<'_>,
        operation: &Operation,
        step: Step,
        refused: &Refused,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let operations = self.store.operations();
        let next = match step {
            Step::Stop | Step::Rename | Step::Create => Step::UndoRemove,
            Step::Start | Step::Check => Step::UndoStop,
            Step::Commit => return Err(refused.clone()),
            Step::UndoStop | Step::UndoRemove | Step::UndoRename | Step::UndoStart => {
                tracing::error!(op = %operation.id, step = step.text(), %refused, "a step back is not made");
                match step {
                    Step::UndoStop => Step::UndoRemove,
                    Step::UndoRemove => Step::UndoRename,
                    Step::UndoRename => Step::UndoStart,
                    _ => return self.give_up(guard, operation, refused, now),
                }
            }
        };
        let cause = refused.failure();
        operations.turn_back(guard, &operation.id, &next.name()?, cause, now)?;
        Ok(Progress::Going { step: next })
    }

    fn give_up(
        &self,
        guard: &Guard<'_>,
        operation: &Operation,
        refused: &Refused,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let cause = operation.cause.as_ref().map(Failure::key);
        let failure = Refused::new("containers.failed.not_returned")
            .with("cause", cause.unwrap_or_default())
            .with("why", refused.key())
            .with("message", refused)
            .failure();
        self.end(guard, operation, Outcome::Failed(failure), now)
    }

    fn end(
        &self,
        guard: &Guard<'_>,
        operation: &Operation,
        outcome: Outcome,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let containers = self.store.containers();
        if matches!(outcome, Outcome::Failed(_))
            && let Some(number) = operation.container
            && let Some(mut record) = containers.get(number)?
            && let Some(pending) = record.pending.take()
        {
            match pending.former {
                Some(_) => {
                    containers.remove(guard, number)?;
                }
                None => containers.save(guard, number, &record)?,
            }
        }
        let operations = self.store.operations();
        operations.finish(guard, &operation.id, outcome.clone(), now)?;
        Ok(Progress::Finished(outcome))
    }

    fn stop_replaced(&self, operation: &Operation, now: SystemTime) -> Result<Progress, Refused> {
        let underway = self.underway(operation)?;
        let look = self.look()?;
        let replaced = underway.replaced()?;
        let container = look.expect(&replaced.id)?;
        gate::allowed(
            Wanted::Stop,
            &container.seen,
            &look.taint,
            &look.facts.bounds,
        )?;
        if container.is_running() {
            stop(&look, &replaced.id, grace_of(&container.inspect.raw))?;
        }
        self.move_on(operation, Step::Stop, Step::Rename, now)
    }

    fn move_on(
        &self,
        operation: &Operation,
        from: Step,
        to: Step,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let guard = self.lock()?;
        if self.has_moved(&operation.id, from)? {
            return Ok(Progress::Going { step: to });
        }
        self.go(&guard, &operation.id, to, now)
    }

    fn park(
        &self,
        held: &Held<'_>,
        operation: &Operation,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let underway = self.underway(operation)?;
        let replaced = underway.replaced()?;
        let next = match underway.change {
            Change::Revert => Step::Start,
            Change::Update | Change::Recreate | Change::Adopt => {
                rename(&held.look, &replaced.id, &underway.parked())?;
                Step::Create
            }
        };
        self.go(&held.guard, &operation.id, next, now)
    }

    fn create_next(
        &self,
        held: &Held<'_>,
        operation: &Operation,
        now: SystemTime,
        spec: Option<&Spec>,
    ) -> Result<Progress, Refused> {
        let look = &held.look;
        let mut underway = self.underway(operation)?;
        let mut made = underway.successor()?.clone();
        if made.bound.is_some() {
            return self.go(&held.guard, &operation.id, Step::Start, now);
        }
        let replaced = underway.replaced()?;
        let old = look.expect(&replaced.id)?;
        let spec = match spec {
            Some(spec) => spec.clone(),
            None => {
                let values = match underway.change {
                    Change::Update => &old.inspect.raw,
                    Change::Recreate | Change::Adopt | Change::Revert => &Value::Null,
                };
                known_spec(&made.spec, values)?
            }
        };
        let secrets = Secrets::of(&spec);
        let bound = self
            .image(look, &spec.image)
            .and_then(|image| {
                let ids = self.recorded_ids(&underway.record)?;
                self.ready(look, &spec, &operation.id, &image, ids, &made.files)
            })
            .and_then(|ready| {
                let target = &ready.target;
                let wanted = underway.change.wanted(target);
                gate::allowed(wanted, &old.seen, &look.taint, &look.facts.bounds)?;
                if let Some(id) = self.id_of(look, made.engine_name.as_str())? {
                    remove(look, &id)?;
                }
                self.make(held, &ready)
            })
            .map_err(|refused| refused.hiding(&secrets))?;
        made.bound = Some(bound);
        underway.bind(made);
        let containers = self.store.containers();
        containers.save(&held.guard, underway.number, &underway.record)?;
        self.go(&held.guard, &operation.id, Step::Start, now)
    }

    fn start_new(
        &self,
        held: &Held<'_>,
        operation: &Operation,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let underway = self.underway(operation)?;
        let look = &held.look;
        let id = underway.successor_id()?.ok_or_else(broken)?;
        self.start_checked(held, look.expect(id)?)?;
        self.go(&held.guard, &operation.id, Step::Check, now)
    }

    fn check_new(&self, operation: &Operation, now: SystemTime) -> Result<Progress, Refused> {
        let underway = self.underway(operation)?;
        let client = self.connect()?;
        let id = underway.successor_id()?.ok_or_else(broken)?;
        let inspect = client.containers(READING).inspect(id)?;
        let since = SystemTime::UNIX_EPOCH + Duration::from_secs(operation.changed);
        let may_end = underway.successor()?.spec.restart != Restart::Always;
        let until = since + patience(&inspect.raw);
        match health(&inspect.typed.state, may_end, now, since)? {
            Health::Good => self.move_on(operation, Step::Check, Step::Commit, now),
            Health::Unknown if now >= until => Err(Refused::new("containers.failed.not_healthy")),
            Health::Unknown => Ok(Progress::Waiting {
                until: operation.changed + patience(&inspect.raw).as_secs(),
            }),
        }
    }

    fn commit(
        &self,
        held: &Held<'_>,
        operation: &Operation,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let look = &held.look;
        let number = operation.container.ok_or_else(broken)?;
        let containers = self.store.containers();
        let record = containers.get(number)?;
        let record = record.ok_or(Error::UnknownContainer(number))?;
        if record.pending.is_none() {
            let outcome = Outcome::Done(done_with(number, &record.current));
            return self.end(&held.guard, operation, outcome, now);
        }
        let underway = self.underway(operation)?;
        let new = underway.successor()?.clone();
        let old = Made {
            engine_name: engine_name(&underway.parked())?,
            ..underway.record.current.clone()
        };
        let previous = match underway.change {
            Change::Adopt => {
                let volumes = new.spec.volumes.iter().map(|volume| volume.name.as_str());
                for name in volumes {
                    if let Some(volume) = look.volumes.iter().find(|one| one.name == name) {
                        self.store.ours().add_volume(&held.guard, volume)?;
                    }
                }
                discard(look, &underway.replaced()?.id)?;
                None
            }
            Change::Revert => Some(underway.record.current.clone()),
            Change::Update | Change::Recreate => {
                let oldest = underway.record.previous.as_ref();
                if let Some(bound) = oldest.and_then(|made| made.bound.as_ref()) {
                    discard(look, bound.id.as_str())?;
                }
                Some(old)
            }
        };
        let outcome = Outcome::Done(done_with(number, &new));
        let record = ContainerRecord {
            want: Want::Running,
            current: new,
            previous,
            pending: None,
            ..underway.record
        };
        containers.save(&held.guard, number, &record)?;
        self.end(&held.guard, operation, outcome, now)
    }

    fn stop_new(&self, operation: &Operation, now: SystemTime) -> Result<Progress, Refused> {
        let underway = self.underway(operation)?;
        if let Some(id) = underway.successor_id()? {
            let look = self.look()?;
            if let Some(container) = look.find(id) {
                stop(&look, id, grace_of(&container.inspect.raw))?;
            }
        }
        self.move_on(operation, Step::UndoStop, Step::UndoRemove, now)
    }

    fn remove_new(
        &self,
        held: &Held<'_>,
        operation: &Operation,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let mut underway = self.underway(operation)?;
        if underway.change != Change::Revert {
            let mut made = underway.successor()?.clone();
            if let Some(id) = self.id_of(&held.look, made.engine_name.as_str())? {
                remove(&held.look, &id)?;
            }
            made.bound = None;
            underway.bind(made);
            let containers = self.store.containers();
            containers.save(&held.guard, underway.number, &underway.record)?;
        }
        self.go(&held.guard, &operation.id, Step::UndoRename, now)
    }

    fn unpark(
        &self,
        held: &Held<'_>,
        operation: &Operation,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let underway = self.underway(operation)?;
        if underway.change != Change::Revert {
            let replaced = underway.replaced()?;
            rename(&held.look, &replaced.id, &replaced.name)?;
        }
        self.go(&held.guard, &operation.id, Step::UndoStart, now)
    }

    fn start_replaced(
        &self,
        held: &Held<'_>,
        operation: &Operation,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let underway = self.underway(operation)?;
        if underway.pending.was_running {
            let replaced = underway.replaced()?;
            self.start_checked(held, held.look.expect(&replaced.id)?)?;
        }
        let failure = operation
            .cause
            .clone()
            .unwrap_or_else(|| Refused::new("containers.failed.interrupted").failure());
        self.end(&held.guard, operation, Outcome::Failed(failure), now)
    }
}

fn done_with(number: Number, made: &Made) -> Done {
    Done {
        container: Some(number),
        id: made.bound.as_ref().map(|bound| bound.id.clone()),
        image: Some(made.image.clone()),
    }
}

enum Health {
    Good,
    Unknown,
}

fn health(
    state: &ContainerState,
    may_end: bool,
    now: SystemTime,
    since: SystemTime,
) -> Result<Health, Refused> {
    if !state.running {
        if may_end && state.exit_code == 0 && state.status == "exited" {
            return Ok(Health::Good);
        }
        return Err(Refused::new("containers.failed.exited").with("code", state.exit_code));
    }
    match state.health.as_ref().map(|health| health.status.as_str()) {
        Some("healthy") => Ok(Health::Good),
        Some("unhealthy") => Err(Refused::new("containers.failed.unhealthy")),
        Some(_) => Ok(Health::Unknown),
        None if now >= since + HEALTHY_FOR => Ok(Health::Good),
        None => Ok(Health::Unknown),
    }
}

fn patience(inspect: &Value) -> Duration {
    let of = |name: &str| {
        let pointer = format!("/Config/Healthcheck/{name}");
        inspect.pointer(&pointer).and_then(Value::as_u64)
    };
    let each = of("Interval").unwrap_or(30 * NANO) + of("Timeout").unwrap_or(30 * NANO);
    let tries = of("Retries").unwrap_or(3).max(1) + 1;
    let whole = each
        .saturating_mul(tries)
        .saturating_add(of("StartPeriod").unwrap_or_default());
    HEALTHY_FOR
        .max(Duration::from_nanos(whole))
        .min(MOST_PATIENCE)
}

fn grace_of(inspect: &Value) -> Duration {
    let asked = inspect.pointer("/Config/StopTimeout");
    let seconds = asked.and_then(Value::as_u64).unwrap_or(USUAL_GRACE);
    Duration::from_secs(seconds.min(MOST_GRACE))
}

fn discard(look: &Look, id: &str) -> Result<(), Refused> {
    match remove(look, id) {
        Err(refused) if !refused.is_passing() => {
            tracing::warn!(id, %refused, "a replaced container is left in the engine");
            Ok(())
        }
        removed => removed,
    }
}

fn rename(look: &Look, id: &str, name: &str) -> Result<(), Refused> {
    if look.expect(id)?.seen.name == name {
        return Ok(());
    }
    let renamed = look.client.containers(CHANGING).rename(id, name);
    match renamed {
        Err(error) if error.outcome_unknown() => {
            let found = look.client.containers(READING).inspect(id)?;
            match found.typed.name == name {
                true => Ok(()),
                false => Err(error.into()),
            }
        }
        other => Ok(other?),
    }
}

fn known_spec(recorded: &RecordedSpec, inspect: &Value) -> Result<Spec, Refused> {
    let entries = inspect.pointer("/Config/Env").and_then(Value::as_array);
    let given = |name: &str| {
        entries
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find_map(|entry| entry.strip_prefix(name)?.strip_prefix('='))
    };
    let variables = recorded.variables.iter().map(|variable| {
        let name = variable.name().as_str();
        let value = match variable.value() {
            Some(value) => Some(value.clone()),
            None => given(name).and_then(|value| Text::new(value).ok()),
        };
        Ok(Variable {
            name: variable.name().clone(),
            value: value.ok_or_else(|| {
                Refused::new("containers.failed.no_secret").with("variable", name)
            })?,
            secret: variable.is_secret(),
        })
    });
    let recorded = recorded.clone();
    Ok(Spec {
        variables: variables.collect::<Result<_, Refused>>()?,
        name: recorded.name,
        image: recorded.image,
        entrypoint: recorded.entrypoint,
        command: recorded.command,
        secrets: recorded.secrets,
        files: recorded.files,
        volumes: recorded.volumes,
        folders: recorded.folders,
        tmpfs: recorded.tmpfs,
        ports: recorded.ports,
        networks: recorded.networks,
        memory: recorded.memory,
        cpu_millis: recorded.cpu_millis,
        processes: recorded.processes,
        user: recorded.user,
        working_dir: recorded.working_dir,
        hostname: recorded.hostname,
        health: recorded.health,
        init: recorded.init,
        read_only: recorded.read_only,
        stop_grace_period: recorded.stop_grace_period,
        restart: recorded.restart,
        capabilities: recorded.capabilities,
        cap_drop: recorded.cap_drop,
        shm_size: recorded.shm_size,
        ulimits: recorded.ulimits,
        labels: recorded.labels,
    })
}
