use std::time::Duration;

use keel::prelude::*;
use keel::sdk::TaskStop;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::system::{Caller, CallerOptions, SecretCipher, TaskRunner};
use keel::sdk::task::TaskHandle;
use keel::sdk::tokio::time::{Instant, sleep};
use keel::types::ErrorCode;
use keel_system::tasks::api::Drain;

use crate::MANAGE;
use crate::access::STACK_GET;
use crate::advance::{
    ADVANCE, Asked, Move, PORT_BUSY, SETUP_UNDONE, Stack, VOLUME_GONE, port_of, read, unhealthy,
    working,
};
use crate::entity::{INSTALLING, Options, PREPARE, PUBLISH, REMOVING, SETUP, START, app};
use crate::install::UNKNOWN_APP;
use crate::kept::described;
use crate::machine::{Machine, Volume, images, volumes};
use crate::manifest::{App, images_of};
use crate::place::{may_listen, unmade, volumes_of};
use crate::sweep::{is_alive, is_done};
use crate::view::Pick;
use crate::words::reason_of;

pub(crate) const RUN: &str = "containers.app.run";
pub(crate) const CLASS: &str = "containers.app";
const VOLUME_EXISTS: &str = "containers.app.error.volume";
const VOLUME_UNMADE: &str = "containers.app.error.volume_unmade";
const SETUP_FAILED: &str = "containers.app.error.setup";
const START_FAILED: &str = "containers.app.error.start";
const IMAGE_UNAVAILABLE: &str = "containers.app.error.image_unavailable";
const NO_STACK: &str = "containers.app.error.no_stack";
pub(crate) const STOPPED: &str = "containers.app.error.stopped";
const CANCELLED: &str = "containers.app.error.cancelled";
const REMOVAL_CANCELLED: &str = "containers.app.error.removal_cancelled";
const NOT_A_TASK: &str = "containers.app.error.not_a_task";
const TICK: Duration = Duration::from_secs(1);
const HEALTH_PATIENCE: Duration = Duration::from_secs(120);
const TRIES_TO_SEE: u32 = 5;
const STEPS: [&str; 4] = [PREPARE, SETUP, START, PUBLISH];

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppRan")]
struct Ran {
    id: String,
}

pub(crate) struct Work<'a> {
    pub(crate) call: &'a Call<Pick>,
    task: &'a TaskHandle,
    caller: Arc<dyn Caller>,
    drain: Arc<Drain>,
    runner: Arc<dyn TaskRunner>,
}

pub(crate) fn run() -> FunctionDef {
    function::<Pick, Ran>(RUN)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(|call: Call<Pick>| async move { work(&call).await })
}

async fn work(call: &Call<Pick>) -> Result<Ran> {
    let work = Work {
        call,
        task: call.task().ok_or_else(|| KeelError::internal(NOT_A_TASK))?,
        caller: call.require::<dyn Caller>()?,
        drain: call.require::<Drain>()?,
        runner: call.require::<dyn TaskRunner>()?,
    };
    match work.through().await {
        Ok(()) => Ok(Ran {
            id: call.params().id.clone(),
        }),
        Err(error) => Err(work.ended_by(error).await?),
    }
}

impl Work<'_> {
    async fn through(&self) -> Result<()> {
        let own = self.task.id().to_string();
        loop {
            self.go_on()?;
            let Some(row) = self.row().await? else {
                return Ok(());
            };
            if row.task.as_deref() != Some(own.as_str()) {
                return Ok(());
            }
            match row.state.as_str() {
                INSTALLING => self.install(&row).await?,
                REMOVING => self.remove(&row).await?,
                _ => return Ok(()),
            }
        }
    }

    async fn install(&self, row: &app::Model) -> Result<()> {
        self.tell(&row.step).await?;
        let options = Options::of(row)?;
        let cipher = self.call.require::<dyn SecretCipher>()?;
        let app = described(row, cipher.as_ref())?;
        match row.step.as_str() {
            PREPARE if options.clearing => {
                if self.cleared(row, &options, true).await? {
                    self.advance(Move::Cleared).await?;
                }
                Ok(())
            }
            PREPARE => self.prepare(&app, row, &options).await,
            SETUP => {
                if !row.setup_done {
                    self.applied(row, &options, &app.setup, SETUP_FAILED)
                        .await?;
                    return self.advance(Move::Ready).await;
                }
                self.idle(row).await?;
                self.has_its_data(&app, row, &options).await?;
                self.start().await
            }
            START => match self
                .applied(row, &options, &app.compose, START_FAILED)
                .await
            {
                Ok(()) => {
                    self.healthy(&app, row).await?;
                    self.advance(Move::Publish).await
                }
                Err(error) if error.key() == START_FAILED => {
                    if options.by_hand || may_listen(self.call, row, port_of(row)?).await? {
                        return Err(error);
                    }
                    self.advance(Move::Port).await
                }
                Err(error) => Err(error),
            },
            PUBLISH => self.advance(Move::Finish).await,
            _ => Err(KeelError::conflict(SETUP_UNDONE)),
        }
    }

    async fn start(&self) -> Result<()> {
        match self.advance(Move::Start).await {
            Err(error) if error.key() == PORT_BUSY => self.advance(Move::Port).await,
            answer => answer,
        }
    }

    async fn ended_by(&self, error: KeelError) -> Result<KeelError> {
        let stop = match self.task.stop() {
            None if self.drain.is_quiesced()? => Some(TaskStop::Interrupted),
            stop => stop,
        };
        match stop {
            Some(TaskStop::Interrupted) => Ok(self.task.stopped(TaskStop::Interrupted)),
            Some(TaskStop::Cancelled) => {
                let row = self.row().await?;
                let is_removal = row.is_some_and(|row| row.state == REMOVING);
                let key = if is_removal {
                    REMOVAL_CANCELLED
                } else {
                    CANCELLED
                };
                self.fail(&KeelError::conflict(key)).await?;
                Ok(self.task.stopped(TaskStop::Cancelled))
            }
            None => {
                self.fail(&error).await?;
                Ok(error)
            }
        }
    }

    fn go_on(&self) -> Result<()> {
        if let Some(stop) = self.task.stop() {
            return Err(self.task.stopped(stop));
        }
        if self.drain.is_quiesced()? {
            return Err(self.task.stopped(TaskStop::Interrupted));
        }
        Ok(())
    }

    pub(crate) async fn rest(&self) -> Result<()> {
        sleep(TICK).await;
        self.go_on()
    }

    async fn tell(&self, step: &str) -> Result<()> {
        let place = STEPS.iter().position(|one| *one == step);
        let done = place.unwrap_or_default() as u64;
        self.task
            .progress(done, Some(STEPS.len() as u64), None)
            .await
    }

    async fn row(&self) -> Result<Option<app::Model>> {
        let row = app::Entity::find_by_id(&self.call.params().id);
        Ok(row.one(self.call.db()).await?)
    }

    pub(crate) async fn ask(&self, function: &str, params: Value) -> Result<Value> {
        let options = CallerOptions {
            request_id: Some(self.call.request_id().to_owned()),
            task: Some(self.task.clone()),
        };
        let principal = self.call.principal().clone();
        self.caller.call(principal, function, params, options).await
    }

    pub(crate) fn asked(&self, to: Move) -> Asked {
        Asked {
            id: self.call.params().id.clone(),
            task: self.task.id(),
            to,
            reason: None,
            volume: None,
            image: None,
        }
    }

    pub(crate) async fn take(&self, asked: Asked) -> Result<()> {
        let asked = keel::sdk::serde_json::to_value(asked)?;
        self.ask(ADVANCE, asked).await.map(drop)
    }

    pub(crate) async fn advance(&self, to: Move) -> Result<()> {
        self.take(self.asked(to)).await
    }

    async fn fail(&self, error: &KeelError) -> Result<()> {
        self.take(Asked {
            reason: Some(reason_of(error)),
            ..self.asked(Move::Fail)
        })
        .await
    }

    pub(crate) async fn on_volume(&self, to: Move, volume: Volume) -> Result<()> {
        self.take(Asked {
            volume: Some(volume),
            ..self.asked(to)
        })
        .await
    }

    pub(crate) async fn ended(&self, task: Id) -> Result<bool> {
        while is_alive(self.runner.as_ref(), task).await? {
            self.rest().await?;
        }
        is_done(self.runner.as_ref(), Some(task)).await
    }

    pub(crate) async fn seen<T>(&self, answer: Result<T>, tries: &mut u32) -> Result<Option<T>> {
        match answer {
            Err(error) if error.code() == ErrorCode::Unavailable && *tries < TRIES_TO_SEE => {
                let app = self.call.params().id.as_str();
                tracing::warn!(app, %error, "the server is not seen, the task asks again");
                *tries += 1;
                self.rest().await?;
                Ok(None)
            }
            answer => answer.map(Some),
        }
    }

    pub(crate) async fn volumes(&self) -> Result<Vec<Volume>> {
        let mut tries = 1;
        loop {
            if let Some(seen) = self.seen(volumes(self.call).await, &mut tries).await? {
                return Ok(seen);
            }
        }
    }

    async fn machine(&self) -> Result<Machine> {
        let mut tries = 1;
        loop {
            if let Some(seen) = self.seen(Machine::of(self.call).await, &mut tries).await? {
                return Ok(seen);
            }
        }
    }

    async fn prepare(&self, app: &App, row: &app::Model, options: &Options) -> Result<()> {
        if let Some(own) = options.volumes.iter().find(|own| own.created.is_none()) {
            if !self.ended(own.task).await? {
                return Err(about(VOLUME_UNMADE, &own.name));
            }
            let mut seen = self.volumes().await?.into_iter();
            let made = seen.find(|one| one.is_the_same(&own.name, &one.created));
            let made = made.ok_or_else(|| about(VOLUME_UNMADE, &own.name))?;
            return self.on_volume(Move::Own, made).await;
        }
        let machine = self.machine().await?;
        machine.fits(app.memory)?;
        let mut missing = volumes_of(app, &row.name);
        missing.retain(|name| options.volumes.iter().all(|own| own.name != *name));
        let there = machine.names();
        if let Some(foreign) = missing.iter().find(|name| there.contains(*name)) {
            return Err(about(VOLUME_EXISTS, foreign));
        }
        has_all(options, &machine.volumes)?;
        match missing.into_iter().next() {
            Some(name) => {
                let volume = Volume {
                    name,
                    created: String::new(),
                    is_ours: false,
                };
                self.on_volume(Move::Make, volume).await
            }
            None => self.advance(Move::Setup).await,
        }
    }

    async fn has_its_data(&self, app: &App, row: &app::Model, options: &Options) -> Result<()> {
        if let Some(gone) = unmade(app, &row.name, options) {
            return Err(about(VOLUME_GONE, &gone));
        }
        has_all(options, &self.volumes().await?)
    }

    async fn idle(&self, row: &app::Model) -> Result<()> {
        if let Some(stack) = &row.stack_id {
            self.settled(stack).await?;
        }
        Ok(())
    }

    pub(crate) async fn settled(&self, stack: &str) -> Result<Stack> {
        loop {
            let stack = self.ask(STACK_GET, json!({ "id": stack })).await?;
            let stack: Stack = read(stack)?;
            if stack.operation.is_none() {
                return Ok(stack);
            }
            self.rest().await?;
        }
    }

    async fn applied(
        &self,
        row: &app::Model,
        options: &Options,
        composed: &str,
        failed: &str,
    ) -> Result<()> {
        let stack = row.stack_id.as_deref();
        let stack = stack.ok_or_else(|| KeelError::conflict(NO_STACK))?;
        if let Some(task) = options.ordered
            && self.ended(task).await?
        {
            return Ok(());
        }
        let Some(why) = self.settled(stack).await?.error else {
            return Err(KeelError::conflict(STOPPED));
        };
        let generic = KeelError::conflict(failed).param("why", why);
        Err(match self.not_pulled(composed).await {
            Ok(Some(image)) => KeelError::conflict(IMAGE_UNAVAILABLE).param("image", image),
            Ok(None) => generic,
            Err(error) => {
                tracing::warn!(app = row.id, %error, "whether the images are pulled is not known");
                generic
            }
        })
    }

    async fn not_pulled(&self, composed: &str) -> Result<Option<String>> {
        let wanted =
            images_of(composed).map_err(|error| KeelError::internal(UNKNOWN_APP).source(error))?;
        let seen = images(self.call).await?;
        Ok(wanted.into_iter().find_map(|reference| {
            let (name, digest) = reference.split_once('@')?;
            let is_there = seen.iter().any(|one| one.is_of(digest));
            (!is_there).then(|| name.to_owned())
        }))
    }

    async fn healthy(&self, app: &App, row: &app::Model) -> Result<()> {
        let until = Instant::now() + HEALTH_PATIENCE;
        while working(self.call, app, row).await?.is_none() {
            if Instant::now() >= until {
                return Err(unhealthy(app));
            }
            self.rest().await?;
        }
        Ok(())
    }
}

fn about(key: &str, volume: &str) -> KeelError {
    KeelError::conflict(key).param("volume", volume)
}

fn has_all(options: &Options, seen: &[Volume]) -> Result<()> {
    match options.volumes.iter().find(|own| !own.is_among(seen)) {
        Some(gone) => Err(about(VOLUME_GONE, &gone.name)),
        None => Ok(()),
    }
}
