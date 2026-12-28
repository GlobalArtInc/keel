use std::path::PathBuf;
use std::time::Duration;

use futures::future::join_all;
use keel_sdk::prelude::*;
use keel_sdk::runtime::TASKS_UNAVAILABLE_KEY;
use keel_sdk::system::{Installation, TaskRunner, TaskSink, TaskSpec, Texts, call_with};
use keel_sdk::task::CANCELLED_KEY;
use keel_sdk::types::{CallError, ErrorCode, TaskState, TaskTitle};
use keel_sdk::{
    Phrase, ProgramOffer, ProgramPresence, ProgramRefusal, ProgramSetup, SetupWords, TaskHandle,
    TaskStop, WindowWords,
};
use keel_types::Scope;
use tokio::time::{sleep, timeout};

use super::lifecycle;
use super::products::{ProductChange, ProductPick, ProductState, carried, restart_spec, stored};
use crate::components::{ComponentState, ComponentsError, Switches};
use crate::dispatcher::{Dispatcher, Unit};
use crate::product_setup::{self, Attempt, Attempts, Step, Steps};
use crate::products;

pub(super) const SETUP: &str = "keel.product.setup";
pub(super) const ENABLE_PREVIEW: &str = "keel.product.enable_preview";
pub(super) const DISABLE_PREVIEW: &str = "keel.product.disable_preview";
const CHANGED: &str = "keel.product.changed";
pub(super) const CLASS: &str = "product";
const PROGRESS_ENABLE: &str = "keel.product.setup.progress";
const ERROR_DENIED: &str = "keel.product.error.denied";
const ERROR_INLINE: &str = "keel.product.error.inline";
pub(super) const ERROR_INSTALLING: &str = "keel.product.error.installing";
const ERROR_LACKING: &str = "keel.product.error.lacking";
const ERROR_NOT_ALLOWED: &str = "keel.product.error.not_allowed";
const ERROR_NOT_READY: &str = "keel.product.error.not_ready";
const ERROR_NOT_READY_UNNAMED: &str = "keel.product.error.not_ready_unnamed";
pub(super) const ERROR_REFUSED: &str = "keel.product.error.refused";
const ERROR_SILENT: &str = "keel.product.error.silent";
pub(super) const ERROR_WITHDRAWN: &str = "keel.product.error.withdrawn";
pub(super) const RESTARTS: &str = "keel.product.setup.restarts";
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(18);
const PRESENCE_TIMEOUT: Duration = Duration::from_secs(3);
const PATIENCE: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_secs(2);
const MEGABYTE: f64 = 1_000_000.0;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Mark {
    done: Vec<String>,
    job: Option<Job>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Job {
    program: String,
    id: String,
    #[serde(default)]
    state: Option<Value>,
}

pub(super) enum Fate {
    Live(Id),
    Failed(Id, Option<CallError>),
    Cancelled(Id),
    Over,
}

pub(super) enum Claim {
    Ours,
    Recorded,
}

pub(super) struct Words<'a> {
    pub(super) texts: &'a dyn Texts,
    pub(super) lang: &'a str,
    pub(super) manifest: &'static ProductManifest,
}

impl Words<'_> {
    fn find(&self, key: &str, params: &Value) -> Option<String> {
        self.texts
            .text(self.lang, key, params)
            .or_else(|| products::phrase(self.manifest, self.lang, key, params))
    }

    pub(super) fn say(&self, key: &str, params: Value) -> String {
        self.find(key, &params).unwrap_or_else(|| key.to_owned())
    }

    pub(super) fn phrase(&self, phrase: &Phrase) -> String {
        let params = Value::Object(phrase.params().clone());
        let single = params["count"] == json!(1);
        single
            .then(|| self.find(&format!("{}_one", phrase.key()), &params))
            .flatten()
            .unwrap_or_else(|| self.say(phrase.key(), params))
    }

    pub(super) fn name(&self) -> String {
        products::brand(self.manifest, self.lang)
    }

    pub(super) fn named(&self, key: &str) -> String {
        self.say(key, json!({ "name": self.name() }))
    }

    pub(super) fn reason(&self, error: &CallError) -> String {
        self.say(&error.key, Value::Object(error.params.clone()))
    }
}

pub(super) fn enable_preview() -> FunctionDef {
    function::<ProductPick, ConfirmPreview>(ENABLE_PREVIEW)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<ProductPick>| async move {
            let manifest = carried(&call, &call.params().id)?;
            let texts = call.require::<dyn Texts>()?;
            let words = Words {
                texts: texts.as_ref(),
                lang: &call.principal().lang,
                manifest,
            };
            let Some(setup) = &manifest.setup else {
                return Ok(plain(&words, "keel.product.confirm.enable"));
            };
            let needed = needed(&call, manifest, setup).await?;
            let offers = offered(&call_with(&call, ()), &needed).await;
            let told = (setup.tell)(&offers);
            let enabled = products::enabled(call.db())
                .await
                .map_err(stored)?
                .contains_key(manifest.id);
            let title = if enabled {
                "keel.product.setup.finish_title"
            } else {
                "keel.product.setup.on_title"
            };
            if let Some(refusal) = refused(&words, &told, &offers) {
                return Ok(closed(&words, title, &told, &refusal));
            }
            let first = told.installs.as_ref().map(|what| {
                installs(
                    |key, params| words.say(key, params),
                    &words.phrase(what),
                    &offers,
                )
            });
            let restarts = restarts(&call, manifest, &needed)?;
            Ok(window(&words, title, first, &told.on, restarts))
        })
}

pub(super) fn disable_preview() -> FunctionDef {
    function::<ProductPick, ConfirmPreview>(DISABLE_PREVIEW)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<ProductPick>| async move {
            let manifest = carried(&call, &call.params().id)?;
            let texts = call.require::<dyn Texts>()?;
            let words = Words {
                texts: texts.as_ref(),
                lang: &call.principal().lang,
                manifest,
            };
            let Some(setup) = &manifest.setup else {
                return Ok(plain(&words, "keel.product.confirm.disable"));
            };
            let offers = offered(&call_with(&call, ()), setup.programs).await;
            let told = (setup.tell)(&offers);
            let restarts = loaded(&call, manifest.id)?;
            Ok(window(
                &words,
                "keel.product.setup.off_title",
                None,
                &told.off,
                restarts,
            ))
        })
}

fn plain(words: &Words<'_>, key: &str) -> ConfirmPreview {
    ConfirmPreview {
        text: Some(words.say(key, json!({ "id": words.manifest.id }))),
        ..ConfirmPreview::default()
    }
}

fn window(
    words: &Words<'_>,
    title: &str,
    first: Option<String>,
    told: &WindowWords,
    restarts: bool,
) -> ConfirmPreview {
    let last = restarts.then(|| words.say(RESTARTS, Value::Null));
    ConfirmPreview {
        title: Some(words.named(title)),
        banner: told.banner.as_ref().map(|banner| words.phrase(banner)),
        text: paragraph(words, &told.text),
        items: first
            .into_iter()
            .chain(told.items.iter().map(|item| words.phrase(item)))
            .chain(last)
            .collect(),
        ..ConfirmPreview::default()
    }
}

fn closed(
    words: &Words<'_>,
    title: &str,
    told: &SetupWords,
    refusal: &KeelError,
) -> ConfirmPreview {
    let (banner, text) = match &told.refusal {
        Some(phrase) => (words.phrase(phrase), paragraph(words, &told.on.text)),
        None => (words.reason(&refusal.to_call_error()), None),
    };
    ConfirmPreview {
        title: Some(words.named(title)),
        banner: Some(banner),
        banner_status: Some(NoteTone::Warning),
        text,
        refused: true,
        ..ConfirmPreview::default()
    }
}

fn paragraph(words: &Words<'_>, parts: &[Phrase]) -> Option<String> {
    let said: Vec<String> = parts.iter().map(|part| words.phrase(part)).collect();
    (!said.is_empty()).then(|| said.join(" "))
}

pub(super) fn installs(
    say: impl Fn(&str, Value) -> String,
    what: &str,
    offers: &[ProgramOffer],
) -> String {
    let sum = |part: fn(&ProgramOffer) -> Option<u64>| offers.iter().map(part).sum::<Option<u64>>();
    match (sum(|offer| offer.download), sum(|offer| offer.disk)) {
        (Some(download), Some(disk)) if disk > 0 => say(
            "keel.product.setup.installs_size",
            json!({ "what": what, "download": megabytes(download), "disk": megabytes(disk) }),
        ),
        _ => say("keel.product.setup.installs", json!({ "what": what })),
    }
}

fn megabytes(bytes: u64) -> String {
    let value = bytes as f64 / MEGABYTE;
    if value >= 10.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

fn refused(words: &Words<'_>, told: &SetupWords, offers: &[ProgramOffer]) -> Option<KeelError> {
    let reason = match &told.refusal {
        Some(phrase) => words.phrase(phrase),
        None => offers
            .iter()
            .filter(|offer| offer.state != ProgramPresence::Installed)
            .find_map(|offer| objection(|key, params| words.find(key, params), offer))?,
    };
    let refusal = KeelError::conflict(ERROR_REFUSED)
        .param("name", words.name())
        .param("reason", reason);
    Some(refusal)
}

pub(super) fn objection(
    find: impl Fn(&str, &Value) -> Option<String>,
    offer: &ProgramOffer,
) -> Option<String> {
    let say = |key: &str, params: Value| find(key, &params).unwrap_or_else(|| key.to_owned());
    if let Some(ProgramRefusal { key, detail }) = &offer.refusal {
        let Some(detail) = detail.as_deref().filter(|detail| !detail.is_empty()) else {
            return Some(say(ERROR_NOT_READY_UNNAMED, json!({ "key": key })));
        };
        let params = json!({ "detail": detail });
        let known = find(key, &params);
        return Some(known.unwrap_or_else(|| say(ERROR_NOT_READY, params)));
    }
    if offer.allowed {
        return None;
    }
    Some(match &offer.missing {
        Some(policy) if !policy.remove.is_empty() => say(
            ERROR_DENIED,
            json!({ "key": policy.key, "remove": policy.remove.join(", ") }),
        ),
        Some(policy) if !policy.add.is_empty() => say(
            ERROR_LACKING,
            json!({ "key": policy.key, "add": policy.add.join(", ") }),
        ),
        _ => say(ERROR_NOT_ALLOWED, Value::Null),
    })
}

pub(super) async fn offered(call: &Call<()>, wanted: &[&'static str]) -> Vec<ProgramOffer> {
    let asked = async {
        let programs = call.require::<dyn ProgramSetup>()?;
        let asked = wanted.iter().map(|program| programs.preview(call, program));
        join_all(asked)
            .await
            .into_iter()
            .collect::<Result<Vec<_>>>()
    };
    let answered = timeout(PREVIEW_TIMEOUT, asked)
        .await
        .unwrap_or_else(|_| Err(KeelError::unavailable(ERROR_SILENT)));
    answered.unwrap_or_else(|error| {
        tracing::warn!(
            programs = ?wanted,
            error = %error,
            "a window goes without what its programs say"
        );
        Vec::new()
    })
}

pub(super) async fn lacking(call: &Call<()>, wanted: &[&'static str]) -> Option<Vec<&'static str>> {
    let asked = async {
        let programs = call.require::<dyn ProgramSetup>()?;
        let asked = wanted
            .iter()
            .map(|program| programs.presence(call, program));
        join_all(asked)
            .await
            .into_iter()
            .collect::<Result<Vec<_>>>()
    };
    let answered = timeout(PRESENCE_TIMEOUT, asked)
        .await
        .unwrap_or_else(|_| Err(KeelError::unavailable(ERROR_SILENT)));
    match answered {
        Ok(states) => Some(
            wanted
                .iter()
                .zip(states)
                .filter(|(_, state)| {
                    matches!(state, ProgramPresence::Absent | ProgramPresence::Partial)
                })
                .map(|(program, _)| *program)
                .collect(),
        ),
        Err(error) => {
            tracing::warn!(
                programs = ?wanted,
                error = %error,
                "it is not known whether the programs are installed"
            );
            None
        }
    }
}

pub(super) async fn fate<P>(call: &Call<P>, attempts: &Attempts, id: &str) -> Result<Fate> {
    let Some(attempt) = attempts.get(id) else {
        return Ok(Fate::Over);
    };
    match &attempt.error {
        Some(error) if error.key == CANCELLED_KEY => return Ok(Fate::Cancelled(attempt.task)),
        Some(error) => return Ok(Fate::Failed(attempt.task, Some(error.clone()))),
        None => {}
    }
    let Ok(runner) = call.require::<dyn TaskRunner>() else {
        return Ok(Fate::Over);
    };
    match runner.state(attempt.task).await {
        Ok(TaskState::Queued | TaskState::Running | TaskState::Interrupted) => {
            Ok(Fate::Live(attempt.task))
        }
        Ok(TaskState::Failed) => Ok(Fate::Failed(attempt.task, None)),
        Ok(TaskState::Cancelled) => Ok(Fate::Cancelled(attempt.task)),
        Ok(TaskState::Done) => Ok(Fate::Over),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(Fate::Over),
        Err(error) => Err(error),
    }
}

pub(super) fn installing(manifest: &ProductManifest, lang: &str, task: Id) -> KeelError {
    KeelError::conflict(ERROR_INSTALLING)
        .param("name", products::brand(manifest, lang))
        .param("task", task.to_string())
}

pub(super) async fn begin<P>(
    call: &Call<P>,
    attempts: &mut Attempts,
    manifest: &ProductManifest,
    enabled: bool,
) -> Result<Id> {
    let title = if enabled {
        "keel.product.setup.finish_title"
    } else {
        "keel.product.setup.on_title"
    };
    let order = Order {
        function: SETUP,
        params: json!({ "id": manifest.id }),
        title: TaskTitle::new(title)?
            .with("name", products::brand(manifest, &call.principal().lang))?,
        keys: vec![manifest.id.to_owned()],
        pressed: Vec::new(),
    };
    order.queue(call, attempts).await
}

pub(super) struct Order {
    pub(super) function: &'static str,
    pub(super) params: Value,
    pub(super) title: TaskTitle,
    pub(super) keys: Vec<String>,
    pub(super) pressed: Vec<String>,
}

impl Order {
    pub(super) async fn queue<P>(self, call: &Call<P>, attempts: &mut Attempts) -> Result<Id> {
        let runner = call
            .require::<dyn TaskRunner>()
            .map_err(|_| KeelError::unavailable(TASKS_UNAVAILABLE_KEY))?;
        let tx = call.tx()?;
        let mut principal = call.principal().clone();
        principal.scope = Scope::Functions(vec![self.function.to_owned()]);
        let task = runner
            .enqueue(
                tx,
                TaskSpec {
                    function: self.function.to_owned(),
                    params: self.params,
                    principal,
                    class: CLASS.to_owned(),
                    sequence: Vec::new(),
                    resumable: true,
                    request_id: Some(call.request_id().to_owned()),
                },
            )
            .await?;
        runner.title(tx, task, self.title).await?;
        let attempt = Attempt {
            task,
            at: call.require::<dyn Clock>()?.now(),
            by: call.principal().login.clone(),
            pressed: self.pressed,
            error: None,
        };
        attempts.extend(self.keys.into_iter().map(|key| (key, attempt.clone())));
        product_setup::write(tx, attempts).await.map_err(stored)?;
        call.after_commit(move |_| async move { runner.wake(task).await });
        Ok(task)
    }
}

pub(super) fn setup() -> FunctionDef {
    function::<ProductPick, ProductChange>(SETUP)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(|call: Call<ProductPick>| async move {
            let task = call
                .task()
                .ok_or_else(|| KeelError::internal(ERROR_INLINE))?;
            let news = News {
                dispatcher: lifecycle::dispatcher(&call, SETUP)?,
                principal: call.principal().clone(),
                request_id: call.request_id().to_owned(),
                event: CHANGED,
                about: json!({ "id": call.params().id }),
                keys: vec![call.params().id.clone()],
            };
            let steps = call.require::<Steps>()?;
            let outcome = run(&call, task, &news, &steps).await;
            news.close(task, &steps, outcome).await
        })
}

async fn run(
    call: &Call<ProductPick>,
    task: &TaskHandle,
    news: &News,
    steps: &Arc<Steps>,
) -> Result<ProductChange> {
    let id = &call.params().id;
    let manifest = carried(call, id)?;
    let done = |changed: bool, restart: bool| ProductChange {
        changed,
        restart,
        ..ProductChange::of(id, ProductState::Enabled)
    };
    let attempts = product_setup::attempts(call.db()).await.map_err(stored)?;
    let enabled = products::enabled(call.db()).await.map_err(stored)?;
    if let Claim::Recorded = claim(&attempts, enabled.contains_key(id), id, task.id())? {
        return Ok(done(false, !loaded(call, id)?));
    }
    let mut programs = Vec::new();
    if let Some(setup) = &manifest.setup {
        programs = needed(call, manifest, setup).await?;
        let texts = call.require::<dyn Texts>()?;
        let words = Words {
            texts: texts.as_ref(),
            lang: &call.principal().lang,
            manifest,
        };
        let refusal = |offers: &[ProgramOffer]| refused(&words, &(setup.tell)(offers), offers);
        let recipe = Recipe {
            asking: call_with(call, ()),
            programs: call.require::<dyn ProgramSetup>()?,
            wanted: setup.programs,
            needed: &programs,
            task,
            news,
            steps,
        };
        recipe.install(refusal).await?;
    }
    let restart = restarts(call, manifest, &programs)?;
    let last = last_step(task, steps, PROGRESS_ENABLE).await?;
    let changed = record(news, id, task.id(), restart).await?;
    if let Err(error) = task.progress(last, Some(last), Some(PROGRESS_ENABLE)).await {
        tracing::warn!(product = id, error = %error, "the last step of a product is not reported");
    }
    Ok(done(changed, restart))
}

pub(super) async fn last_step(task: &TaskHandle, steps: &Steps, message: &str) -> Result<u64> {
    if let Some(stop) = task.stop() {
        return Err(task.stopped(stop));
    }
    let last = match steps.of(task.id()) {
        Some(Step { total, .. }) => total,
        None => 1,
    };
    task.progress(last - 1, Some(last), Some(message)).await?;
    Ok(last)
}

fn claim(attempts: &Attempts, enabled: bool, id: &str, task: Id) -> Result<Claim> {
    match attempts.get(id) {
        Some(attempt) if attempt.task == task => Ok(Claim::Ours),
        _ if enabled => Ok(Claim::Recorded),
        _ => Err(KeelError::conflict(ERROR_WITHDRAWN).param("id", id)),
    }
}

pub(super) struct Recipe<'a> {
    pub(super) asking: Call<()>,
    pub(super) programs: Arc<dyn ProgramSetup>,
    pub(super) wanted: &'a [&'static str],
    pub(super) needed: &'a [&'static str],
    pub(super) task: &'a TaskHandle,
    pub(super) news: &'a News,
    pub(super) steps: &'a Arc<Steps>,
}

impl Recipe<'_> {
    pub(super) async fn install(
        &self,
        refused: impl Fn(&[ProgramOffer]) -> Option<KeelError> + Send,
    ) -> Result<()> {
        let task = self.task;
        let mut mark: Mark = task.resume_from()?.unwrap_or_default();
        if let Some(job) = mark.job.take() {
            match self.follow(&job, &mark.done).await {
                Ok(()) => {
                    mark.done.push(job.program);
                    task.checkpoint(&mark).await?;
                }
                Err(error) if error.code() == ErrorCode::NotFound => {
                    task.log(&format!(
                        "the job {} of {} is not known any more, so its steps are checked again",
                        job.id, job.program
                    ))
                    .await?;
                }
                Err(error) => return Err(error),
            }
        }
        let mut offers = Vec::new();
        for program in self.wanted {
            if mark.done.iter().any(|done| done == program) {
                continue;
            }
            if !self.needed.contains(program) {
                task.log(&format!(
                    "{program} is left as it is, for its component is turned off"
                ))
                .await?;
                continue;
            }
            offers.push(self.preview(program).await?);
        }
        if offers.is_empty() {
            return Ok(());
        }
        if let Some(refusal) = refused(&offers) {
            return Err(refusal);
        }
        for offer in offers {
            if offer.state == ProgramPresence::Installed {
                task.log(&format!("{} is installed already", offer.program))
                    .await?;
                continue;
            }
            if let Some(stop) = task.stop() {
                return Err(task.stopped(stop));
            }
            let id = self.programs.start(&self.asking, &offer.program).await?;
            let job = Job {
                program: offer.program,
                id,
                state: None,
            };
            mark.job = Some(job.clone());
            task.checkpoint(&mark).await?;
            self.follow(&job, &mark.done).await?;
            mark.job = None;
            mark.done.push(job.program);
            task.checkpoint(&mark).await?;
        }
        Ok(())
    }

    async fn preview(&self, program: &str) -> Result<ProgramOffer> {
        let mut waited = Duration::ZERO;
        loop {
            if let Some(stop) = self.task.stop() {
                return Err(self.task.stopped(stop));
            }
            match self.programs.preview(&self.asking, program).await {
                Err(error) if error.code() == ErrorCode::Unavailable && waited < PATIENCE => {
                    tracing::warn!(program, error = %error, "the host does not answer yet; it is asked again");
                    sleep(PAUSE).await;
                    waited += PAUSE;
                }
                outcome => return outcome,
            }
        }
    }

    async fn follow(&self, job: &Job, done: &[String]) -> Result<()> {
        let programs = self.wanted;
        let nth = programs
            .iter()
            .take_while(|program| **program != job.program)
            .count();
        let stage = Stage {
            task: self.task.sink(),
            news: self.news.clone(),
            steps: self.steps.clone(),
            nth: nth as u64,
            count: programs.len() as u64,
            done: done.to_vec(),
            job: job.clone(),
        };
        self.programs
            .follow(&self.asking, &TaskHandle::new(Arc::new(stage)), &job.id)
            .await
    }
}

pub(super) fn loaded<P>(call: &Call<P>, id: &str) -> Result<bool> {
    let installation = call.require::<Installation>()?;
    Ok(installation.products.iter().any(|known| known.id == id))
}

pub(super) async fn needed<P>(
    call: &Call<P>,
    manifest: &ProductManifest,
    setup: &ProductSetup,
) -> Result<Vec<&'static str>> {
    let switches = if loaded(call, manifest.id)? {
        call.require::<Switches>()?
    } else {
        Arc::new(declared(manifest)?)
    };
    let states = switches
        .states(call.db())
        .await
        .map_err(|error| match error {
            ComponentsError::Database(error) => KeelError::from(error),
            error => KeelError::internal("keel.component.error.unreadable")
                .param("reason", error.to_string()),
        })?;
    let is_needed = |program: &&'static str| {
        let mut owners = switches
            .definitions()
            .iter()
            .filter(|def| def.to_install().contains(program))
            .peekable();
        owners.peek().is_none()
            || owners.any(|def| states.get(def.id()) == Some(&ComponentState::On))
    };
    Ok(setup.programs.iter().copied().filter(is_needed).collect())
}

fn declared(manifest: &ProductManifest) -> Result<Switches> {
    let mut defs = Vec::new();
    for module in manifest.modules {
        let mut registrar = Registrar::new(module.id);
        (module.init)(&mut registrar)?;
        let registered = registrar.into_registrations().map_err(|errors| {
            tracing::error!(
                product = manifest.id,
                module = module.id,
                errors = ?errors,
                "the components of a product that is off cannot be read"
            );
            KeelError::internal("keel.error.internal")
        })?;
        defs.extend(registered.contributions.of::<ComponentDef>().cloned());
    }
    Ok(Switches::new(defs.iter()))
}

fn restarts<P>(call: &Call<P>, manifest: &ProductManifest, needed: &[&str]) -> Result<bool> {
    if !loaded(call, manifest.id)? {
        return Ok(true);
    }
    let switches = call.require::<Switches>()?;
    let waits = |def: &ComponentDef| {
        def.to_install().iter().any(|id| needed.contains(id)) && def.needs_restart()
    };
    Ok(switches.definitions().iter().any(waits))
}

#[derive(Clone)]
pub(super) struct News {
    pub(super) dispatcher: Dispatcher,
    pub(super) principal: Principal,
    pub(super) request_id: String,
    pub(super) event: &'static str,
    pub(super) about: Value,
    pub(super) keys: Vec<String>,
}

impl News {
    pub(super) fn unit(&self) -> Unit<'_> {
        Unit {
            module: "keel",
            principal: &self.principal,
            request_id: &self.request_id,
            task: None,
        }
    }

    pub(super) async fn close<T>(
        &self,
        task: &TaskHandle,
        steps: &Steps,
        outcome: Result<T>,
    ) -> Result<T> {
        steps.finish(task.id());
        if let Err(error) = &outcome
            && task.stop() != Some(TaskStop::Interrupted)
        {
            self.ended(task.id(), error).await;
        }
        outcome
    }

    pub(super) async fn moved(&self) {
        let told = self
            .dispatcher
            .unit(self.unit(), (), |call: Call<()>| async move {
                call.emit(self.event, &self.about)
            })
            .await;
        if let Err(error) = told {
            tracing::warn!(about = %self.about, error = %error, "a step of an installation is not announced");
        }
    }

    async fn ended(&self, task: Id, reason: &KeelError) {
        let kept = self
            .dispatcher
            .unit(self.unit(), (), |call: Call<()>| async move {
                let tx = call.tx()?;
                let mut attempts = product_setup::locked(tx).await.map_err(stored)?;
                let mut ours = 0;
                for key in &self.keys {
                    if let Some(attempt) = attempts.get_mut(key)
                        && attempt.task == task
                    {
                        attempt.error = Some(reason.to_call_error());
                        ours += 1;
                    }
                }
                if ours > 0 {
                    product_setup::write(tx, &attempts).await.map_err(stored)?;
                }
                call.emit(self.event, &self.about)
            })
            .await;
        if let Err(error) = kept {
            tracing::error!(
                about = %self.about,
                reason = %reason,
                error = %error,
                "the reason it was not turned on is not kept"
            );
        }
    }
}

async fn record(news: &News, id: &str, task: Id, restart: bool) -> Result<bool> {
    let mut changed = false;
    let outcome = &mut changed;
    news.dispatcher
        .unit(news.unit(), (), |call: Call<()>| async move {
            let tx = call.tx()?;
            let mut attempts = product_setup::locked(tx).await.map_err(stored)?;
            let enabled = products::enabled(tx).await.map_err(stored)?;
            if let Claim::Recorded = claim(&attempts, enabled.contains_key(id), id, task)? {
                return Ok(());
            }
            let now = call.require::<dyn Clock>()?.now();
            attempts.remove(id);
            product_setup::write(tx, &attempts).await.map_err(stored)?;
            *outcome = products::enable(tx, id, &news.principal.login, now)
                .await
                .map_err(stored)?;
            if restart {
                restart_after(&call, &format!("product enable {id}")).await?;
            }
            call.emit(CHANGED, &json!({ "id": id }))
        })
        .await?;
    tracing::info!(
        product = id,
        by = news.principal.login,
        changed,
        "the programs of the product are installed and the product is on"
    );
    Ok(changed)
}

pub(super) async fn restart_after(call: &Call<()>, reason: &str) -> Result<()> {
    let runner = call.require::<dyn TaskRunner>()?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![super::RESTART.to_owned()]);
    let now = call.require::<dyn Clock>()?.now();
    let spec = restart_spec(principal, call.request_id(), reason, now);
    let task = runner.enqueue(call.tx()?, spec).await?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(())
}

struct Stage {
    task: Arc<dyn TaskSink>,
    news: News,
    steps: Arc<Steps>,
    nth: u64,
    count: u64,
    done: Vec<String>,
    job: Job,
}

#[async_trait]
impl TaskSink for Stage {
    fn id(&self) -> Id {
        self.task.id()
    }

    async fn progress(&self, done: u64, total: Option<u64>, message: Option<&str>) -> Result<()> {
        let Some(own) = total else {
            return self.task.progress(done, None, message).await;
        };
        let step = Step {
            done: self.nth * own + done.min(own),
            total: self.count * own + 1,
        };
        self.task
            .progress(step.done, Some(step.total), message)
            .await?;
        if self.steps.reach(self.id(), step) {
            self.news.moved().await;
        }
        Ok(())
    }

    async fn log(&self, line: &str) -> Result<()> {
        self.task.log(line).await
    }

    async fn checkpoint(&self, state: Value) -> Result<()> {
        let mark = Mark {
            done: self.done.clone(),
            job: Some(Job {
                state: Some(state),
                ..self.job.clone()
            }),
        };
        self.task.checkpoint(serde_json::to_value(mark)?).await
    }

    fn resume_from(&self) -> Option<Value> {
        self.job.state.clone()
    }

    fn stop(&self) -> Option<TaskStop> {
        self.task.stop()
    }

    fn output_path(&self) -> PathBuf {
        self.task.output_path()
    }

    fn stored(&self, file: DownloadFile) {
        self.task.stored(file);
    }
}
