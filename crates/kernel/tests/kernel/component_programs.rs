use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keel_sdk::prelude::*;
use keel_sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use keel_testkit::{Harness, Who, tokio};
use serde_json::json;

const EN: &str = r#"{ "depot": {
    "brand": "Depot",
    "menu": { "store": "Stores" },
    "component": {
        "store": "Stores", "keeps": "All data is kept.", "left": "The data of Alpha is kept.",
        "create_lost": "New stores cannot be created", "install": "Install",
        "drop_alpha": "Alpha is removed.", "drop_beta": "Beta is removed."
    },
    "error": { "held": "Alpha holds {count} stores" }
} }"#;
const LIST: &str = "keel.component.list";
const ON: &str = "keel.component.on";
const OFF: &str = "keel.component.off";
const PREVIEW: &str = "keel.component.preview";
const PART: &str = "depot.store";
const ALPHA: &str = "depot.store:alpha";
const STORED: &str = "SELECT value::text FROM keel_kv WHERE key = 'components'";
const SETTLED: &str =
    "SELECT count(*)::text FROM keel_outbox WHERE type = 'keel.component.settled'";
const PATIENCE: Duration = Duration::from_secs(15);

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Default)]
struct Engines {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    resting: Vec<String>,
    asked: Vec<(ServiceTarget, Vec<String>)>,
    held: u64,
    absent: bool,
    beta_absent: bool,
    partial: bool,
}

impl Engines {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self, name: &str) -> ServiceNow {
        let running = !self.state().resting.iter().any(|resting| resting == name);
        ServiceNow {
            name: name.to_owned(),
            running,
            enabled: Some(running),
        }
    }
}

struct Services(Arc<Engines>);

#[async_trait]
impl ComponentServices for Services {
    fn names(&self) -> Vec<String> {
        vec!["alphad".to_owned(), "betad".to_owned()]
    }

    async fn look(&self, _: Call<()>) -> Result<Vec<ServiceNow>> {
        Ok(self.names().iter().map(|name| self.0.now(name)).collect())
    }

    async fn bring(
        &self,
        _: Call<()>,
        target: ServiceTarget,
        only: &[String],
    ) -> Result<Vec<ServiceOutcome>> {
        let mut state = self.0.state();
        state.asked.push((target, only.to_vec()));
        state.resting.retain(|name| !only.contains(name));
        if target == ServiceTarget::Stopped {
            state.resting.extend(only.iter().cloned());
        }
        drop(state);
        let brought = only.iter().map(|name| self.0.now(name));
        Ok(brought.map(ServiceOutcome::unchanged).collect())
    }
}

struct Programs(Arc<Engines>);

#[async_trait]
impl ComponentPrograms for Programs {
    fn ids(&self) -> Vec<String> {
        vec!["alpha".to_owned(), "beta".to_owned()]
    }

    fn opens(&self) -> Vec<ProgramOpen> {
        vec![installation("alpha"), installation("beta")]
    }

    fn removals(&self) -> Vec<ProgramRemoval> {
        let removal = |program: &str, preview: Option<&str>| ProgramRemoval {
            function: format!("depot.{program}.drop"),
            confirm_key: format!("depot.component.drop_{program}"),
            preview: preview.map(str::to_owned),
        };
        vec![
            removal("alpha", None),
            removal("beta", Some("depot.beta.removal")),
        ]
    }

    async fn list(&self, _: &Call<()>) -> Result<Vec<ProgramNow>> {
        let (absent, beta_absent, partial) = {
            let state = self.0.state();
            (state.absent, state.beta_absent, state.partial)
        };
        let program = |id: &str, title: &str, service: &str, absent: bool| ProgramNow {
            id: id.to_owned(),
            title: title.to_owned(),
            state: match (partial, absent, self.0.now(service).running) {
                (true, ..) => ProgramState::Partial,
                (false, true, _) => ProgramState::Absent,
                (false, false, true) => ProgramState::Running,
                (false, false, false) => ProgramState::Stopped,
            },
            version: None,
            note: None,
            open: (absent || partial).then(|| installation(id)),
            count: None,
            removal: (!absent).then(|| ProgramTarget {
                function: format!("depot.{id}.drop"),
                id: id.to_owned(),
            }),
        };
        Ok(vec![
            program("alpha", "Alpha", "alphad", absent),
            program("beta", "Beta", "betad", beta_absent),
        ])
    }
}

fn installation(program: &str) -> ProgramOpen {
    ProgramOpen {
        when: ProgramState::Absent,
        label_key: "depot.component.install".to_owned(),
        screen: format!("depot.{program}.install"),
    }
}

static DEPOT: ModuleDef = ModuleDef {
    id: "depot",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let engines = Arc::new(Engines::default());
    let held = engines.clone();
    let check = move |_: Db| {
        let held = held.state().held;
        async move {
            if held > 0 {
                return Err(KeelError::conflict("depot.error.held").param("count", held));
            }
            Ok(ComponentFacts::new().affects("depot.component.create", 1))
        }
    };
    r.function(
        function::<Nothing, Nothing>("depot.store.list")
            .kind(Kind::Get)
            .level(Level::User)
            .unowned()
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
    )
    .menu(MenuNode::new("monitor/depot", "depot.store.list").label("depot.menu.store"));
    for name in ["depot.alpha.install", "depot.beta.install"] {
        r.function(
            function::<Nothing, Nothing>(name)
                .kind(Kind::Get)
                .level(Level::Admin)
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        );
    }
    for name in ["depot.alpha.drop", "depot.beta.drop"] {
        r.function(
            function::<Nothing, Nothing>(name)
                .kind(Kind::Action)
                .level(Level::Admin)
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        );
    }
    r.function(
        function::<Nothing, ConfirmPreview>("depot.beta.removal")
            .kind(Kind::Get)
            .level(Level::Admin)
            .unowned()
            .handler(|_: Call<Nothing>| async { Ok(ConfirmPreview::default()) }),
    )
    .provide(engines.clone())
    .contribute(
        ComponentDef::new(PART, "depot.component.store")
            .switch("depot.component.keeps", Services(engines.clone()))
            .programs(Programs(engines))
            .program_switch(ProgramSwitch::new(
                "alpha",
                "Alpha",
                ["alphad"],
                "depot.component.left",
                check,
            )),
    )
    .i18n("en", EN);
    Ok(())
}

static PRODUCT: ProductManifest = ProductManifest {
    id: "depot",
    name: "depot.brand",
    version: "0.1.0",
    api: keel_types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: "depot.logo",
        hue: 200,
        chroma: 0.1,
    },
    modules: &[&DEPOT],
    companion: false,
    bridges: &[],
    menu: &[],
    levels: LevelLabels {
        labels: &[],
        disabled: &[],
    },
    account_kinds: &["user"],
    i18n: &[],
    assets: &[],
    setup: None,
};

struct Depot {
    harness: Harness,
    engines: Arc<Engines>,
}

impl Depot {
    async fn boot() -> Self {
        let harness = Harness::new().product(&PRODUCT).boot().await;
        let services = harness.registry().services();
        let engines = services.get::<Engines>().expect("the engines");
        Self { harness, engines }
    }

    async fn ask(&self, func: &str, ids: &[&str]) -> Value {
        let reply = self
            .harness
            .call(Who::Admin, func, json!({ "ids": ids }))
            .await;
        assert!(reply.error().is_none(), "{func}: {:?}", reply.error());
        reply.data().expect("the data").clone()
    }

    async fn refused(&self, func: &str, params: Value) -> String {
        let reply = self.harness.call(Who::Admin, func, params).await;
        let error = reply.error().expect("a refusal");
        let field = error.fields.first().and_then(|field| field.key.clone());
        field.unwrap_or_else(|| error.key.clone())
    }

    async fn rows(&self) -> Value {
        let reply = self.harness.call(Who::Admin, LIST, json!({})).await;
        let page = reply.data().expect("the list");
        let rows = page["data"].as_array().expect("the rows");
        let shown = ["state", "stateText", "startable", "stoppable"];
        rows.iter()
            .map(|row| shown.map(|key| row[key].clone()).to_vec())
            .collect::<Vec<_>>()
            .into()
    }

    async fn settled(&self, times: usize) {
        let started = Instant::now();
        while self.harness.database().rows(SETTLED).await != [times.to_string()] {
            assert!(started.elapsed() < PATIENCE, "not settled {times} times");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn recorded_off(&self) -> bool {
        let services = self.harness.registry().services();
        let components = services.get::<dyn Components>().expect("the components");
        let db = Db::from_connection(self.harness.db().clone());
        components.recorded_off(&db, ALPHA).await.expect("a record")
    }

    fn asked(&self) -> Vec<(ServiceTarget, Vec<String>)> {
        std::mem::take(&mut self.engines.state().asked)
    }
}

fn brought(target: ServiceTarget, services: &[&str]) -> (ServiceTarget, Vec<String>) {
    let services = services.iter().map(|name| (*name).to_owned());
    (target, services.collect())
}

#[tokio::test]
async fn a_program_is_turned_off_alone_and_its_part_does_not_raise_it() {
    let depot = Depot::boot().await;
    let fixed = json!(["running", null, false, false]);
    assert_eq!(
        depot.rows().await,
        json!([
            ["on", null, false, true],
            ["running", null, false, true],
            fixed
        ])
    );
    assert_eq!(
        depot.ask(PREVIEW, &[ALPHA]).await,
        json!({
            "title": "Turn off Alpha",
            "banner": "alphad stops now and stays stopped after a restart of the server. The data of Alpha is kept.",
            "banner_status": "warning",
            "text": "What this changes",
            "items": ["New stores cannot be created"],
        })
    );
    assert!(!depot.recorded_off().await);
    assert_eq!(
        depot.ask(OFF, &[ALPHA]).await,
        json!({ "ids": [ALPHA], "changed": true, "services": ["alphad"] })
    );
    depot.settled(1).await;
    assert!(depot.recorded_off().await);
    assert_eq!(
        depot.asked(),
        [brought(ServiceTarget::Stopped, &["alphad"])]
    );
    let off = json!([["on", null, false, true], ["off", null, true, false], fixed]);
    assert_eq!(depot.rows().await, off);

    depot.engines.state().resting.push("betad".to_owned());
    assert_eq!(depot.rows().await[0][1], "On, betad is stopped");
    depot.ask(ON, &[PART]).await;
    depot.settled(2).await;
    assert_eq!(depot.asked(), [brought(ServiceTarget::Running, &["betad"])]);
    assert_eq!(depot.rows().await, off);

    depot.ask(OFF, &[PART, ALPHA]).await;
    depot.settled(3).await;
    assert_eq!(
        depot.asked(),
        [brought(ServiceTarget::Stopped, &["alphad", "betad"])]
    );
    let refused = depot.refused(ON, json!({ "ids": [ALPHA] })).await;
    assert_eq!(refused, "keel.component.error.needs");
    depot.ask(ON, &[PART, ALPHA]).await;
    depot.settled(4).await;
    assert_eq!(
        depot.asked(),
        [brought(ServiceTarget::Running, &["alphad", "betad"])]
    );
    depot.harness.finish().await;
}

#[tokio::test]
async fn a_refused_program_is_not_recorded_and_no_service_is_touched() {
    let depot = Depot::boot().await;
    let ids = json!({ "ids": [ALPHA] });
    depot.engines.state().held = 2;
    for func in [PREVIEW, OFF] {
        assert_eq!(depot.refused(func, ids.clone()).await, "depot.error.held");
    }
    depot.engines.state().held = 0;
    depot.engines.state().absent = true;
    for func in [PREVIEW, OFF] {
        assert_eq!(
            depot.refused(func, ids.clone()).await,
            "keel.component.error.program_absent"
        );
    }
    depot.engines.state().absent = false;
    assert_eq!(
        depot
            .refused(OFF, json!({ "ids": [ALPHA], "hide": true }))
            .await,
        "keel.component.error.program_hide"
    );
    assert_eq!(
        depot
            .refused(OFF, json!({ "ids": ["depot.store:beta"] }))
            .await,
        "keel.component.error.unknown"
    );
    assert!(depot.harness.database().rows(STORED).await.is_empty());
    assert!(depot.asked().is_empty());
    depot.harness.finish().await;
}

#[tokio::test]
async fn the_last_press_on_a_program_wins() {
    let depot = Depot::boot().await;
    for (func, resting, settled) in [(ON, false, 2), (OFF, true, 4)] {
        let first = if func == ON { OFF } else { ON };
        depot.ask(first, &[ALPHA]).await;
        depot.ask(func, &[ALPHA]).await;
        depot.settled(settled).await;
        assert_eq!(!depot.engines.now("alphad").running, resting, "{func}");
        assert!(depot.engines.now("betad").running);
        depot.asked();
    }
    depot.harness.finish().await;
}

#[tokio::test]
async fn each_program_is_offered_its_own_installation_and_removal() {
    let depot = Depot::boot().await;
    let list = depot.harness.registry().function(LIST).expect("the list");
    let ui = list.descriptor().ui.as_ref().expect("the screen");
    assert_eq!(
        ui.row_actions,
        [
            "on",
            "on_install",
            "off",
            "install",
            "install_2",
            "remove",
            "remove_2"
        ]
    );
    let labels: Vec<Option<&str>> = ui
        .actions
        .iter()
        .map(|action| action.label.as_deref())
        .collect();
    assert_eq!(
        labels,
        [
            None,
            Some("keel.component.action.on"),
            Some("keel.component.action.on"),
            None,
            None,
            Some("keel.component.action.install"),
            None,
            Some("keel.component.action.remove"),
        ]
    );
    for (absent, beta_absent, partial, alpha, beta) in [
        (
            true,
            false,
            false,
            ["install"].as_slice(),
            ["remove_2"].as_slice(),
        ),
        (false, true, false, &["off", "remove"], &["install_2"]),
        (
            false,
            false,
            true,
            &["install", "remove"],
            &["install_2", "remove_2"],
        ),
    ] {
        {
            let mut state = depot.engines.state();
            (state.absent, state.beta_absent, state.partial) = (absent, beta_absent, partial);
        }
        let reply = depot.harness.call(Who::Admin, LIST, json!({})).await;
        let rows = reply.data().expect("the list")["data"].clone();
        for (row, offered) in [(1, alpha), (2, beta)] {
            let row: keel_types::expr::Context =
                serde_json::from_value(json!({ "fields": rows[row] })).expect("a row");
            let shown: Vec<&str> = ui
                .actions
                .iter()
                .filter(|action| {
                    let hidden = action.hidden_if.as_ref();
                    !hidden.is_some_and(|hidden| hidden.eval(&row).expect("a condition"))
                })
                .map(|action| action.id.as_str())
                .collect();
            assert_eq!(shown, offered);
        }
    }
    let asked: Vec<Value> = ui
        .actions
        .iter()
        .filter(|action| action.id.starts_with("remove"))
        .map(|action| {
            serde_json::to_value(&action.confirm).expect("a confirmation")["from"].clone()
        })
        .collect();
    assert_eq!(asked, ["keel.component.removal", "depot.beta.removal"]);
    let reply = depot
        .harness
        .call(
            Who::Admin,
            "keel.component.removal",
            json!({ "id": "alpha" }),
        )
        .await;
    assert_eq!(
        reply.data().expect("the window")["text"],
        "Alpha is removed."
    );
    depot.harness.finish().await;
}
