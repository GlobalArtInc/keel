use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keel_kernel::dispatcher::{CallOptions, Dispatcher, Reply};
use keel_kernel::{Composition, Kernel, Storage, products};
use keel_sdk::prelude::*;
use keel_sdk::system::{Caller, CallerOptions, TaskRunner, TaskSink, TaskSpec};
use keel_sdk::types::TaskState;
use keel_sdk::{
    Phrase, ProgramOffer, ProgramPackage, ProgramPolicy, ProgramPresence, ProgramRefusal,
    ProgramSetup, ProgramSystem, Registrar, SetupWords, TaskHandle, TaskStop, WindowWords,
};
use keel_testkit::TestDatabase;
use keel_types::{Scope, Via};
use sea_orm::TransactionTrait;
use tokio::sync::Notify;

const EN: &str = r#"{ "product": { "boxes": { "brand": "KeelBoxes",
    "missing": "On, the engine is missing", "kept": "Kept: {count} boxes",
    "engine": "Podman and {count} packages it needs", "old": "this server is too old",
    "needs": "There is no engine on this server yet.", "shut": "the store is shut: {detail}"
} } }"#;

pub(crate) static CRANE: ModuleDef = ModuleDef {
    id: "crane",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        let crane = Arc::new(Crane::default());
        r.provide::<dyn TaskRunner>(crane.clone())
            .provide::<dyn ProgramSetup>(crane.clone())
            .provide::<Crane>(crane);
        Ok(())
    },
};

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

pub(crate) static TASKS: ModuleDef = ModuleDef {
    id: "task",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.function(
            function::<Nothing, Nothing>("task.get")
                .kind(Kind::Get)
                .level(Level::Admin)
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        );
        Ok(())
    },
};

static BOXES: ModuleDef = ModuleDef {
    id: "boxes",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: |_: &mut Registrar| Ok(()),
};

static PRODUCT: ProductManifest = ProductManifest {
    id: "boxes",
    name: "product.boxes.brand",
    version: "0.1.0",
    api: keel_types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: "product.boxes.logo",
        hue: 30,
        chroma: 0.12,
    },
    modules: &[&BOXES],
    companion: false,
    bridges: &[],
    menu: &[],
    levels: LevelLabels {
        labels: &[],
        disabled: &[],
    },
    account_kinds: &[],
    i18n: &[("en", EN)],
    assets: &[],
    setup: Some(ProductSetup {
        programs: &["podman"],
        through: &CRANE,
        tell,
    }),
};

fn tell(offers: &[ProgramOffer]) -> SetupWords {
    let packages: usize = offers.iter().map(|offer| offer.packages.len()).sum();
    let old = offers.iter().any(|offer| !offer.system.fits);
    SetupWords {
        refusal: old.then(|| Phrase::new("product.boxes.old")),
        installs: Some(Phrase::new("product.boxes.engine").with("count", packages)),
        on: WindowWords {
            text: vec![Phrase::new("product.boxes.needs")],
            ..WindowWords::default()
        },
        off: WindowWords {
            items: vec![Phrase::new("product.boxes.kept").with("count", 6)],
            ..WindowWords::default()
        },
        unfinished: Some(Phrase::new("product.boxes.missing")),
    }
}

#[derive(Default)]
pub(crate) struct State {
    tasks: Vec<(Id, TaskSpec, TaskState)>,
    asked: Vec<String>,
    pub(crate) installed: bool,
    pub(crate) unprepared: bool,
    sizeless: bool,
    old: bool,
    pub(crate) missing: Option<ProgramPolicy>,
    pub(crate) refusal: Option<ProgramRefusal>,
    pub(crate) fails: Option<&'static str>,
    stop: Option<TaskStop>,
    held: bool,
}

#[derive(Default)]
pub(crate) struct Crane {
    state: Mutex<State>,
    reached: Notify,
    go: Notify,
}

impl Crane {
    pub(crate) fn inner(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn step(&self, name: &str) -> Result<()> {
        let mut state = self.inner();
        state.asked.push(name.to_owned());
        if state.fails == Some(name) {
            return Err(KeelError::internal("keel.error.internal").param("step", name));
        }
        Ok(())
    }

    pub(crate) fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.inner().asked)
    }

    pub(crate) fn queued(&self, function: &str) -> Vec<(Id, TaskSpec)> {
        self.inner()
            .tasks
            .iter()
            .filter(|(_, spec, _)| spec.function == function)
            .map(|(id, spec, _)| (*id, spec.clone()))
            .collect()
    }

    fn ended(&self, task: Id, ended: TaskState) {
        for (id, _, state) in &mut self.inner().tasks {
            if *id == task {
                *state = ended;
            }
        }
    }
}

#[async_trait]
impl ProgramSetup for Crane {
    async fn preview(&self, _: &Call<()>, program: &str) -> Result<ProgramOffer> {
        self.step("preview")?;
        let state = self.inner();
        let size =
            |bytes: u64| (!state.sizeless).then_some(if state.unprepared { 0 } else { bytes });
        let package = ProgramPackage {
            name: "podman".to_owned(),
            version: None,
        };
        Ok(ProgramOffer {
            program: program.to_owned(),
            state: if state.installed {
                ProgramPresence::Installed
            } else if state.unprepared {
                ProgramPresence::Partial
            } else {
                ProgramPresence::Absent
            },
            allowed: state.missing.is_none(),
            missing: state.missing.clone(),
            system: ProgramSystem {
                fits: !state.old,
                ..ProgramSystem::default()
            },
            packages: (!state.unprepared).then_some(package).into_iter().collect(),
            download: size(31_400_000),
            disk: size(118_000_000),
            facts: None,
            refusal: state.refusal.clone(),
        })
    }

    async fn start(&self, _: &Call<()>, _: &str) -> Result<String> {
        self.step("start")?;
        Ok("job-1".to_owned())
    }

    async fn follow(&self, _: &Call<()>, task: &TaskHandle, job: &str) -> Result<()> {
        task.progress(1, Some(4), Some("crane.step")).await?;
        let held = self.inner().held;
        if held {
            self.reached.notify_one();
            self.go.notified().await;
        }
        self.step("follow")?;
        assert_eq!(job, "job-1");
        self.inner().installed = true;
        Ok(())
    }
}

#[async_trait]
impl TaskRunner for Crane {
    async fn spawn(&self, spec: TaskSpec) -> Result<Id> {
        let id = Id::generate();
        self.inner().tasks.push((id, spec, TaskState::Queued));
        Ok(id)
    }

    async fn enqueue(&self, _: &Db, spec: TaskSpec) -> Result<Id> {
        self.spawn(spec).await
    }

    async fn wake(&self, _: Id) -> Result<()> {
        Ok(())
    }

    async fn progress(&self, _: Id, _: u64, _: Option<u64>, _: Option<&str>) -> Result<()> {
        Ok(())
    }

    async fn log(&self, _: Id, _: &str) -> Result<()> {
        Ok(())
    }

    async fn checkpoint(&self, _: Id, _: Value) -> Result<()> {
        Ok(())
    }

    async fn cancel(&self, _: Id) -> Result<()> {
        Ok(())
    }

    async fn cancel_queued(&self, _: &Db, _: Id, _: Id) -> Result<u64> {
        Ok(0)
    }

    async fn state(&self, task: Id) -> Result<TaskState> {
        self.inner()
            .tasks
            .iter()
            .find(|(id, _, _)| *id == task)
            .map(|(_, _, state)| *state)
            .ok_or_else(|| KeelError::not_found("task.error.not_found"))
    }

    async fn quiesce(&self, _: Id) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }

    fn resume(&self) -> Result<()> {
        Ok(())
    }
}

pub(crate) struct Sink {
    id: Id,
    mark: Mutex<Option<Value>>,
    steps: Mutex<Vec<(u64, Option<u64>)>>,
    stop: Option<TaskStop>,
}

#[async_trait]
impl TaskSink for Sink {
    fn id(&self) -> Id {
        self.id
    }

    async fn progress(&self, done: u64, total: Option<u64>, _: Option<&str>) -> Result<()> {
        let mut steps = self.steps.lock().unwrap_or_else(PoisonError::into_inner);
        steps.push((done, total));
        Ok(())
    }

    async fn log(&self, _: &str) -> Result<()> {
        Ok(())
    }

    async fn checkpoint(&self, state: Value) -> Result<()> {
        *self.mark.lock().unwrap_or_else(PoisonError::into_inner) = Some(state);
        Ok(())
    }

    fn resume_from(&self) -> Option<Value> {
        self.mark
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn stop(&self) -> Option<TaskStop> {
        self.stop
    }

    fn output_path(&self) -> PathBuf {
        PathBuf::from("/nonexistent")
    }

    fn stored(&self, _: DownloadFile) {}
}

pub(crate) struct Bench {
    pub(crate) database: TestDatabase,
    storage: Storage,
    pub(crate) kernel: Kernel,
    dispatcher: Dispatcher,
    pub(crate) crane: Arc<Crane>,
}

fn owner() -> Principal {
    Principal {
        id: Id::generate(),
        login: "olga".into(),
        level: Level::Owner,
        account_id: Id::ROOT_ACCOUNT,
        role: "owner".into(),
        actor: None,
        scope: Scope::Full,
        assistant: None,
        via: Via::Http,
        external_id: None,
        origin: None,
        lang: "en".into(),
        grants: BTreeMap::new(),
    }
}

async fn bench() -> Bench {
    let composition = Composition::new()
        .module(&TASKS)
        .product(&PRODUCT)
        .enabled(Vec::<String>::new());
    bench_of(composition).await
}

pub(crate) async fn bench_of(composition: Composition) -> Bench {
    let database = TestDatabase::create().await;
    let storage = database.storage().await;
    let kernel = Kernel::boot(composition, &storage)
        .await
        .expect("the kernel boots");
    let dispatcher = Dispatcher::new(kernel.registry().clone(), storage.db().clone())
        .expect("every schema compiles");
    assert!(dispatcher.fill_caller());
    let crane = kernel
        .registry()
        .services()
        .get::<Crane>()
        .expect("the module of a disabled product is loaded");
    Bench {
        database,
        storage,
        kernel,
        dispatcher,
        crane,
    }
}

impl Bench {
    async fn call(&self, func: &str, params: Value) -> Reply {
        self.dispatcher
            .call(owner(), func, params, CallOptions::default())
            .await
    }

    pub(crate) async fn data(&self, func: &str, params: Value) -> Value {
        let reply = self.call(func, params).await;
        let data = reply.data().cloned();
        data.unwrap_or_else(|| panic!("{func}: {:?}", reply.error()))
    }

    pub(crate) async fn refusal(&self, func: &str, params: Value) -> (String, Value) {
        let reply = self.call(func, params).await;
        let error = reply.error().expect("a refusal");
        (error.key.clone(), Value::Object(error.params.clone()))
    }

    async fn page(&self) -> Value {
        self.data("keel.product.list", json!({})).await
    }

    async fn press(&self) -> (Id, TaskSpec) {
        let answer = self
            .data("keel.product.enable", json!({ "id": "boxes" }))
            .await;
        let last = self.crane.queued("keel.product.setup");
        let (id, spec) = last.last().cloned().expect("the task is queued");
        assert_eq!(answer["changed"], json!(false));
        assert_eq!(answer["restart"], json!(false));
        assert_eq!(answer["task"], json!({ "id": id }));
        (id, spec)
    }

    pub(crate) async fn run(
        &self,
        (id, spec): &(Id, TaskSpec),
        mark: Option<Value>,
    ) -> (Result<Value>, Arc<Sink>) {
        let caller = self
            .kernel
            .registry()
            .services()
            .get::<dyn Caller>()
            .expect("the kernel provides the caller");
        let sink = Arc::new(Sink {
            id: *id,
            mark: Mutex::new(mark),
            steps: Mutex::default(),
            stop: self.crane.inner().stop,
        });
        let options = CallerOptions {
            request_id: None,
            task: Some(TaskHandle::new(sink.clone())),
        };
        let outcome = caller
            .call(
                spec.principal.clone(),
                &spec.function,
                spec.params.clone(),
                options,
            )
            .await;
        self.crane.ended(
            *id,
            match outcome {
                Ok(_) => TaskState::Done,
                Err(_) => TaskState::Failed,
            },
        );
        (outcome, sink)
    }

    async fn enabled(&self) -> bool {
        products::enabled(self.storage.db())
            .await
            .expect("the set is read")
            .contains_key("boxes")
    }

    pub(crate) async fn finish(self) {
        self.kernel.stop().await.expect("the kernel stops");
        self.storage.close().await.expect("the pool closes");
        self.database.finish().await;
    }
}

#[tokio::test]
async fn one_press_installs_then_enables_then_restarts_and_the_row_follows_the_task() {
    let bench = bench().await;
    assert_eq!(bench.page().await["data"][0]["state"], json!("disabled"));
    let task = bench.press().await;
    assert_eq!(bench.press().await.0, task.0);
    assert_eq!(
        task.1.principal.scope,
        Scope::Functions(vec!["keel.product.setup".to_owned()])
    );
    assert!(task.1.resumable);
    bench.crane.inner().held = true;
    let ((outcome, sink), ()) = tokio::join!(bench.run(&task, None), async {
        bench.crane.reached.notified().await;
        let row = bench.page().await["data"][0].clone();
        assert_eq!(row["state"], json!("installing"));
        assert_eq!(row["stateText"], json!("Installing, step 2 of 5"));
        assert_eq!(row["taskId"], json!(task.0));
        for (func, params) in [
            ("keel.product.disable", json!({ "id": "boxes" })),
            (
                "keel.product.enable",
                json!({ "id": "boxes", "install": false }),
            ),
        ] {
            let (key, params) = bench.refusal(func, params).await;
            assert_eq!(key, "keel.product.error.installing");
            assert_eq!(params["task"], json!(task.0));
        }
        assert!(!bench.enabled().await);
        assert!(bench.crane.queued("keel.restart").is_empty());
        bench.crane.go.notify_one();
    });
    assert_eq!(
        outcome.expect("the product is on"),
        json!({ "id": "boxes", "state": "enabled", "changed": true, "restart": true })
    );
    assert_eq!(
        *sink.steps.lock().unwrap_or_else(PoisonError::into_inner),
        [(1, Some(5)), (4, Some(5)), (5, Some(5))]
    );
    assert!(bench.enabled().await);
    let restarts = bench.crane.queued("keel.restart");
    assert_eq!(restarts.len(), 1);
    assert_eq!(
        restarts[0].1.principal.scope,
        Scope::Functions(vec!["keel.restart".to_owned()])
    );
    assert_eq!(bench.page().await["data"][0]["state"], json!("enabled"));
    bench.finish().await;
}

#[tokio::test]
async fn a_failure_at_any_step_leaves_the_product_off_with_its_reason_until_the_next_press() {
    let bench = bench().await;
    for step in ["preview", "start", "follow"] {
        bench.crane.inner().fails = Some(step);
        let task = bench.press().await;
        let (outcome, _) = bench.run(&task, None).await;
        assert_eq!(
            outcome.expect_err(step).key(),
            "keel.error.internal",
            "{step}"
        );
        assert!(!bench.enabled().await, "{step}");
        let page = bench.page().await;
        assert_eq!(page["data"][0]["state"], json!("failed"), "{step}");
        assert_eq!(
            page["notice"]["title"],
            json!("KeelBoxes was not turned on")
        );
        assert_eq!(page["notice"]["open"]["params"]["id"], json!(task.0));
        let text = page["notice"]["text"].as_str().expect("the reason");
        assert!(text.starts_with("Reason: "), "{text}");
    }
    assert!(bench.crane.queued("keel.restart").is_empty());
    bench.crane.inner().fails = None;
    let task = bench.press().await;
    bench.run(&task, None).await.0.expect("the retry succeeds");
    assert!(bench.enabled().await);
    assert_eq!(bench.page().await["notice"], Value::Null);
    bench.finish().await;
}

#[tokio::test]
async fn a_task_resumed_after_a_restart_goes_on_from_its_mark_and_records_once() {
    let bench = bench().await;
    let task = bench.press().await;
    let running = json!({ "done": [], "job": { "program": "podman", "id": "job-1" } });
    bench.crane.inner().fails = Some("follow");
    let (outcome, sink) = bench.run(&task, None).await;
    outcome.expect_err("the job is lost");
    let kept = sink.resume_from().expect("the mark");
    assert_eq!(kept["job"]["id"], running["job"]["id"]);
    bench.crane.inner().fails = None;
    let task = bench.press().await;
    bench.crane.asked();
    let (outcome, sink) = bench.run(&task, Some(running)).await;
    outcome.expect("the same job is followed");
    assert_eq!(bench.crane.asked(), ["follow"]);
    assert_eq!(
        sink.resume_from().expect("the mark")["done"],
        json!(["podman"])
    );
    let again = bench.run(&task, sink.resume_from()).await.0;
    assert_eq!(again.expect("nothing is left")["changed"], json!(false));
    assert_eq!(bench.crane.queued("keel.restart").len(), 1);
    bench.finish().await;
}

#[tokio::test]
async fn a_task_between_the_installation_and_the_record_asks_nothing_again() {
    let bench = bench().await;
    let task = bench.press().await;
    bench.crane.asked();
    let (outcome, _) = bench.run(&task, Some(json!({ "done": ["podman"] }))).await;
    assert_eq!(outcome.expect("the product is on")["changed"], json!(true));
    assert!(bench.crane.asked().is_empty());
    assert!(bench.enabled().await);
    bench.finish().await;
}

#[tokio::test]
async fn a_product_turned_off_by_a_command_meanwhile_is_not_turned_on_by_its_task() {
    let bench = bench().await;
    let task = bench.press().await;
    let txn = bench.storage.db().begin().await.expect("a transaction");
    products::disable(&txn, "boxes", &[&PRODUCT], false)
        .await
        .expect("the attempt is withdrawn");
    txn.commit().await.expect("the commit");
    let (outcome, _) = bench.run(&task, None).await;
    assert_eq!(
        outcome.expect_err("withdrawn").key(),
        "keel.product.error.withdrawn"
    );
    assert!(!bench.enabled().await);
    assert_eq!(bench.page().await["data"][0]["state"], json!("disabled"));
    bench.finish().await;
}

#[tokio::test]
async fn the_windows_say_what_is_installed_and_go_without_sizes_nobody_knows() {
    let bench = bench().await;
    let pick = json!({ "id": "boxes" });
    let restart = "At the end the panel restarts. This takes a few seconds, and you stay signed in";
    assert_eq!(
        bench
            .data("keel.product.enable_preview", pick.clone())
            .await,
        json!({
            "title": "Turn on KeelBoxes",
            "text": "There is no engine on this server yet.",
            "items": [
                "Will be installed: Podman and 1 packages it needs. 31 MB to download, 118 MB on the disk",
                restart
            ]
        })
    );
    bench.crane.inner().sizeless = true;
    let window = bench
        .data("keel.product.enable_preview", pick.clone())
        .await;
    assert_eq!(
        window["items"][0],
        json!("Will be installed: Podman and 1 packages it needs")
    );
    assert_eq!(
        bench
            .data("keel.product.disable_preview", pick.clone())
            .await,
        json!({ "title": "Turn off KeelBoxes", "items": ["Kept: 6 boxes"] })
    );
    bench.crane.inner().old = true;
    assert_eq!(
        bench.data("keel.product.enable_preview", pick).await,
        json!({
            "title": "Turn on KeelBoxes",
            "banner": "this server is too old",
            "banner_status": "warning",
            "text": "There is no engine on this server yet.",
            "items": [],
            "refused": true
        })
    );
    let task = bench.press().await;
    bench.crane.asked();
    let (outcome, _) = bench.run(&task, None).await;
    assert_eq!(
        outcome.expect_err("refused").key(),
        "keel.product.error.refused"
    );
    assert_eq!(bench.crane.asked(), ["preview"]);
    bench.finish().await;
}

#[tokio::test]
async fn a_refusal_the_product_does_not_name_is_told_in_words_and_never_as_a_key() {
    let bench = bench().await;
    let policy = |key: &str, add: &[&str], remove: &[&str]| ProgramPolicy {
        key: key.to_owned(),
        add: add.iter().map(|&name| name.to_owned()).collect(),
        remove: remove.iter().map(|&name| name.to_owned()).collect(),
    };
    let refusal = |key: &str, detail: Option<&str>| ProgramRefusal {
        key: key.to_owned(),
        detail: detail.map(str::to_owned),
    };
    for (missing, refusal, reason) in [
        (
            Some(policy("software.deny", &[], &["podman"])),
            None,
            "root forbade podman on this server; to allow it, root removes podman from software.deny in /etc/keel/agent.yaml and restarts keel-privileged.service",
        ),
        (
            Some(policy("software.allow", &["podman"], &[])),
            None,
            "the policy of this server does not let the panel install its programs; root has to add podman to software.allow in /etc/keel/agent.yaml and restart keel-privileged.service",
        ),
        (
            Some(policy("software.later", &[], &[])),
            None,
            "the panel is not allowed to install its programs on this server",
        ),
        (
            None,
            Some(refusal("product.boxes.shut", Some("no key"))),
            "the store is shut: no key",
        ),
        (
            None,
            Some(refusal("two_doors", Some("choose one"))),
            "the server is not ready for it: choose one",
        ),
        (
            None,
            Some(refusal("two_doors", None)),
            "the server is not ready for it (two_doors)",
        ),
    ] {
        {
            let mut state = bench.crane.inner();
            state.missing = missing;
            state.refusal = refusal;
        }
        let window = bench
            .data("keel.product.enable_preview", json!({ "id": "boxes" }))
            .await;
        assert_eq!(window["refused"], json!(true), "{reason}");
        assert_eq!(
            window["banner"],
            json!(format!("KeelBoxes cannot be turned on: {reason}"))
        );
    }
    bench.finish().await;
}

#[tokio::test]
async fn a_cancelled_task_is_announced_and_leaves_the_product_off() {
    let bench = bench().await;
    let task = bench.press().await;
    bench.crane.inner().stop = Some(TaskStop::Cancelled);
    let (outcome, _) = bench.run(&task, None).await;
    assert_eq!(
        outcome.expect_err("cancelled").key(),
        "task.error.cancelled"
    );
    let told = "SELECT count(*)::text FROM keel_outbox WHERE type = 'keel.product.changed'";
    assert_eq!(bench.database.rows(told).await, ["1"]);
    let page = bench.page().await;
    assert_eq!(page["data"][0]["state"], json!("disabled"));
    assert_eq!(page["notice"], Value::Null);
    bench.finish().await;
}

#[tokio::test]
async fn an_enabled_product_stays_unfinished_after_a_broken_attempt_whatever_the_list_says() {
    let bench = bench().await;
    let by_command = json!({ "id": "boxes", "install": false });
    bench.data("keel.product.enable", by_command).await;
    for (fails, stop) in [(Some("follow"), None), (None, Some(TaskStop::Cancelled))] {
        {
            let mut state = bench.crane.inner();
            (state.installed, state.fails, state.stop) = (false, fails, stop);
        }
        let task = bench.press().await;
        bench.run(&task, None).await.0.expect_err("broken");
        {
            let mut state = bench.crane.inner();
            (state.installed, state.fails, state.stop) = (true, None, None);
        }
        let page = bench.page().await;
        let row = &page["data"][0];
        assert_eq!(row["state"], json!("unfinished"), "{stop:?}");
        assert_eq!(row["stateText"], Value::Null, "{stop:?}");
        assert_eq!(row["taskId"], json!(task.0), "{stop:?}");
        assert_eq!(
            page["notice"]["title"],
            json!("KeelBoxes is on, but the installation of its programs is not finished")
        );
        let task = bench.press().await;
        bench.run(&task, None).await.0.expect("finished");
        let page = bench.page().await;
        assert_eq!(page["data"][0]["state"], json!("enabled"), "{stop:?}");
        assert_eq!(page["notice"], Value::Null, "{stop:?}");
    }
    bench.finish().await;
}

#[tokio::test]
async fn a_command_enables_without_installing_and_the_row_offers_to_finish() {
    let bench = bench().await;
    let answer = bench
        .data(
            "keel.product.enable",
            json!({ "id": "boxes", "install": false }),
        )
        .await;
    assert_eq!(answer["changed"], json!(true));
    assert_eq!(
        answer["needs"],
        json!({ "programs": ["podman"], "checked": true })
    );
    assert!(bench.crane.queued("keel.product.setup").is_empty());
    let row = bench.page().await["data"][0].clone();
    assert_eq!(row["state"], json!("unfinished"));
    assert_eq!(row["stateText"], json!("On, the engine is missing"));
    let task = bench.press().await;
    bench.run(&task, None).await.0.expect("finished");
    assert_eq!(bench.page().await["data"][0]["state"], json!("enabled"));
    assert_eq!(
        bench
            .data("keel.product.enable", json!({ "id": "boxes" }))
            .await,
        json!({ "id": "boxes", "state": "enabled", "changed": false, "restart": false })
    );
    let registry = bench.kernel.registry();
    let list = registry.function("keel.product.list").expect("the list");
    let ui = serde_json::to_value(&list.descriptor().ui).expect("the screen");
    assert_eq!(ui["row_actions"], json!(["enable", "disable", "finish"]));
    assert_eq!(
        ui["actions"][0]["confirm"],
        json!({ "from": "keel.product.enable_preview" })
    );
    let hidden =
        |states: [&str; 3]| json!({ "or": states.map(|state| json!({ "eq": ["state", state] })) });
    assert_eq!(
        ui["actions"][0]["hidden_if"],
        hidden(["enabled", "installing", "unfinished"])
    );
    assert_eq!(
        ui["actions"][1]["hidden_if"],
        hidden(["disabled", "failed", "installing"])
    );
    bench.finish().await;
}
