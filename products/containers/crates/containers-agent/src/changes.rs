use std::collections::BTreeMap;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use keel_containers_engine::{ContainerState, Error as EngineError, Timeouts};
use keel_containers_rules::gate::{self, EngineOperation, Operation};
use keel_containers_rules::kind::Kind;
use keel_containers_rules::names::{
    AdoptedName, ContainerId, FileName, Name, NetworkId, OperationId,
};
use keel_containers_rules::policy::RESERVED_NETWORKS;
use keel_containers_rules::taint::{Seen, Uses};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::check::is_prepared;
use crate::closed::Turn;
use crate::containers::{Bound, ContainerRecord, Made, Number, Numbered, Pending, Want};
use crate::error::Error;
use crate::files::{Content, FileText, Owner};
use crate::folders::Inside;
use crate::keys::Mark;
use crate::lock::Guard;
use crate::look::{Look, Watched, is_alive};
use crate::operations::{Begun, Done, Outcome};
use crate::refused::Refused;
use crate::server::{CHANGING, Held, READING, Server};
use crate::steps::has_no_step;
use crate::store::Entry;

const GRACE: u32 = 10;
const MOST_GRACE: u32 = 600;
const SPARE: Duration = Duration::from_secs(60);
const AGAIN_WITHIN: Duration = Duration::from_secs(10 * 60);
const AGAIN_AFTER: Duration = Duration::from_secs(1);
pub(crate) const RESTART: &str = "restart";
pub(crate) const STOP: &str = "stop";
const MADE_BY: &str = "keel.operation";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub op: OperationId,
    pub id: ContainerId,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    pub op: OperationId,
    pub id: ContainerId,
    pub grace: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Which {
    Id(ContainerId),
    Number(Number),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    pub op: OperationId,
    pub container: Which,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeCreate {
    pub op: OperationId,
    pub name: Name,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeRemove {
    pub op: OperationId,
    pub name: AdoptedName,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkCreate {
    pub op: OperationId,
    pub name: Name,
    #[serde(default)]
    pub internal: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkRemove {
    pub op: OperationId,
    pub id: NetworkId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilePut {
    pub op: OperationId,
    pub owner: Owner,
    pub name: FileName,
    pub content: FileText,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRemove {
    pub op: OperationId,
    pub owner: Owner,
    pub name: FileName,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderCreate {
    pub op: OperationId,
    pub stack: AdoptedName,
    pub folder: Name,
    pub inside: Inside,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineRestart {
    pub op: OperationId,
}

impl Server {
    pub fn start(&self, request: &Start) -> Result<Done, Refused> {
        self.once("start", &request.op, request, |held, _| {
            if request.keep {
                stays_when_stopped(held.look.expect(request.id.as_str())?)?;
            }
            self.start_one(held, &request.id, &request.op)
        })
    }

    fn start_one(
        &self,
        held: &Held<'_>,
        id: &ContainerId,
        op: &OperationId,
    ) -> Result<Done, Refused> {
        let container = held.look.expect(id.as_str())?;
        self.is_free_for(op, &held.look, container)?;
        self.is_current(&held.look, container)?;
        self.run(held, container)
    }

    pub fn restart(&self, request: &Stop) -> Result<Done, Refused> {
        let grace = grace(request.grace)?;
        let (op, id) = (&request.op, &request.id);
        let (kind, args) = (kind(RESTART)?, self.args(request)?);
        self.led(op, &kind, &args, || {
            let held = self.hold()?;
            let operations = self.store.operations();
            operations.begin(&held.guard, op, &kind, &args, SystemTime::now())?;
            let container = match self.may_restart(&held, request) {
                Ok(container) => container,
                Err(refused) => return self.finish_restart(&held.guard, op, Err(refused)),
            };
            if is_gone_when_stopped(container) {
                let restarted = restart_whole(&held.look, container, grace);
                return self.finish_restart(&held.guard, op, restarted);
            }
            if let Some((entry, _)) = held.look.recorded(id.as_str()) {
                let turn = Turn::Stops(entry.number);
                self.lay_or_tell(&held.guard, Some(&held.look.client), turn);
            }
            let Held { guard, look } = held;
            drop(guard);
            let stopped = stop(&look, id.as_str(), grace);
            self.start_again(id, op, stopped)
        })
    }

    fn may_restart<'a>(&self, held: &'a Held<'_>, request: &Stop) -> Result<&'a Watched, Refused> {
        let (op, id, look) = (&request.op, &request.id, &held.look);
        let container = look.expect(id.as_str())?;
        if request.keep {
            stays_when_stopped(container)?;
        }
        self.is_free_for(op, look, container)?;
        self.is_current(look, container)?;
        self.before_start(held, container, Operation::Restart)?;
        self.touch(held, container)?;
        if let Some((entry, _)) = look.recorded(id.as_str()) {
            let record = ContainerRecord {
                want: Want::Running,
                pending: Some(Pending {
                    operation: op.clone(),
                    next: None,
                    former: None,
                    was_running: container.is_running(),
                }),
                ..entry.container.clone()
            };
            let containers = self.store.containers();
            containers.save(&held.guard, entry.number, &record)?;
        }
        Ok(container)
    }

    fn start_again(
        &self,
        id: &ContainerId,
        op: &OperationId,
        mut stopped: Result<(), Refused>,
    ) -> Result<Done, Refused> {
        let until = Instant::now() + AGAIN_WITHIN;
        loop {
            let refused = match self.hold() {
                Ok(held) => {
                    let container = held.look.find(id.as_str());
                    if !container.is_some_and(Watched::is_alive) {
                        stopped = Ok(());
                    }
                    let started = stopped
                        .clone()
                        .and_then(|()| self.start_stopped(&held, id, op));
                    match started {
                        Err(refused) if refused.is_passing() && stopped.is_ok() => refused,
                        started => return self.finish_restart(&held.guard, op, started),
                    }
                }
                Err(refused) => refused,
            };
            if !refused.is_passing() || Instant::now() >= until {
                return self.finish_restart(&self.lock()?, op, Err(refused));
            }
            tracing::warn!(%op, %refused, "a container that restarts is not started yet");
            thread::sleep(AGAIN_AFTER);
        }
    }

    fn start_stopped(
        &self,
        held: &Held<'_>,
        id: &ContainerId,
        op: &OperationId,
    ) -> Result<Done, Refused> {
        match held.look.recorded(id.as_str()) {
            Some((entry, _)) if entry.container.want == Want::Stopped => {
                Err(Refused::new("containers.failed.interrupted"))
            }
            _ => self.start_one(held, id, op),
        }
    }

    fn finish_restart(
        &self,
        guard: &Guard<'_>,
        op: &OperationId,
        restarted: Result<Done, Refused>,
    ) -> Result<Done, Refused> {
        let containers = self.store.containers();
        for entry in containers.list()? {
            let Entry::Whole(Numbered { number, container }) = entry else {
                continue;
            };
            let pending = container.pending.as_ref();
            if pending.is_some_and(|pending| pending.operation == *op) {
                let record = ContainerRecord {
                    pending: None,
                    ..container
                };
                containers.save(guard, number, &record)?;
            }
        }
        let has_failed = restarted.is_err();
        let finished = self.finish(guard, op, restarted);
        if has_failed {
            self.lay_or_tell(guard, None, Turn::Nobody);
        }
        finished
    }

    pub(crate) fn close_left(&self, look: &Look, now: SystemTime) -> Result<Vec<Number>, Refused> {
        let operations = self.store.operations();
        let left = |op: &OperationId| -> Result<Option<_>, Refused> {
            let open = operations.get(op)?.filter(|one| one.outcome.is_none());
            Ok(open.filter(|one| one.kind.as_str() == RESTART || has_no_step(one)))
        };
        let mut closed = Vec::new();
        for Numbered { number, container } in &look.records {
            let Some(Pending { operation: op, .. }) = &container.pending else {
                continue;
            };
            if left(op)?.is_none() {
                continue;
            }
            let _lead = match self.store.lead(op) {
                Ok(Some(lead)) => lead,
                Ok(None) => continue,
                Err(error) => {
                    tracing::error!(%op, %error, "it is not known whether an operation goes on");
                    continue;
                }
            };
            let guard = self.lock()?;
            if let Some(operation) = left(op)? {
                let failure = Refused::new("containers.failed.interrupted").failure();
                operations.finish(&guard, op, Outcome::Failed(failure), now)?;
                let kind = operation.kind.as_str();
                tracing::warn!(%op, kind, container = %number, "an operation nobody carries out is closed");
                if kind == RESTART {
                    closed.push(*number);
                }
            }
        }
        Ok(closed)
    }

    pub fn stop(&self, request: &Stop) -> Result<Done, Refused> {
        let grace = grace(request.grace)?;
        let op = &request.op;
        let (kind, args) = (kind(STOP)?, self.args(request)?);
        self.led(op, &kind, &args, || {
            let guard = self.lock()?;
            let look = self.look()?;
            let container = look.expect(request.id.as_str())?;
            if request.keep {
                stays_when_stopped(container)?;
            }
            gate::allowed(
                Operation::Stop,
                &container.seen,
                &look.taint,
                &look.facts.bounds,
            )?;
            let operations = self.store.operations();
            if let Some(by) = self.changing(&look, container)?
                && operations
                    .get(&by)?
                    .is_none_or(|by| by.kind.as_str() != RESTART)
            {
                return Err(in_progress(&by));
            }
            self.is_current(&look, container)?;
            operations.begin(&guard, op, &kind, &args, SystemTime::now())?;
            let recorded = look.recorded(&container.seen.id);
            if let Some((entry, _)) = recorded {
                operations.concerns(&guard, op, entry.number)?;
            }
            self.want(&guard, &look, container, Want::Stopped)?;
            if let Some((entry, _)) = recorded {
                self.lay_or_tell(&guard, Some(&look.client), Turn::Stops(entry.number));
            }
            drop(guard);
            let stopped =
                stop(&look, &container.seen.id, grace).and_then(|()| done(&look, container));
            let guard = self.lock()?;
            let has_failed = stopped.is_err();
            let finished = self.finish(&guard, op, stopped);
            if has_failed {
                self.lay_or_tell(&guard, Some(&look.client), Turn::Nobody);
            }
            finished
        })
    }

    pub fn remove(&self, request: &Remove) -> Result<Done, Refused> {
        self.once("remove", &request.op, request, |held, _| {
            let look = &held.look;
            match &request.container {
                Which::Number(number) => {
                    let entry = look.records.iter().find(|entry| entry.number == *number);
                    let entry = entry.ok_or(Error::UnknownContainer(*number))?;
                    self.remove_recorded(held, entry, None)
                }
                Which::Id(id) => match look.recorded(id.as_str()) {
                    Some((entry, _)) => self.remove_recorded(held, entry, Some(id)),
                    None => {
                        let container = look.expect(id.as_str())?;
                        self.is_at_rest(look, container)?;
                        self.may_remove(look, container)?;
                        remove(look, &container.seen.id)?;
                        done(look, container)
                    }
                },
            }
        })
    }

    fn remove_recorded(
        &self,
        held: &Held<'_>,
        entry: &Numbered,
        asked: Option<&ContainerId>,
    ) -> Result<Done, Refused> {
        let (look, number) = (&held.look, entry.number);
        let removed = Done {
            container: Some(number),
            ..Done::default()
        };
        self.settle_one(held, entry)?;
        let containers = self.store.containers();
        let Some(record) = containers.get(number)? else {
            return Ok(removed);
        };
        if let Some(pending) = &record.pending {
            return Err(in_progress(&pending.operation));
        }
        let previous = asked.filter(|id| !is_bound_to(&record.current, id.as_str()));
        let bound: Vec<&Bound> = record
            .all_made()
            .filter_map(|made| made.bound.as_ref())
            .filter(|bound| previous.is_none_or(|id| bound.id == *id))
            .collect();
        for container in bound.iter().filter_map(|one| look.find(one.id.as_str())) {
            self.may_remove(look, container)?;
        }
        if previous.is_none() && record.want != Want::Stopped {
            let stopped = ContainerRecord {
                want: Want::Stopped,
                ..record.clone()
            };
            containers.save(&held.guard, number, &stopped)?;
        }
        if previous.is_none() {
            self.lay_or_tell(&held.guard, Some(&look.client), Turn::Stops(number));
        }
        let gone = bound.into_iter().try_for_each(|one| {
            stop(look, one.id.as_str(), Duration::from_secs(GRACE.into()))?;
            remove(look, one.id.as_str())
        });
        if let Err(refused) = gone {
            self.lay_or_tell(&held.guard, Some(&look.client), Turn::Nobody);
            return Err(refused);
        }
        match previous {
            Some(id) => {
                let is_kept = |made: &Made| !is_bound_to(made, id.as_str());
                let record = ContainerRecord {
                    previous: record.previous.filter(is_kept),
                    ..record
                };
                containers.save(&held.guard, number, &record)?;
            }
            None => {
                let (made, now) = (&record.current, SystemTime::now());
                self.vacate(&held.guard, number, made, &[], now)?;
                containers.remove(&held.guard, number)?;
            }
        }
        Ok(removed)
    }

    pub fn volume_create(&self, request: &VolumeCreate) -> Result<Done, Refused> {
        self.once("volume.create", &request.op, request, |held, _| {
            let wanted = EngineOperation::VolumeCreate {
                driver: "local",
                has_options: false,
            };
            gate::allowed_on_engine(wanted, &held.look.taint)?;
            let name = request.name.as_str();
            let mut volumes = held.look.volumes.iter();
            if let Some(there) = volumes.find(|volume| volume.name == name)
                && !is_made_by(&request.op, &there.labels)
            {
                return Err(exists(name));
            }
            self.make_volume(held, name, &request.op)?;
            Ok(Done::default())
        })
    }

    pub fn volume_remove(&self, request: &VolumeRemove) -> Result<Done, Refused> {
        self.once(
            "volume.remove",
            &request.op,
            request,
            |held, is_repeated| {
                let look = &held.look;
                let name = request.name.as_str();
                let ours = self.store.ours().get()?;
                match look.volumes.iter().find(|volume| volume.name == name) {
                    Some(volume) => {
                        let wanted = EngineOperation::VolumeRemove {
                            name,
                            made_by_keel: ours.has_volume(volume),
                        };
                        gate::allowed_on_engine(wanted, &look.taint)?;
                        gone(look.client.volumes(CHANGING).remove(name))?;
                    }
                    None if is_repeated => {}
                    None => return Err(absent(name)),
                }
                self.store.touched().forget_volume(&held.guard, name)?;
                self.store.ours().forget_volume(&held.guard, name)?;
                Ok(Done::default())
            },
        )
    }

    pub fn network_create(&self, request: &NetworkCreate) -> Result<Done, Refused> {
        self.once("network.create", &request.op, request, |held, _| {
            let look = &held.look;
            let name = request.name.as_str();
            let wanted = EngineOperation::NetworkCreate {
                driver: "bridge",
                has_options: false,
            };
            gate::allowed_on_engine(wanted, &look.taint)?;
            let there = look.networks.iter().find(|network| network.name == name);
            let id = match there {
                Some(network) if is_made_by(&request.op, &network.labels) => network.id.clone(),
                Some(_) => return Err(exists(name)),
                None if RESERVED_NETWORKS.contains(&name) => return Err(exists(name)),
                None => {
                    let body = json!({
                        "Name": name,
                        "Driver": "bridge",
                        "Internal": request.internal,
                        "CheckDuplicate": true,
                        "Labels": { MADE_BY: request.op },
                    });
                    look.client.networks(CHANGING).create(&body)?.id
                }
            };
            self.store.ours().add_network(&held.guard, &id)?;
            Ok(Done::default())
        })
    }

    pub fn network_remove(&self, request: &NetworkRemove) -> Result<Done, Refused> {
        self.once(
            "network.remove",
            &request.op,
            request,
            |held, is_repeated| {
                let look = &held.look;
                let id = request.id.as_str();
                if !look.networks.iter().any(|network| network.id == id) {
                    return match is_repeated {
                        true => Ok(Done::default()),
                        false => Err(absent(id)),
                    };
                }
                let wanted = EngineOperation::NetworkRemove {
                    id,
                    made_by_keel: self.store.ours().get()?.has_network(id),
                };
                gate::allowed_on_engine(wanted, &look.taint)?;
                gone(look.client.networks(CHANGING).remove(id))?;
                Ok(Done::default())
            },
        )
    }

    pub fn file_put(&self, request: &FilePut) -> Result<Done, Refused> {
        let content = Content::new(request.content.as_str())?;
        self.once("file.put", &request.op, request, |held, _| {
            self.may_change(&held.look, &request.owner, Operation::FilePut)?;
            self.store.files().put(
                &held.guard,
                &request.owner,
                &request.name,
                &content,
                request.secret,
            )?;
            Ok(Done::default())
        })
    }

    pub fn file_remove(&self, request: &FileRemove) -> Result<Done, Refused> {
        self.once("file.remove", &request.op, request, |held, _| {
            self.may_change(&held.look, &request.owner, Operation::FileRemove)?;
            let files = self.store.files();
            files.remove(&held.guard, &request.owner, &request.name)?;
            Ok(Done::default())
        })
    }

    pub fn folder_create(&self, request: &FolderCreate) -> Result<Done, Refused> {
        self.once("folder.create", &request.op, request, |held, _| {
            let owner = Owner::Stack(request.stack.clone());
            self.may_change(&held.look, &owner, Operation::FolderCreate)?;
            self.folders().ensure(
                &held.guard,
                &request.stack,
                &request.folder,
                request.inside,
                held.look.remap,
            )?;
            Ok(Done::default())
        })
    }

    pub fn engine_restart(&self, request: &EngineRestart) -> Result<Done, Refused> {
        let look = Self::look_and_wake;
        self.once_seen("engine.restart", &request.op, request, look, |held, _| {
            let look = &held.look;
            gate::allowed_on_engine(EngineOperation::EngineRestart, &look.taint)?;
            self.system
                .restart_engine(look.client.kind())
                .map_err(|message| {
                    Refused::new("containers.failed.engine_restart").with("message", message)
                })?;
            Ok(Done::default())
        })
    }

    pub(crate) fn once<R: Serialize>(
        &self,
        name: &str,
        op: &OperationId,
        request: &R,
        run: impl FnOnce(&Held<'_>, bool) -> Result<Done, Refused>,
    ) -> Result<Done, Refused> {
        self.once_seen(name, op, request, Self::look, run)
    }

    fn once_seen<R: Serialize>(
        &self,
        name: &str,
        op: &OperationId,
        request: &R,
        look: fn(&Self) -> Result<Look, Refused>,
        run: impl FnOnce(&Held<'_>, bool) -> Result<Done, Refused>,
    ) -> Result<Done, Refused> {
        let args = self.args(request)?;
        let kind = kind(name)?;
        let guard = self.lock()?;
        if let Some(answer) = self.answered(op, &kind, &args)? {
            return answer;
        }
        let held = Self::whole(guard, look(self)?)?;
        let operations = self.store.operations();
        let begun = operations.begin(&held.guard, op, &kind, &args, SystemTime::now())?;
        let result = run(&held, matches!(begun, Begun::Earlier(_)));
        self.finish(&held.guard, op, result)
    }

    pub(crate) fn led(
        &self,
        op: &OperationId,
        kind: &Name,
        args: &Mark,
        run: impl FnOnce() -> Result<Done, Refused>,
    ) -> Result<Done, Refused> {
        let lead = self.store.lead(op)?;
        if let Some(answer) = self.answered(op, kind, args)? {
            return answer;
        }
        match lead {
            Some(_lead) => run(),
            None => Err(in_progress(op)),
        }
    }

    pub(crate) fn begin(&self, op: &OperationId, kind: &Name, args: &Mark) -> Result<(), Refused> {
        let guard = self.lock()?;
        let operations = self.store.operations();
        operations.begin(&guard, op, kind, args, SystemTime::now())?;
        Ok(())
    }

    pub(crate) fn args<R: Serialize>(&self, request: &R) -> Result<Mark, Refused> {
        let text = serde_json::to_vec(request)
            .map_err(|error| Refused::new("containers.failed.state").with("message", error))?;
        Ok(self.store.mark(&text)?)
    }

    pub(crate) fn answered(
        &self,
        op: &OperationId,
        kind: &Name,
        args: &Mark,
    ) -> Result<Option<Result<Done, Refused>>, Refused> {
        let earlier = self.store.operations().earlier(op, kind, args)?;
        Ok(earlier
            .and_then(|operation| operation.outcome)
            .map(|outcome| match outcome {
                Outcome::Done(done) => Ok(done),
                Outcome::Failed(failure) => Err(failure.into()),
            }))
    }

    pub(crate) fn finish(
        &self,
        guard: &Guard<'_>,
        op: &OperationId,
        result: Result<Done, Refused>,
    ) -> Result<Done, Refused> {
        if result.as_ref().is_err_and(Refused::is_passing) {
            return result;
        }
        let outcome = match &result {
            Ok(done) => Outcome::Done(done.clone()),
            Err(refused) => Outcome::Failed(refused.failure()),
        };
        let operations = self.store.operations();
        operations.finish(guard, op, outcome, SystemTime::now())?;
        result
    }

    pub(crate) fn run(&self, held: &Held<'_>, container: &Watched) -> Result<Done, Refused> {
        let look = &held.look;
        self.start_checked(held, container)?;
        self.want(&held.guard, look, container, Want::Running)?;
        done(look, container)
    }

    pub(crate) fn start_checked(
        &self,
        held: &Held<'_>,
        container: &Watched,
    ) -> Result<(), Refused> {
        let (look, id) = (&held.look, &container.seen.id);
        if !container.is_running() {
            self.before_start(held, container, Operation::Start)?;
            self.touch(held, container)?;
            let started = look.client.containers(CHANGING).start(id);
            settled(look, id, started, |state| state.running)?;
        }
        self.lay_or_tell(&held.guard, Some(&look.client), Turn::Started(id));
        Ok(())
    }

    fn touch(&self, held: &Held<'_>, container: &Watched) -> Result<(), Refused> {
        if container.seen.verdict.kind == Kind::Own {
            self.store
                .touched()
                .add(&held.guard, &container.seen.uses)?;
        }
        Ok(())
    }

    fn want(
        &self,
        guard: &Guard<'_>,
        look: &Look,
        container: &Watched,
        want: Want,
    ) -> Result<(), Refused> {
        let Some((entry, _)) = look.recorded(&container.seen.id) else {
            return Ok(());
        };
        let Some(mut record) = self.store.containers().get(entry.number)? else {
            return Ok(());
        };
        if record.want != want {
            record.want = want;
            self.store.containers().save(guard, entry.number, &record)?;
        }
        Ok(())
    }

    pub(crate) fn is_at_rest(&self, look: &Look, container: &Watched) -> Result<(), Refused> {
        match self.changing(look, container)? {
            Some(by) => Err(in_progress(&by)),
            None => Ok(()),
        }
    }

    fn is_free_for(
        &self,
        op: &OperationId,
        look: &Look,
        container: &Watched,
    ) -> Result<(), Refused> {
        match self.changing(look, container)? {
            Some(by) if by != *op => Err(in_progress(&by)),
            _ => Ok(()),
        }
    }

    fn changing(&self, look: &Look, container: &Watched) -> Result<Option<OperationId>, Refused> {
        let id = container.seen.id.as_str();
        for entry in &look.records {
            let Some(record) = self.store.containers().get(entry.number)? else {
                continue;
            };
            let Some(pending) = &record.pending else {
                continue;
            };
            let former = pending.former.as_ref();
            if former.is_some_and(|former| former.id.as_str() == id)
                || record.all_made().any(|made| is_bound_to(made, id))
            {
                return Ok(Some(pending.operation.clone()));
            }
        }
        Ok(None)
    }

    pub(crate) fn is_current(&self, look: &Look, container: &Watched) -> Result<(), Refused> {
        let id = container.seen.id.as_str();
        match look.recorded(id) {
            Some((entry, _)) if !is_bound_to(&entry.container.current, id) => {
                Err(Refused::new("containers.failed.previous_container"))
            }
            _ => Ok(()),
        }
    }

    fn may_remove(&self, look: &Look, container: &Watched) -> Result<(), Refused> {
        let operation = Operation::Remove {
            stopped: !container.is_running(),
        };
        Ok(gate::allowed(
            operation,
            &container.seen,
            &look.taint,
            &look.facts.bounds,
        )?)
    }

    pub(crate) fn may_change(
        &self,
        look: &Look,
        owner: &Owner,
        operation: Operation<'_>,
    ) -> Result<(), Refused> {
        let bounds = &look.facts.bounds;
        if let Owner::Container(number) = owner {
            let entry = look.records.iter().find(|entry| entry.number == *number);
            let record = &entry.ok_or(Error::UnknownContainer(*number))?.container;
            if let Some(pending) = &record.pending {
                return Err(in_progress(&pending.operation));
            }
            if let Some(bound) = &record.current.bound {
                let container = look.expect(bound.id.as_str())?;
                return Ok(gate::allowed(
                    operation,
                    &container.seen,
                    &look.taint,
                    bounds,
                )?);
            }
        }
        let planned = Seen::planned(
            look.engine(),
            "",
            Uses::default(),
            look.shares_ids(),
            &look.facts,
        );
        Ok(gate::allowed(operation, &planned, &look.taint, bounds)?)
    }

    pub(crate) fn make_volume(
        &self,
        held: &Held<'_>,
        name: &str,
        op: &OperationId,
    ) -> Result<(), Refused> {
        let body = json!({ "Name": name, "Driver": "local", "Labels": { MADE_BY: op } });
        let volumes = held.look.client.volumes(CHANGING);
        let volume = match (volumes.create(&body), volumes.inspect(name)) {
            (Ok(_), found) => found?.typed,
            (Err(error), Ok(found)) if error.outcome_unknown() => found.typed,
            (Err(error), _) => return Err(error.into()),
        };
        let is_plain = volume.driver == "local" && volume.options.is_empty();
        if volume.name != name || !is_plain || !is_made_by(op, &volume.labels) {
            return Err(exists(name));
        }
        Ok(self.store.ours().add_volume(&held.guard, &volume)?)
    }
}

fn is_bound_to(made: &Made, id: &str) -> bool {
    made.bound
        .as_ref()
        .is_some_and(|bound| bound.id.as_str() == id)
}

fn is_made_by(op: &OperationId, labels: &BTreeMap<String, String>) -> bool {
    labels.get(MADE_BY).is_some_and(|by| by == op.as_str())
}

pub(crate) fn is_gone_when_stopped(container: &Watched) -> bool {
    auto_remove(container) == Some(true)
}

fn stays_when_stopped(container: &Watched) -> Result<(), Refused> {
    if auto_remove(container) == Some(false) {
        return Ok(());
    }
    Err(Refused::new("containers.failed.gone_when_stopped").with("container", &container.seen.name))
}

fn auto_remove(container: &Watched) -> Option<bool> {
    let inspect = &container.inspect.raw;
    inspect.pointer("/HostConfig/AutoRemove")?.as_bool()
}

fn restart_whole(look: &Look, container: &Watched, grace: Duration) -> Result<Done, Refused> {
    let id = &container.seen.id;
    let within = Timeouts::new(CHANGING.write, grace + SPARE);
    let restarted = look.client.containers(within).restart(id, grace);
    settled(look, id, restarted, |state| state.running)?;
    done(look, container)
}

pub(crate) fn kind(name: &str) -> Result<Name, Refused> {
    Name::new(name).map_err(|error| Refused::new("containers.failed.state").with("message", error))
}

fn grace(asked: Option<u32>) -> Result<Duration, Refused> {
    let seconds = asked.unwrap_or(GRACE);
    if seconds > MOST_GRACE {
        return Err(Refused::new("containers.failed.grace").with("most", MOST_GRACE));
    }
    Ok(Duration::from_secs(seconds.into()))
}

pub(crate) fn in_progress(operation: &OperationId) -> Refused {
    Refused::new("containers.failed.in_progress").with("operation", operation)
}

pub(crate) fn exists(name: impl ToString) -> Refused {
    Refused::new("containers.failed.exists").with("name", name)
}

fn absent(name: &str) -> Refused {
    Refused::new("containers.failed.not_found").with("message", name)
}

pub(crate) fn done(look: &Look, container: &Watched) -> Result<Done, Refused> {
    let recorded = look.recorded(&container.seen.id);
    Ok(Done {
        container: recorded.map(|(entry, _)| entry.number),
        id: Some(ContainerId::new(&container.seen.id).map_err(|error| {
            Refused::new("containers.failed.engine_broken").with("message", error)
        })?),
        image: recorded.map(|(_, made)| made.image.clone()),
    })
}

pub(crate) fn gone<T>(result: Result<T, EngineError>) -> Result<(), Refused> {
    match result {
        Ok(_) | Err(EngineError::NotFound { .. }) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn settled<T>(
    look: &Look,
    id: &str,
    result: Result<T, EngineError>,
    is_so: impl Fn(&ContainerState) -> bool,
) -> Result<(), Refused> {
    let Err(error) = result else {
        return Ok(());
    };
    if error.outcome_unknown()
        && let Ok(found) = look.client.containers(READING).inspect(id)
        && is_so(&found.typed.state)
    {
        return Ok(());
    }
    Err(error.into())
}

pub(crate) fn stop(look: &Look, id: &str, grace: Duration) -> Result<(), Refused> {
    let within = Timeouts::new(CHANGING.write, grace + SPARE);
    let stopped = look.client.containers(within).stop(id, grace);
    match stopped {
        Err(EngineError::NotFound { .. }) => Ok(()),
        other => settled(look, id, other, |state| {
            !is_alive(state) && !is_prepared(look, state)
        }),
    }
}

pub(crate) fn unpause(look: &Look, id: &str) -> Result<(), Refused> {
    let resumed = look.client.containers(CHANGING).unpause(id);
    settled(look, id, resumed, |state| !state.paused)
}

pub(crate) fn remove(look: &Look, id: &str) -> Result<(), Refused> {
    let removed = look.client.containers(CHANGING).remove(id, false);
    match removed {
        Err(error) if error.outcome_unknown() => {
            match look.client.containers(READING).inspect(id) {
                Err(EngineError::NotFound { .. }) => Ok(()),
                _ => Err(error.into()),
            }
        }
        other => gone(other),
    }
}

pub(crate) fn clear(look: &Look, id: &str) -> Result<(), Refused> {
    let found = look.client.containers(READING).inspect(id);
    if found.is_ok_and(|found| is_alive(&found.typed.state))
        && let Err(refused) = stop(look, id, Duration::ZERO)
    {
        tracing::warn!(id, %refused, "a container to be removed does not stop");
    }
    remove(look, id)
}
