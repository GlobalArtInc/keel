use std::time::{Duration, SystemTime};

use keel_containers_engine::{
    ContainerState, Engine as Client, Error as EngineError, Kind as EngineKind,
};
use keel_containers_rules::body;
use keel_containers_rules::gate::{self, Operation as Wanted};
use keel_containers_rules::kind::Kind;
use keel_containers_rules::names::{
    AdoptedName, ContainerId, ContainerPath, Digest, FileName, ImageRef, Name, OperationId, Text,
};
use keel_containers_rules::policy::ContainerIds;
use keel_containers_rules::ports::{Port, Published};
use keel_containers_rules::spec::{FileMount, Image, RecordedSpec, Restart, Spec, Variable};
use keel_containers_rules::taint::Seen;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::changes::{
    clear, in_progress, is_gone_when_stopped, kind as kind_of, remove, stop, unpause,
};
use crate::check::{holds_its_ports, is_prepared, networks_are_there, taken_port};
use crate::closed::{Turn, places_of};
use crate::containers::{ContainerRecord, Former, Made, Number, Numbered, Pending, Want};
use crate::create::{NewFile, engine_name, name_is_free, secrets_of};
use crate::error::Error;
use crate::files::{Content, FileText, HeldFile, Owner};
use crate::keys::Mark;
use crate::lock::Guard;
use crate::look::{Look, Watched, ids_of, is_alive};
use crate::mounts::volumes_of;
use crate::operations::{Done, Failure, Operation, Outcome, seconds};
use crate::refused::Refused;
use crate::secrets::Secrets;
use crate::server::{CHANGING, Held, READING, Server};
use crate::store::Entry;

const HEALTHY_FOR: Duration = Duration::from_secs(60);
const MOST_PATIENCE: Duration = Duration::from_secs(15 * 60);
const DESCRIBED_WITHIN: Duration = Duration::from_secs(60);
const LOOK_AGAIN: Duration = Duration::from_secs(5);
const RAISED_WITHIN: Duration = Duration::from_secs(90);
const RAISED_BY_PODMAN: [&str; 2] = ["always", "unless-stopped"];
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
pub struct Edit {
    pub op: OperationId,
    pub id: ContainerId,
    pub ports: Option<Vec<Port>>,
    pub files: Option<Vec<EditedFile>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditedFile {
    pub name: FileName,
    pub target: ContainerPath,
    pub content: Option<FileText>,
    #[serde(default)]
    pub secret: bool,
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
    Edit,
    Adopt,
    Revert,
}

impl Change {
    const EVERY: [Self; 5] = [
        Self::Update,
        Self::Recreate,
        Self::Edit,
        Self::Adopt,
        Self::Revert,
    ];

    fn text(self) -> &'static str {
        match self {
            Self::Update => "update.start",
            Self::Recreate => "recreate",
            Self::Edit => "change",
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
            Self::Edit => Wanted::Change { target },
            Self::Revert => Wanted::UpdateRevert {
                target,
                recorded: None,
            },
            Self::Update => Wanted::UpdateStart { target },
        }
    }
}

#[derive(Default)]
struct Given<'a> {
    spec: Option<&'a Spec>,
    secrets: Secrets,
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
            Change::Update | Change::Recreate | Change::Edit => self.pending.next.as_ref(),
            Change::Adopt => Some(&self.record.current),
            Change::Revert => self.record.previous.as_ref(),
        }
        .ok_or_else(broken)
    }

    fn successor_id(&self) -> Result<Option<&str>, Refused> {
        let bound = self.successor()?.bound.as_ref();
        Ok(bound.map(|bound| bound.id.as_str()))
    }

    fn successor_in<'a>(&self, look: &'a Look) -> Result<Option<&'a Watched>, Refused> {
        let made = self.successor()?;
        let bound = made.bound.as_ref().map(|bound| bound.id.as_str());
        Ok(look.containers.iter().find(|one| {
            bound == Some(one.seen.id.as_str()) || one.seen.name == made.engine_name.as_str()
        }))
    }

    fn former_ports(&self) -> &[Published] {
        match self.change {
            Change::Adopt => &[],
            Change::Update | Change::Recreate | Change::Edit | Change::Revert => {
                &self.record.current.published
            }
        }
    }

    fn bind(&mut self, made: Made) {
        match self.change {
            Change::Update | Change::Recreate | Change::Edit => self.pending.next = Some(made),
            Change::Adopt => self.record.current = made,
            Change::Revert => self.record.previous = Some(made),
        }
        self.record.pending = Some(self.pending.clone());
    }
}

pub(crate) fn goes_on(operation: &Operation) -> bool {
    Change::of(operation).is_some() && operation.step.is_some()
}

pub(crate) fn has_no_step(operation: &Operation) -> bool {
    Change::of(operation).is_some() && operation.step.is_none()
}

pub(crate) fn is_stopping(operation: &Operation) -> bool {
    matches!(Step::of(operation), Ok(Step::Stop | Step::UndoStop))
}

pub(crate) fn is_a_return(operation: &Operation) -> bool {
    matches!(Change::of(operation), Some(Change::Revert))
}

fn broken() -> Refused {
    Refused::new("containers.failed.state").with("message", "the change has lost its containers")
}

fn previous_runs(name: &str) -> Refused {
    Refused::new("containers.failed.previous_runs").with("container", name)
}

fn previous_left(name: &str, refused: Refused) -> Refused {
    if refused.is_passing() {
        return refused;
    }
    Refused::new("containers.failed.previous_left")
        .with("container", name)
        .with("why", refused.key())
        .with("message", refused)
}

impl Server {
    pub fn update_start(&self, request: &UpdateStart) -> Result<Progress, Refused> {
        let (op, given) = (&request.op, Given::default());
        self.carry_out(Change::Update, op, request, &given, |held| {
            let old = self.own(&held.look, &request.id, Change::Update)?;
            let mut spec = known_spec(&old.made.spec, &old.container.inspect.raw)?;
            spec.image = Image {
                reference: request.reference.clone().unwrap_or(spec.image.reference),
                digest: Some(request.digest.clone()),
            };
            let secrets = Secrets::of(&spec);
            self.replace(held, &old, &spec, &old.made.files, op, Change::Update)
                .map_err(|refused| refused.hiding(&secrets))
        })
    }

    pub fn recreate(&self, request: &Recreate) -> Result<Progress, Refused> {
        let (op, spec) = (&request.op, &request.spec);
        let given = Given {
            spec: Some(spec),
            secrets: secrets_of(spec, &request.files),
        };
        self.carry_out(Change::Recreate, op, request, &given, |held| {
            let look = &held.look;
            let old = self.own(look, &request.id, Change::Recreate)?;
            let (number, record) = (old.entry.number, &old.entry.container);
            if !request.files.is_empty() {
                self.may_change(look, &Owner::Container(number), Wanted::FilePut)?;
            }
            let replaced = self
                .put_files(held, number, record, spec, &request.files)
                .and_then(|files| self.replace(held, &old, spec, &files, op, Change::Recreate));
            if replaced.is_err() {
                self.drop_leftovers(&held.guard, number);
            }
            replaced
        })
    }

    pub fn change(&self, request: &Edit) -> Result<Progress, Refused> {
        if request.ports.is_none() && request.files.is_none() {
            return Err(Refused::new("containers.denied.no_target"));
        }
        let secret = request.files.iter().flatten().filter(|file| file.secret);
        let contents = secret.filter_map(|file| file.content.as_ref());
        let given = Given {
            spec: None,
            secrets: contents.fold(Secrets::default(), |secrets, content| {
                secrets.and(content.as_str())
            }),
        };
        self.carry_out(Change::Edit, &request.op, request, &given, |held| {
            let old = self.own(&held.look, &request.id, Change::Edit)?;
            if let Some(stack) = &old.entry.container.stack {
                return Err(Refused::new("containers.denied.in_stack").with("stack", stack));
            }
            let spec = known_spec(&old.made.spec, &old.container.inspect.raw)?;
            let secrets = Secrets::of(&spec);
            self.edit(held, &old, spec, request)
                .map_err(|refused| refused.hiding(&secrets))
        })
    }

    pub fn adopt(&self, request: &Adopt) -> Result<Progress, Refused> {
        let given = Given {
            spec: Some(&request.spec),
            secrets: secrets_of(&request.spec, &request.files),
        };
        self.carry_out(Change::Adopt, &request.op, request, &given, |held| {
            self.take(held, request)
        })
    }

    pub fn update_revert(&self, request: &UpdateRevert) -> Result<Progress, Refused> {
        let (op, given) = (&request.op, Given::default());
        self.carry_out(Change::Revert, op, request, &given, |held| {
            let look = &held.look;
            let Old {
                container, entry, ..
            } = self.own(look, &request.id, Change::Revert)?;
            let previous = entry.container.previous.as_ref();
            let (made, recorded) = previous
                .and_then(|made| Some((made, made.bound.as_ref()?.id.as_str())))
                .ok_or_else(|| Refused::new("containers.failed.no_previous"))?;
            let target = look.expect(recorded)?;
            networks_are_there(look, made)?;
            gate::allowed(
                Wanted::UpdateRevert {
                    target: &target.seen,
                    recorded: Some(recorded),
                },
                &container.seen,
                &look.taint,
                &look.facts.bounds,
            )?;
            self.still_fits(look, &entry.container, made, recorded)?;
            let former = &entry.container.current.published;
            self.ports_pass_on(look, container, Some(target), former, &made.published)?;
            let mut record = entry.container.clone();
            record.pending = Some(Pending {
                operation: op.clone(),
                next: None,
                former: None,
                was_running: container.is_alive(),
            });
            let containers = self.store.containers();
            containers.save(&held.guard, entry.number, &record)?;
            Ok(entry.number)
        })
    }

    pub fn advance(&self, op: &OperationId, now: SystemTime) -> Result<Progress, Refused> {
        match self.advance_unled(op, now)? {
            Some(progress) => Ok(progress),
            None => self.standing(op),
        }
    }

    pub(crate) fn advance_unled(
        &self,
        op: &OperationId,
        now: SystemTime,
    ) -> Result<Option<Progress>, Refused> {
        let progress = match self.store.lead(op)? {
            Some(_lead) => self.advance_with(op, now, &Given::default()),
            None => return Ok(None),
        };
        if progress.as_ref().is_err_and(|refused| !refused.is_busy()) {
            match self.lock() {
                Ok(guard) => self.lay_or_tell(&guard, None, Turn::Nobody),
                Err(refused) => {
                    tracing::warn!(%op, %refused, "the rules of the ports wait for the next pass");
                }
            }
        }
        progress.map(Some)
    }

    pub(crate) fn check_anew(&self, guard: &Guard<'_>, now: SystemTime) -> Result<(), Refused> {
        let operations = self.store.operations();
        for op in self.unfinished_changes()? {
            let Some(operation) = operations.get(&op)? else {
                continue;
            };
            let is_to_start = match Step::of(&operation) {
                Ok(Step::Start | Step::Check) => true,
                Ok(Step::Commit) => self
                    .taken_over(&operation)?
                    .is_some_and(|(made, _)| made.spec.restart != Restart::No),
                _ => false,
            };
            if is_to_start && !self.is_led(&op) {
                self.go(guard, &op, Step::Start, now)?;
            }
        }
        Ok(())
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
            if let Err(refused) = self.settle_one(&held, entry) {
                let number = entry.number.get();
                tracing::warn!(number, %refused, "a change is not cleaned up yet");
            }
        }
        let (volumes, networks) = (&held.look.volumes, &held.look.networks);
        self.store
            .ours()
            .forget_gone(&held.guard, volumes, networks)?;
        Ok(())
    }

    pub(crate) fn settle_one(&self, held: &Held<'_>, entry: &Numbered) -> Result<(), Refused> {
        let Some(pending) = &entry.container.pending else {
            return Ok(());
        };
        let operation = self.store.operations().get(&pending.operation)?;
        if operation.is_some_and(|operation| operation.outcome.is_none()) {
            return Ok(());
        }
        let made = &entry.container.current;
        if made.bound.is_some() || pending.former.is_some() {
            return self.forget_change(&held.guard, entry);
        }
        if let Some(id) = self.id_of(&held.look, made.engine_name.as_str())? {
            clear(&held.look, &id)?;
        }
        self.store.containers().remove(&held.guard, entry.number)?;
        Ok(())
    }

    fn carry_out<R: Serialize>(
        &self,
        change: Change,
        op: &OperationId,
        request: &R,
        given: &Given<'_>,
        prepare: impl FnOnce(&Held<'_>) -> Result<Number, Refused>,
    ) -> Result<Progress, Refused> {
        let args = self.args(request)?;
        let kind = kind_of(change.text())?;
        let Some(_lead) = self.store.lead(op)? else {
            self.store.operations().earlier(op, &kind, &args)?;
            return self.standing(op);
        };
        self.begin_change(op, &kind, &args, &given.secrets, prepare)
            .map_err(|refused| refused.hiding(&given.secrets))?;
        loop {
            match self.advance_with(op, SystemTime::now(), given)? {
                Progress::Going { step } if !step.is_undoing() && step != Step::Check => {}
                other => return Ok(other),
            }
        }
    }

    fn standing(&self, op: &OperationId) -> Result<Progress, Refused> {
        let Some(operation) = self.store.operations().get(op)? else {
            return Ok(Progress::Going { step: Step::Stop });
        };
        if let Some(outcome) = operation.outcome {
            return Ok(Progress::Finished(outcome));
        }
        let step = match (Change::of(&operation), &operation.step) {
            (Some(_), None) => Step::Stop,
            _ => Step::of(&operation)?,
        };
        Ok(Progress::Going { step })
    }

    fn begin_change(
        &self,
        op: &OperationId,
        kind: &Name,
        args: &Mark,
        secrets: &Secrets,
        prepare: impl FnOnce(&Held<'_>) -> Result<Number, Refused>,
    ) -> Result<(), Refused> {
        let guard = self.lock()?;
        let operations = self.store.operations();
        if let Some(earlier) = operations.earlier(op, kind, args)?
            && (earlier.outcome.is_some() || earlier.step.is_some())
        {
            return Ok(());
        }
        let held = self.held(guard)?;
        operations.begin(&held.guard, op, kind, args, SystemTime::now())?;
        if let Some(entry) = held.look.records.iter().find(|entry| {
            let pending = entry.container.pending.as_ref();
            pending.is_some_and(|pending| pending.operation == *op)
        }) {
            self.forget_change(&held.guard, entry)?;
        }
        let held = self.held(held.guard)?;
        let step = Step::Stop.name()?;
        let begun = prepare(&held)
            .map_err(|refused| refused.hiding(secrets))
            .and_then(|number| {
                let now = SystemTime::now();
                let written = operations.step(&held.guard, op, &step, Some(number), now);
                written.map_err(|error| {
                    if let Err(left) = self.take_back(&held.guard, op, number) {
                        tracing::error!(%op, %left, "a change that has not begun is not taken back yet");
                    }
                    Refused::from(error)
                })
            });
        match begun {
            Ok(()) => Ok(()),
            Err(refused) => self.finish(&held.guard, op, Err(refused)).map(drop),
        }
    }

    fn take_back(
        &self,
        guard: &Guard<'_>,
        op: &OperationId,
        number: Number,
    ) -> Result<(), Refused> {
        let operation = self.store.operations().get(op)?;
        if operation.is_some_and(|operation| operation.step.is_some()) {
            return Ok(());
        }
        let container = self.store.containers().get(number)?;
        let container = container.ok_or(Error::UnknownContainer(number))?;
        self.forget_change(guard, &Numbered { number, container })
    }

    fn forget_change(&self, guard: &Guard<'_>, entry: &Numbered) -> Result<(), Refused> {
        let containers = self.store.containers();
        let mut record = entry.container.clone();
        let is_adopted = record
            .pending
            .take()
            .is_some_and(|pending| pending.former.is_some());
        if is_adopted {
            containers.remove(guard, entry.number)?;
        } else {
            containers.save(guard, entry.number, &record)?;
            self.drop_leftovers(guard, entry.number);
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

    fn edit(
        &self,
        held: &Held<'_>,
        old: &Old<'_>,
        mut spec: Spec,
        request: &Edit,
    ) -> Result<Number, Refused> {
        let look = &held.look;
        let owner = Owner::Container(old.entry.number);
        if request.files.is_some() {
            self.may_change(look, &owner, Wanted::FilePut)?;
        }
        spec.image.digest = Some(old.made.image.clone());
        if let Some(ports) = &request.ports {
            spec.ports.clone_from(ports);
        }
        if let Some(files) = &request.files {
            spec.files = mounts_of(files, false);
            spec.secrets = mounts_of(files, true);
        }
        let refusals = spec.check_before_resolving(&self.policy);
        if !refusals.is_empty() {
            return Err(refusals.into());
        }
        let published = self.published(&spec.ports);
        self.ports_pass_on(look, old.container, None, &old.made.published, &published)?;
        let Some(files) = &request.files else {
            let files = &old.made.files;
            return self.replace(held, old, &spec, files, &request.op, Change::Edit);
        };
        let contents = self.contents_of(files, old.made)?;
        let replaced = self
            .store
            .files()
            .put_aside(&held.guard, &owner, &contents, 0)
            .map_err(Refused::from)
            .and_then(|files| self.replace(held, old, &spec, &files, &request.op, Change::Edit));
        if replaced.is_err() {
            self.drop_leftovers(&held.guard, old.entry.number);
        }
        replaced
    }

    fn contents_of<'a>(
        &self,
        files: &'a [EditedFile],
        old: &Made,
    ) -> Result<Vec<(&'a FileName, Content, bool)>, Refused> {
        let each = files.iter().enumerate().map(|(place, file)| {
            if old.hides(&file.name) && !file.secret {
                return Err(Refused::of_secret_file(&file.name));
            }
            let content = match (&file.content, old.file(&file.name)) {
                (Some(content), _) => Content::new(content.as_str())?,
                (None, Some(kept)) => self.store.files().content(kept)?,
                (None, None) => {
                    let field = format!("files[{place}].name");
                    return Err(Refused::of_missing_file(&file.name, &field));
                }
            };
            Ok((&file.name, content, file.secret))
        });
        each.collect()
    }

    fn drop_leftovers(&self, guard: &Guard<'_>, number: Number) {
        let owner = Owner::Container(number);
        if let Err(error) = self.store.files().tidy(guard, &owner) {
            tracing::warn!(%owner, %error, "the files no container needs are left until the next change");
        }
    }

    fn replace(
        &self,
        held: &Held<'_>,
        old: &Old<'_>,
        spec: &Spec,
        files: &[HeldFile],
        op: &OperationId,
        change: Change,
    ) -> Result<Number, Refused> {
        let look = &held.look;
        let Old {
            container,
            entry,
            made,
        } = old;
        let image = self.image(look, &spec.image)?;
        let ids = self.recorded_ids(&entry.container)?;
        let ready = self.ready(look, spec, op, &image, ids, files)?;
        name_is_free(look, ready.engine_name())?;
        gate::allowed(
            change.wanted(&ready.target),
            &container.seen,
            &look.taint,
            &look.facts.bounds,
        )?;
        self.ports_pass_on(look, container, None, &made.published, &ready.published())?;
        let mut record = entry.container.clone();
        record.pending = Some(Pending {
            operation: op.clone(),
            next: Some(Made {
                engine_name: engine_name(ready.engine_name())?,
                image: ready.digest.clone(),
                spec: ready.recorded_spec(),
                files: files.to_vec(),
                published: ready.published(),
                bound: None,
            }),
            former: None,
            was_running: container.is_alive(),
        });
        let containers = self.store.containers();
        containers.save(&held.guard, entry.number, &record)?;
        Ok(entry.number)
    }

    fn take(&self, held: &Held<'_>, request: &Adopt) -> Result<Number, Refused> {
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
        if is_gone_when_stopped(container) {
            return Err(Refused::new("containers.failed.auto_remove")
                .with("container", &container.seen.name));
        }
        let inspect = &container.inspect.raw;
        self.nothing_is_left_behind(inspect, &request.spec)?;
        let keeps_data = !request.spec.volumes.is_empty() || !request.spec.folders.is_empty();
        if keeps_data && !ids_of(inspect).is_empty() {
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
        let published = self.published(&request.spec.ports);
        self.ports_pass_on(look, container, None, &[], &published)?;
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
                published,
                bound: None,
            },
            previous: None,
            pending: Some(Pending {
                operation: request.op.clone(),
                next: None,
                former: Some(Former {
                    id: request.id.clone(),
                    name: engine_name(&container.seen.name)?,
                    volumes: volumes_of(&self.mounts(inspect)),
                }),
                was_running: container.is_alive(),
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
                record.current.published = ready.published();
                Ok(containers.save(&held.guard, number, &record)?)
            });
        if let Err(refused) = taken {
            if let Err(error) = containers.remove(&held.guard, number) {
                tracing::warn!(number = number.get(), %error, "a record is left");
            }
            return Err(refused);
        }
        Ok(number)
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
        given: &Given<'_>,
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
        let refused = match self.act(&operation, step, now, given.spec) {
            Ok(progress) => return Ok(progress),
            Err(refused) => self.hide(&operation, refused.hiding(&given.secrets)),
        };
        if refused.is_passing() {
            return Err(refused);
        }
        if step.is_undoing() {
            tracing::error!(%op, step = step.text(), %refused, "a step back is not made");
        }
        if matches!(step, Step::Commit | Step::UndoStop | Step::UndoRemove) {
            self.show_stuck(op, &refused);
            return Err(refused);
        }
        self.turn_back(&self.lock()?, &operation, step, &refused, now)
    }

    fn show_stuck(&self, op: &OperationId, refused: &Refused) {
        let shown = self.lock().and_then(|guard| {
            let operations = self.store.operations();
            Ok(operations.mark_stuck(&guard, op, refused.failure())?)
        });
        if let Err(error) = shown {
            tracing::warn!(%op, %error, "the reason an operation is stuck is only in the log");
        }
    }

    fn hide(&self, operation: &Operation, refused: Refused) -> Refused {
        if !refused.params().contains_key("message") {
            return refused;
        }
        match self.secrets_in(operation) {
            Ok(secrets) => refused.hiding(&secrets),
            Err(error) => {
                tracing::warn!(op = %operation.id, why = error.key(), "the words of the engine are not kept");
                refused.without_message()
            }
        }
    }

    fn secrets_in(&self, operation: &Operation) -> Result<Secrets, Refused> {
        let record = self.underway(operation)?.record;
        let mut secrets = Secrets::default();
        for made in record.all_made() {
            let variables = made.spec.variables.iter();
            let secret: Vec<&str> = variables
                .filter(|variable| variable.is_secret())
                .map(|variable| variable.name().as_str())
                .collect();
            let Some(bound) = made.bound.as_ref().filter(|_| !secret.is_empty()) else {
                continue;
            };
            let client = self.connect()?;
            let inspect = client.containers(READING).inspect(bound.id.as_str())?;
            secrets = secret
                .into_iter()
                .filter_map(|name| value_in(&inspect.raw, name))
                .fold(secrets, Secrets::and);
        }
        Ok(secrets)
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
                match step {
                    Step::Start => {
                        if self.waits_for_podman(operation, now)? {
                            let until = seconds(now) + LOOK_AGAIN.as_secs();
                            return Ok(Progress::Waiting { until });
                        }
                        self.stop_returned(operation)?;
                    }
                    Step::Commit => {
                        if self.has_new_fallen(operation)? {
                            return self.start_new_again(operation, now);
                        }
                        self.stop_former(operation)?;
                    }
                    Step::UndoStart => self.end_its_stop(operation).map_err(Refused::passing)?,
                    _ => {}
                }
                let held = self.hold().map_err(|refused| match step.is_undoing() {
                    true => refused.passing(),
                    false => refused,
                })?;
                match step {
                    Step::Rename => self.park(&held, operation, now),
                    Step::Create => self.create_next(held, operation, now, spec),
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
            Step::Start | Step::Check => match self.taken_over(operation)? {
                Some((_, former)) if !is_there(&self.connect()?, former.id.as_str())? => {
                    tracing::error!(op = %operation.id, %refused, "the previous container is gone, so the new one stays");
                    return self.go(guard, &operation.id, Step::Commit, now);
                }
                _ => Step::UndoStop,
            },
            Step::UndoRename => Step::UndoStart,
            Step::UndoStart => return self.give_up(guard, operation, refused, now),
            Step::Commit | Step::UndoStop | Step::UndoRemove => return Err(refused.clone()),
        };
        let cause = refused.failure();
        operations.turn_back(guard, &operation.id, &next.name()?, cause, now)?;
        if matches!(step, Step::Stop) {
            self.lay_or_tell(guard, None, Turn::Nobody);
        }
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
        let has_failed = matches!(outcome, Outcome::Failed(_));
        if has_failed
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
        if has_failed
            && matches!(Change::of(operation), Some(Change::Edit | Change::Recreate))
            && let Some(number) = operation.container
        {
            self.drop_leftovers(guard, number);
        }
        if has_failed {
            self.lay_or_tell(guard, None, Turn::Nobody);
        }
        Ok(Progress::Finished(outcome))
    }

    fn stop_replaced(&self, operation: &Operation, now: SystemTime) -> Result<Progress, Refused> {
        self.put_down(&self.underway(operation)?)?;
        self.move_on(operation, Step::Rename, now)
    }

    fn waits_for_podman(&self, operation: &Operation, now: SystemTime) -> Result<bool, Refused> {
        let underway = self.underway(operation)?;
        let client = self.connect()?;
        if is_up(&client, underway.successor_id()?.ok_or_else(broken)?)? {
            return Ok(false);
        }
        let old = client.containers(READING).inspect(&underway.replaced()?.id);
        let old = match old {
            Err(EngineError::NotFound { .. }) => return Ok(false),
            found => found?,
        };
        if !self.may_yet_be_raised(client.kind(), &old.raw) {
            return Ok(false);
        }
        let since = SystemTime::UNIX_EPOCH + Duration::from_secs(operation.changed);
        let is_early = now
            .duration_since(since)
            .is_ok_and(|passed| passed < RAISED_WITHIN);
        if !is_early {
            tracing::warn!(op = %operation.id, "podman-restart.service does not end, so the change goes on without it");
        }
        Ok(is_early)
    }

    fn may_yet_be_raised(&self, engine: EngineKind, inspect: &Value) -> bool {
        let policy = inspect.pointer("/HostConfig/RestartPolicy/Name");
        let policy = policy.and_then(Value::as_str).unwrap_or_default();
        engine == EngineKind::Podman
            && RAISED_BY_PODMAN.contains(&policy)
            && self.system.is_podman_raising().unwrap_or_else(|error| {
                tracing::warn!(%error, "it is not known whether podman-restart.service has ended");
                true
            })
    }

    fn stop_returned(&self, operation: &Operation) -> Result<(), Refused> {
        let underway = self.underway(operation)?;
        let client = self.connect()?;
        let new = underway.successor_id()?.ok_or_else(broken)?;
        match is_up(&client, &underway.replaced()?.id)? && !is_up(&client, new)? {
            true => self.put_down(&underway),
            false => Ok(()),
        }
    }

    pub(crate) fn waits_for_its_new_one(&self, op: &OperationId) -> bool {
        let has_fallen = self.store.operations().get(op).map_err(Refused::from);
        let has_fallen = has_fallen.and_then(|operation| match operation {
            Some(one) if matches!(Step::of(&one), Ok(Step::Commit)) => self.has_new_fallen(&one),
            _ => Ok(false),
        });
        has_fallen.unwrap_or_else(|refused| {
            tracing::warn!(%op, %refused, "it is not known whether the new container runs");
            false
        })
    }

    fn has_new_fallen(&self, operation: &Operation) -> Result<bool, Refused> {
        let Some((made, former)) = self.taken_over(operation)? else {
            return Ok(false);
        };
        let id = &made.bound.as_ref().ok_or_else(broken)?.id;
        let client = self.connect()?;
        if !is_there(&client, former.id.as_str())? {
            return Ok(false);
        }
        match client.containers(READING).inspect(id.as_str()) {
            Ok(found) => Ok(has_fallen(&found.typed.state, made.spec.restart)),
            Err(EngineError::NotFound { .. }) => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    fn start_new_again(&self, operation: &Operation, now: SystemTime) -> Result<Progress, Refused> {
        if self.is_going_down(self.connect()?.kind())? {
            let until = seconds(now) + LOOK_AGAIN.as_secs();
            return Ok(Progress::Waiting { until });
        }
        tracing::warn!(op = %operation.id, "the new container does not run, so it is started and checked again");
        self.move_on(operation, Step::Start, now)
    }

    fn taken_over(&self, operation: &Operation) -> Result<Option<(Made, Former)>, Refused> {
        let number = operation.container.ok_or_else(broken)?;
        let Some(record) = self.store.containers().get(number)? else {
            return Ok(None);
        };
        let pending = record.pending;
        let pending = pending.filter(|pending| pending.operation == operation.id);
        let former = pending.and_then(|pending| pending.former);
        Ok(former.map(|former| (record.current, former)))
    }

    fn stop_former(&self, operation: &Operation) -> Result<(), Refused> {
        let Some((_, former)) = self.taken_over(operation)? else {
            return Ok(());
        };
        let look = self.look()?;
        match look.find(former.id.as_str()) {
            Some(container) if container.is_alive() => halt(&look, container)
                .map_err(|refused| previous_left(&container.seen.name, refused)),
            _ => Ok(()),
        }
    }

    fn end_its_stop(&self, operation: &Operation) -> Result<(), Refused> {
        let underway = self.underway(operation)?;
        let look = self.look()?;
        let is_stopping = |one: &&Watched| one.is_alive() && !one.is_running() && !one.is_paused();
        match look.find(&underway.replaced()?.id).filter(is_stopping) {
            Some(container) => halt(&look, container),
            None => Ok(()),
        }
    }

    fn put_down(&self, underway: &Underway) -> Result<(), Refused> {
        let look = self.look()?;
        let replaced = underway.replaced()?;
        let container = look.expect(&replaced.id)?;
        gate::allowed(
            Wanted::Stop,
            &container.seen,
            &look.taint,
            &look.facts.bounds,
        )?;
        if holds_its_ports(&look, container) {
            let (next, former) = (underway.successor_in(&look)?, underway.former_ports());
            let new = &underway.successor()?.published;
            self.ports_pass_on(&look, container, next, former, new)
                .map_err(|refused| taken_port(&refused).unwrap_or(refused))?;
            self.close_before_the_stop(&look, underway.number)?;
            halt(&look, container)?;
        }
        Ok(())
    }

    fn close_before_the_stop(&self, look: &Look, number: Number) -> Result<(), Refused> {
        let guard = self.lock()?;
        self.lay_or_tell(&guard, Some(&look.client), Turn::Stops(number));
        Ok(())
    }

    fn move_on(
        &self,
        operation: &Operation,
        to: Step,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        self.go(&self.lock()?, &operation.id, to, now)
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
            Change::Update | Change::Recreate | Change::Edit | Change::Adopt => {
                rename(&held.look, &replaced.id, &underway.parked())?;
                Step::Create
            }
        };
        self.go(&held.guard, &operation.id, next, now)
    }

    fn create_next(
        &self,
        held: Held<'_>,
        operation: &Operation,
        now: SystemTime,
        spec: Option<&Spec>,
    ) -> Result<Progress, Refused> {
        let mut underway = self.underway(operation)?;
        let mut made = underway.successor()?.clone();
        if made.bound.is_some() {
            return self.go(&held.guard, &operation.id, Step::Start, now);
        }
        let held = match self.id_of(&held.look, made.engine_name.as_str())? {
            Some(id) => {
                clear(&held.look, &id)?;
                self.held(held.guard)?
            }
            None => held,
        };
        let look = &held.look;
        let replaced = underway.replaced()?;
        let old = look.expect(&replaced.id)?;
        let mut spec = match spec {
            Some(spec) => spec.clone(),
            None => {
                let values = match underway.change {
                    Change::Update | Change::Edit => &old.inspect.raw,
                    Change::Recreate | Change::Adopt | Change::Revert => &Value::Null,
                };
                let until = operation.changed + DESCRIBED_WITHIN.as_secs();
                match known_spec(&made.spec, values) {
                    Err(_) if now < SystemTime::UNIX_EPOCH + Duration::from_secs(until) => {
                        return Ok(Progress::Waiting { until });
                    }
                    known => known?,
                }
            }
        };
        if underway.record.stack.is_none() && underway.change != Change::Adopt {
            give_its_name(look, &mut spec, &underway.record);
        }
        made.spec.networks.clone_from(&spec.networks);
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
                self.make(&held, &ready)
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
        let replaced = underway.replaced()?;
        if look.find(&replaced.id).is_some_and(Watched::is_alive) {
            return Err(previous_runs(&replaced.name));
        }
        self.start_checked(held, look.expect(id)?)?;
        self.go(&held.guard, &operation.id, Step::Check, now)
    }

    fn check_new(&self, operation: &Operation, now: SystemTime) -> Result<Progress, Refused> {
        let underway = self.underway(operation)?;
        let client = self.connect()?;
        let id = underway.successor_id()?.ok_or_else(broken)?;
        let inspect = client.containers(READING).inspect(id)?;
        if !inspect.typed.state.running && self.is_going_down(client.kind())? {
            let until = seconds(now) + LOOK_AGAIN.as_secs();
            return Ok(Progress::Waiting { until });
        }
        let replaced = underway.replaced()?;
        if is_up(&client, &replaced.id)? {
            return Err(previous_runs(&replaced.name));
        }
        let since = SystemTime::UNIX_EPOCH + Duration::from_secs(operation.changed);
        let must_stay = underway.change == Change::Adopt && underway.pending.was_running;
        let may_end = !must_stay && underway.successor()?.spec.restart != Restart::Always;
        let until = since + patience(&inspect.raw);
        match health(&inspect.typed.state, may_end, now, since)? {
            Health::Good if must_stay && now < since + HEALTHY_FOR => Ok(Progress::Waiting {
                until: operation.changed + HEALTHY_FOR.as_secs(),
            }),
            Health::Good => self.move_on(operation, Step::Commit, now),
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
            self.drop_leftovers(&held.guard, number);
            let outcome = Outcome::Done(done_with(number, &record.current));
            return self.end(&held.guard, operation, outcome, now);
        }
        let underway = self.underway(operation)?;
        let new = underway.successor()?.clone();
        let is_down = |one: &Watched| has_fallen(&one.inspect.typed.state, new.spec.restart);
        if underway.change == Change::Adopt
            && look.find(&underway.replaced()?.id).is_some()
            && underway.successor_in(look)?.is_none_or(is_down)
        {
            let until = seconds(now) + LOOK_AGAIN.as_secs();
            return Ok(Progress::Waiting { until });
        }
        let old = Made {
            engine_name: engine_name(&underway.parked())?,
            ..underway.record.current.clone()
        };
        let previous = match underway.change {
            Change::Adopt => {
                let former = underway.pending.former.as_ref().ok_or_else(broken)?;
                for volume in &look.volumes {
                    if former.volumes.contains(&volume.name) {
                        self.store.ours().add_volume(&held.guard, volume)?;
                    }
                }
                clear(look, &underway.replaced()?.id)
                    .map_err(|refused| previous_left(&underway.parked(), refused))?;
                None
            }
            Change::Revert => Some(underway.record.current.clone()),
            Change::Update | Change::Recreate | Change::Edit => {
                let oldest = underway.record.previous.as_ref();
                if let Some(bound) = oldest.and_then(|made| made.bound.as_ref()) {
                    discard(look, bound.id.as_str())?;
                }
                let (files, owner) = (self.store.files(), Owner::Container(number));
                if underway.change == Change::Edit && new.files != old.files {
                    files.name_only(&held.guard, &owner, &new.files)?;
                } else if underway.change == Change::Recreate {
                    files.name_also(&held.guard, &owner, &new.files)?;
                }
                Some(old)
            }
        };
        let outcome = Outcome::Done(done_with(number, &new));
        let (former, kept) = (&underway.record.current, places_of(&new));
        self.vacate(&held.guard, number, former, &kept, now)?;
        let record = ContainerRecord {
            want: Want::Running,
            current: new,
            previous,
            pending: None,
            ..underway.record
        };
        containers.save(&held.guard, number, &record)?;
        self.drop_leftovers(&held.guard, number);
        self.end(&held.guard, operation, outcome, now)
    }

    fn stop_new(&self, operation: &Operation, now: SystemTime) -> Result<Progress, Refused> {
        let underway = self.underway(operation)?;
        let look = self.look()?;
        if let Some(container) = underway.successor_in(&look)? {
            let id = &container.seen.id;
            let is_kept = underway.change == Change::Revert;
            if container.is_alive() {
                self.close_before_the_stop(&look, underway.number)?;
                halt(&look, container)
                    .map_err(|refused| leave_the_new_one(&look, &underway, container, refused))?;
            } else if is_kept
                && is_prepared(&look, &container.inspect.typed.state)
                && let Err(refused) = stop_and_free(&look, id, Duration::ZERO)
            {
                if refused.is_passing() {
                    return Err(refused);
                }
                tracing::error!(%id, %refused, "the previous container keeps its ports");
            }
        }
        self.move_on(operation, Step::UndoRemove, now)
    }

    fn remove_new(
        &self,
        held: &Held<'_>,
        operation: &Operation,
        now: SystemTime,
    ) -> Result<Progress, Refused> {
        let mut underway = self.underway(operation)?;
        let left = underway.successor_in(&held.look)?;
        if left.is_some_and(Watched::is_alive) {
            return self.go(&held.guard, &operation.id, Step::UndoStop, now);
        }
        if underway.change != Change::Revert {
            if let Some(container) = left {
                remove(&held.look, &container.seen.id)?;
            }
            let mut made = underway.successor()?.clone();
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
        let is_left = |new: &Watched| underway.change != Change::Revert || new.is_alive();
        if underway.successor_in(&held.look)?.is_some_and(is_left) {
            return self.go(&held.guard, &operation.id, Step::UndoStop, now);
        }
        if underway.pending.was_running {
            let (look, replaced) = (&held.look, underway.replaced()?);
            let previous = look.expect(&replaced.id)?;
            if previous.is_paused() {
                unpause(look, &replaced.id)?;
                let turn = Turn::Started(&replaced.id);
                self.lay_or_tell(&held.guard, Some(&look.client), turn);
            } else {
                self.start_checked(held, previous)?;
            }
        }
        let failure = operation
            .cause
            .clone()
            .unwrap_or_else(|| Refused::new("containers.failed.interrupted").failure());
        self.end(&held.guard, operation, Outcome::Failed(failure), now)
    }
}

fn give_its_name(look: &Look, spec: &mut Spec, record: &ContainerRecord) {
    let own: Vec<&ContainerId> = record.engine_ids().collect();
    let name = &spec.name;
    for network in &mut spec.networks {
        if network.aliases.contains(name) || !look.keeps_names(&network.name) {
            continue;
        }
        if look.has_name(&network.name, name, &own) {
            tracing::warn!(
                container = %name,
                network = %network.name,
                "another container has this name in the network, so the updated one is not found by it"
            );
            continue;
        }
        network.aliases.push(name.clone());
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

fn has_fallen(state: &ContainerState, restart: Restart) -> bool {
    let has_ended = state.status == "exited" && state.exit_code == 0 && restart != Restart::Always;
    !is_alive(state) && !has_ended
}

fn is_there(client: &Client, id: &str) -> Result<bool, Refused> {
    match client.containers(READING).inspect(id) {
        Ok(_) => Ok(true),
        Err(EngineError::NotFound { .. }) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn is_up(client: &Client, id: &str) -> Result<bool, Refused> {
    match client.containers(READING).inspect(id) {
        Ok(found) => Ok(is_alive(&found.typed.state)),
        Err(EngineError::NotFound { .. }) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn halt(look: &Look, container: &Watched) -> Result<(), Refused> {
    let id = &container.seen.id;
    if container.is_paused() {
        unpause(look, id)?;
    }
    let grace = match container.is_alive() {
        true => grace_of(&container.inspect.raw),
        false => Duration::ZERO,
    };
    stop_and_free(look, id, grace)
}

fn leave_the_new_one(look: &Look, underway: &Underway, new: &Watched, refused: Refused) -> Refused {
    if let Err(left) = stop_beside(look, underway, new) {
        let op = &underway.pending.operation;
        tracing::error!(%op, %refused, %left, "the previous container is not stopped beside the new one");
        return left;
    }
    if refused.is_passing() {
        return refused;
    }
    Refused::new("containers.failed.new_left")
        .with("container", &new.seen.name)
        .with("why", refused.key())
        .with("message", refused)
}

fn stop_beside(look: &Look, underway: &Underway, new: &Watched) -> Result<(), Refused> {
    let replaced = underway.replaced()?;
    if !is_up(&look.client, &new.seen.id)? || !is_up(&look.client, &replaced.id)? {
        return Ok(());
    }
    halt(look, look.expect(&replaced.id)?)
}

fn stop_and_free(look: &Look, id: &str, grace: Duration) -> Result<(), Refused> {
    stop(look, id, grace)?;
    let left = look.client.containers(READING).inspect(id)?.typed;
    if is_alive(&left.state) {
        return Err(previous_runs(&left.name));
    }
    match is_prepared(look, &left.state) {
        true => Err(Refused::new("containers.failed.engine_broken")
            .with("message", "a stopped container still holds its ports")),
        false => Ok(()),
    }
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

fn mounts_of(files: &[EditedFile], secret: bool) -> Vec<FileMount> {
    let wanted = files.iter().filter(|file| file.secret == secret);
    wanted
        .map(|file| FileMount {
            name: file.name.clone(),
            target: file.target.clone(),
        })
        .collect()
}

fn value_in<'a>(inspect: &'a Value, name: &str) -> Option<&'a str> {
    let entries = inspect.pointer("/Config/Env").and_then(Value::as_array);
    entries
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find_map(|entry| entry.strip_prefix(name)?.strip_prefix('='))
}

fn known_spec(recorded: &RecordedSpec, inspect: &Value) -> Result<Spec, Refused> {
    let variables = recorded.variables.iter().map(|variable| {
        let name = variable.name().as_str();
        let value = match variable.value() {
            Some(value) => Some(value.clone()),
            None => value_in(inspect, name).and_then(|value| Text::new(value).ok()),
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
