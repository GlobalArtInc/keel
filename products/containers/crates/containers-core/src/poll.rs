use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::TaskHandle;
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, TaskRunner, Texts};
use keel::sdk::tokio::sync::Mutex;
use keel::sdk::tokio::time::sleep;
use keel_containers_servers::api::{Server, Servers};
use keel_host::api::HostExecutor;
use keel_system::cron::api::{
    CronJob, ERROR_NOT_LEADER, ERROR_RUNNING, JobRun, JobRunExt, Scheduler,
};

use crate::operation;
use crate::reach::Reach;
use crate::read::{self, Former};
use crate::store::{self, Changed};

pub(crate) const PRODUCT: &str = "containers";
const JOB: &str = "containers.container.poll";
pub(crate) const POLLED: &str = "containers.container.polled";
const EVERY_MINUTE: &str = "* * * * *";
const LEADER_PAUSE: Duration = Duration::from_millis(250);
pub(crate) const NOT_STARTED: &str = "containers.container.error.not_started";

#[derive(Default)]
pub(crate) struct Poller {
    attached: OnceLock<Attached>,
    former: Mutex<Former>,
}

struct Attached {
    host: Arc<dyn HostExecutor>,
    servers: Arc<dyn Servers>,
    clock: Arc<dyn Clock>,
    components: Arc<dyn Components>,
    runner: Arc<dyn TaskRunner>,
    texts: Arc<dyn Texts>,
}

pub(crate) struct Voice {
    pub(crate) principal: Principal,
    pub(crate) request_id: String,
    pub(crate) caller: Arc<dyn Caller>,
    pub(crate) task: Option<TaskHandle>,
}

impl Poller {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let attached = Attached {
            host: ctx.require::<dyn HostExecutor>()?,
            servers: ctx.require::<dyn Servers>()?,
            clock: ctx.require::<dyn Clock>()?,
            components: ctx.require::<dyn Components>()?,
            runner: ctx.require::<dyn TaskRunner>()?,
            texts: ctx.require::<dyn Texts>()?,
        };
        if self.attached.set(attached).is_err() {
            tracing::warn!("the poll of containers was attached twice; the first one stands");
        }
        Ok(())
    }

    pub(crate) fn job(self: Arc<Self>) -> CronJob {
        CronJob::new(JOB, EVERY_MINUTE, move |run| {
            let poller = Arc::clone(&self);
            async move { poller.run(run).await }
        })
    }

    async fn run(&self, run: JobRun) -> Result<()> {
        let attached = self.attached()?;
        operation::forget_values(&run.db(), attached.clock.now()).await?;
        if !attached.components.shown(JOB) {
            return Ok(());
        }
        operation::close_orphaned(&run, attached.runner.as_ref()).await?;
        let Ok(mut former) = self.former.try_lock() else {
            return Ok(());
        };
        let db = run.db();
        let Some(server) = attached.servers.local(&db).await? else {
            return Ok(());
        };
        let reach = Reach::of_installation(&attached.host, &server, &run.request_id())?;
        let changed = attached.visit(&db, &server, &reach, &mut former).await?;
        if changed.any() {
            run.invoke(POLLED, serde_json::to_value(changed)?).await?;
        }
        Ok(())
    }

    pub(crate) async fn refresh(&self, db: &Db, server: &Server, voice: &Voice) -> Result<()> {
        let attached = self.attached()?;
        let mut former = self.former.lock().await;
        let reach = Reach::of_installation(&attached.host, server, &voice.request_id)?;
        let changed = attached.visit(db, server, &reach, &mut former).await?;
        if changed.any() {
            voice.tell(POLLED, serde_json::to_value(changed)?).await?;
        }
        Ok(())
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))
    }
}

impl Attached {
    async fn visit(
        &self,
        db: &Db,
        server: &Server,
        reach: &Reach,
        former: &mut Former,
    ) -> Result<Changed> {
        let outcome = read::read(&reach.host(), former, self.texts.as_ref()).await;
        if let Err(fault) = &outcome {
            tracing::warn!(
                server = server.name,
                key = fault.key,
                "the containers of a server were not read; the former rows stay"
            );
        }
        store::write(
            db,
            self.servers.as_ref(),
            &server.id,
            outcome,
            self.clock.now(),
        )
        .await
    }
}

impl Voice {
    pub(crate) async fn tell(&self, function: &str, params: Value) -> Result<Value> {
        self.caller
            .call(
                self.principal.clone(),
                function,
                params,
                CallerOptions {
                    request_id: Some(self.request_id.clone()),
                    task: self.task.clone(),
                },
            )
            .await
    }
}

pub(crate) async fn first(scheduler: Arc<Scheduler>) {
    loop {
        match scheduler.run_now(JOB).await {
            Ok(_) => return,
            Err(error) if error.key() == ERROR_NOT_LEADER => sleep(LEADER_PAUSE).await,
            Err(error) if error.key() == ERROR_RUNNING => return,
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "the first poll of containers did not start; the next one comes within a minute"
                );
                return;
            }
        }
    }
}

pub(crate) fn polled() -> FunctionDef {
    function::<Changed, Changed>(POLLED)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Changed>| async move {
            let changed = *call.params();
            for (kind, is_changed) in [
                ("containers.server.polled", changed.server),
                ("containers.container.polled", changed.container),
                ("containers.image.polled", changed.image),
                ("containers.volume.polled", changed.volume),
                ("containers.network.polled", changed.network),
            ] {
                if is_changed {
                    call.emit(kind, &json!({}))?;
                }
            }
            Ok(changed)
        })
}
