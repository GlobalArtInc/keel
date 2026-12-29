use std::time::Duration;

use keel::prelude::*;
use keel::sdk::TaskStop;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::system::{Caller, CallerOptions};
use keel::sdk::task::TaskHandle;
use keel::sdk::tokio::time::{Instant, sleep};
use keel::types::ErrorCode;
use keel_containers_core::api::Reason;
use keel_system::tasks::api::Drain;

use crate::MANAGE;
use crate::access::STACK_GET;
use crate::advance::{
    ADVANCE, Asked, Move, PORT_BUSY, SETUP_UNDONE, Stack, Standing, described, port_of, read,
    unhealthy, working,
};
use crate::entity::{INSTALLING, PREPARE, PUBLISH, SETUP, START, app};
use crate::machine::Machine;
use crate::manifest::App;
use crate::place::{is_free, volumes_of};
use crate::shelf::Shelf;
use crate::view::{Pick, no_app};
use crate::words::reason_of;

pub(crate) const RUN: &str = "containers.app.run";
pub(crate) const CLASS: &str = "containers.app";
const VOLUME_EXISTS: &str = "containers.app.error.volume";
const SETUP_FAILED: &str = "containers.app.error.setup";
const START_FAILED: &str = "containers.app.error.start";
const NO_STACK: &str = "containers.app.error.no_stack";
const STOPPED: &str = "containers.app.error.stopped";
const CANCELLED: &str = "containers.app.error.cancelled";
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

struct Work<'a> {
    call: &'a Call<Pick>,
    task: &'a TaskHandle,
    caller: Arc<dyn Caller>,
    drain: Arc<Drain>,
}

pub(crate) fn run(shelf: &Arc<Shelf>) -> FunctionDef {
    let shelf = Arc::clone(shelf);
    function::<Pick, Ran>(RUN)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(move |call: Call<Pick>| {
            let shelf = Arc::clone(&shelf);
            async move { install(&call, &shelf).await }
        })
}

async fn install(call: &Call<Pick>, shelf: &Shelf) -> Result<Ran> {
    let work = Work {
        call,
        task: call.task().ok_or_else(|| KeelError::internal(NOT_A_TASK))?,
        caller: call.require::<dyn Caller>()?,
        drain: call.require::<Drain>()?,
    };
    match work.through(shelf).await {
        Ok(()) => Ok(Ran {
            id: call.params().id.clone(),
        }),
        Err(error) => Err(work.ended_by(error).await?),
    }
}

impl Work<'_> {
    async fn through(&self, shelf: &Shelf) -> Result<()> {
        loop {
            self.go_on()?;
            let row = self.row().await?;
            if row.state != INSTALLING {
                return Ok(());
            }
            self.tell(&row.step).await?;
            let app = described(shelf, &row)?;
            match row.step.as_str() {
                PREPARE => {
                    self.nothing_is_left(app, &row).await?;
                    self.advance(Move::Setup, None).await?;
                }
                SETUP => {
                    if !row.setup_done {
                        self.applied(&row, &app.setup, SETUP_FAILED).await?;
                    }
                    self.start().await?;
                }
                START => match self.applied(&row, &app.compose, START_FAILED).await {
                    Ok(()) => {
                        self.healthy(app, &row).await?;
                        self.advance(Move::Publish, None).await?;
                    }
                    Err(error) if error.key() == START_FAILED && !is_free(port_of(&row)?) => {
                        self.advance(Move::Port, None).await?;
                    }
                    Err(error) => return Err(error),
                },
                PUBLISH => self.advance(Move::Finish, None).await?,
                _ => return Err(KeelError::conflict(SETUP_UNDONE)),
            }
        }
    }

    async fn start(&self) -> Result<()> {
        match self.advance(Move::Start, None).await {
            Err(error) if error.key() == PORT_BUSY => self.advance(Move::Port, None).await,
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
                let reason = reason_of(&KeelError::conflict(CANCELLED));
                self.advance(Move::Fail, Some(reason)).await?;
                Ok(self.task.stopped(TaskStop::Cancelled))
            }
            None => {
                self.advance(Move::Fail, Some(reason_of(&error))).await?;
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

    async fn rest(&self) -> Result<()> {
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

    async fn row(&self) -> Result<app::Model> {
        app::Entity::find_by_id(&self.call.params().id)
            .one(self.call.db())
            .await?
            .ok_or_else(no_app)
    }

    async fn ask(&self, function: &str, params: Value) -> Result<Value> {
        let options = CallerOptions {
            request_id: Some(self.call.request_id().to_owned()),
            task: Some(self.task.clone()),
        };
        let principal = self.call.principal().clone();
        self.caller.call(principal, function, params, options).await
    }

    async fn advance(&self, to: Move, reason: Option<Reason>) -> Result<()> {
        let asked = Asked {
            id: self.call.params().id.clone(),
            to,
            reason,
        };
        let asked = keel::sdk::serde_json::to_value(asked)?;
        self.ask(ADVANCE, asked).await.map(drop)
    }

    async fn nothing_is_left(&self, app: &App, row: &app::Model) -> Result<()> {
        let mut tries = 1;
        let machine = loop {
            match Machine::of(self.call).await {
                Err(error) if error.code() == ErrorCode::Unavailable && tries < TRIES_TO_SEE => {
                    tracing::warn!(app = row.id, %error, "the server is not seen, the installation asks again");
                    tries += 1;
                    self.rest().await?;
                }
                answer => break answer?,
            }
        };
        machine.fits(app.memory)?;
        let mut volumes = volumes_of(app, &row.name).into_iter();
        match volumes.find(|volume| machine.volumes.contains(volume)) {
            Some(volume) => Err(KeelError::conflict(VOLUME_EXISTS).param("volume", volume)),
            None => Ok(()),
        }
    }

    async fn applied(&self, row: &app::Model, text: &str, failed: &str) -> Result<()> {
        let stack = row
            .stack_id
            .as_deref()
            .ok_or_else(|| KeelError::conflict(NO_STACK))?;
        loop {
            let answer = self.ask(STACK_GET, json!({ "id": stack })).await?;
            match read::<Stack>(answer)?.standing(text) {
                Standing::Applied => return Ok(()),
                Standing::Underway => self.rest().await?,
                Standing::Failed(Some(why)) => {
                    return Err(KeelError::conflict(failed).param("why", why));
                }
                Standing::Failed(None) => return Err(KeelError::conflict(STOPPED)),
            }
        }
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
