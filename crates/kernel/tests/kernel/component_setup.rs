use keel_kernel::Composition;
use keel_sdk::prelude::*;
use keel_sdk::system::TaskSpec;
use keel_sdk::{
    ComponentPrograms, ComponentServices, ProgramNow, ProgramPolicy, ProgramRefusal, ProgramState,
    Registrar, ServiceNow, ServiceOutcome, ServiceTarget, SetupWords,
};
use keel_types::ui::Action;
use keel_types::{Context, Scope};

use crate::product_setup::{Bench, CRANE, TASKS, bench_of};

const EN: &str = r#"{ "yard": { "brand": "Yard", "component": {
    "lift": "Lift", "gate": "Gate", "port": "Port", "keeps": "Loads are kept.",
    "hook": "Hook", "warns": "Old ropes stop holding"
}, "hook": { "component": { "refusal": {
    "two_doors": "the yard has two doors, close one and turn the part on again: {detail}"
} } } } }"#;
const LIST: &str = "keel.component.list";
const ON: &str = "keel.component.on";
const ON_PREVIEW: &str = "keel.component.on_preview";
const OFF: &str = "keel.component.off";
const SETUP: &str = "keel.component.setup";
const SETTLE: &str = "keel.component.settle";
const RESTART: &str = "keel.restart";

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

struct Unit(String);

#[async_trait]
impl ComponentServices for Unit {
    fn names(&self) -> Vec<String> {
        vec![self.0.clone()]
    }

    async fn look(&self, _: Call<()>) -> Result<Vec<ServiceNow>> {
        Ok(vec![ServiceNow {
            name: self.0.clone(),
            running: true,
            enabled: Some(true),
        }])
    }

    async fn bring(
        &self,
        _: Call<()>,
        _: ServiceTarget,
        _: &[String],
    ) -> Result<Vec<ServiceOutcome>> {
        Ok(Vec::new())
    }
}

struct Engine;

#[async_trait]
impl ComponentPrograms for Engine {
    async fn list(&self, _: &Call<()>) -> Result<Vec<ProgramNow>> {
        Ok(vec![ProgramNow {
            id: "podman".to_owned(),
            title: "Podman".to_owned(),
            state: ProgramState::Partial,
            version: None,
            note: None,
            open: None,
            count: None,
            removal: None,
        }])
    }
}

static YARD: ModuleDef = ModuleDef {
    id: "yard",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: |r: &mut Registrar| {
        for name in ["yard.lift.list", "yard.gate.list", "yard.port.list"] {
            r.function(
                function::<Nothing, Nothing>(name)
                    .kind(Kind::Get)
                    .level(Level::Admin)
                    .unowned()
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            );
        }
        let part = |name: &str| {
            ComponentDef::new(&format!("yard.{name}"), &format!("yard.component.{name}"))
                .switch("yard.component.keeps", Unit(name.to_owned()))
        };
        r.contribute(part("lift").order(10).installs(&["podman"]))
            .contribute(part("gate").order(20))
            .contribute(
                part("port")
                    .order(30)
                    .needs(["yard.gate"])
                    .programs(Engine)
                    .installs(&["podman"])
                    .restarts_if(|| true),
            )
            .contribute(
                ComponentDef::new("yard.hook", "yard.component.hook")
                    .order(40)
                    .pause("yard.component.keeps")
                    .warns("yard.component.warns")
                    .installs(&["podman"]),
            )
            .i18n("en", EN);
        Ok(())
    },
};

static BUNDLE: ProductManifest = bundle(&[&YARD], None);

static KIT: ProductManifest = bundle(
    &[&YARD],
    Some(ProductSetup {
        programs: &["podman"],
        through: &CRANE,
        tell: |_| SetupWords::default(),
    }),
);

const fn bundle(
    modules: &'static [&'static ModuleDef],
    setup: Option<ProductSetup>,
) -> ProductManifest {
    ProductManifest {
        id: "yard",
        name: "yard.brand",
        version: "0.1.0",
        api: keel_types::DESCRIPTOR_VERSION,
        brand: Brand {
            logo: "yard.logo",
            hue: 30,
            chroma: 0.12,
        },
        modules,
        companion: false,
        bridges: &[],
        menu: &[],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &[],
        i18n: &[],
        assets: &[],
        setup,
    }
}

fn pick(ids: &[&str]) -> Value {
    json!({ "ids": ids })
}

async fn yard() -> Bench {
    let composition = Composition::new()
        .module(&TASKS)
        .module(&CRANE)
        .product(&BUNDLE)
        .enabled(["yard"]);
    let bench = bench_of(composition).await;
    bench.data(OFF, pick(&["yard.lift"])).await;
    bench
}

async fn press(bench: &Bench) -> (Id, TaskSpec) {
    let answer = bench.data(ON, pick(&["yard.lift"])).await;
    let task = bench.crane.queued(SETUP).pop().expect("the task is queued");
    let expected = json!({ "ids": ["yard.lift"], "changed": false, "task": { "id": task.0 } });
    assert_eq!(answer, expected);
    task
}

async fn row(bench: &Bench) -> [Value; 3] {
    row_of(bench, "yard.lift").await
}

async fn row_of(bench: &Bench, id: &str) -> [Value; 3] {
    let page = bench.data(LIST, json!({})).await;
    let rows = page["data"].as_array().expect("the rows");
    let row = rows.iter().find(|row| row["id"] == id).expect("the row");
    ["state", "installs", "taskId"].map(|key| row[key].clone())
}

#[tokio::test]
async fn one_press_installs_what_is_missing_then_turns_the_component_on_and_starts_its_services() {
    let bench = yard().await;
    assert_eq!(row(&bench).await, [json!("off"), json!(true), Value::Null]);
    assert_eq!(
        bench.data(ON_PREVIEW, pick(&["yard.lift"])).await,
        json!({
            "title": "Turn on Lift",
            "items": ["Will be installed: Lift. 31 MB to download, 118 MB on the disk", "At the end the services start, and from then on they start with the server"]
        })
    );
    let task = press(&bench).await;
    assert_eq!(press(&bench).await.0, task.0);
    assert_eq!(bench.crane.queued(SETUP).len(), 1);
    let scope = Scope::Functions(vec![SETUP.to_owned()]);
    assert_eq!((&task.1.principal.scope, task.1.resumable), (&scope, true));
    let installing = [json!("installing"), Value::Null, json!(task.0)];
    assert_eq!(row(&bench).await, installing);
    for (func, ids) in [
        (OFF, &["yard.lift"][..]),
        (ON, &["yard.lift", "yard.port"][..]),
    ] {
        let (key, params) = bench.refusal(func, pick(ids)).await;
        assert_eq!(key, "keel.product.error.installing", "{func}");
        assert_eq!(params["task"], json!(task.0), "{func}");
    }

    let settles = bench.crane.queued(SETTLE).len();
    let done = bench.run(&task, None).await.0.expect("the component is on");
    assert_eq!(done["changed"], json!(true));
    assert_eq!(row(&bench).await, [json!("on"), Value::Null, Value::Null]);
    let queued = bench.crane.queued(SETTLE);
    assert_eq!(queued.len(), settles + 1);
    let raise = json!({ "ids": ["yard.lift"], "raise": true });
    assert_eq!(queued.last().map(|(_, spec)| &spec.params), Some(&raise));

    bench.data(OFF, pick(&["yard.lift"])).await;
    let answer = bench.data(ON, pick(&["yard.lift"])).await;
    assert_eq!(
        (&answer["changed"], &answer["task"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(bench.crane.queued(SETUP).len(), 1);
    bench.finish().await;
}

#[tokio::test]
async fn a_program_that_only_waits_to_be_prepared_is_not_named_among_what_is_installed() {
    let bench = yard().await;
    let both = pick(&["yard.lift", "yard.port"]);
    let named = "Will be installed: Podman. 31 MB to download, 118 MB on the disk";
    let window = bench.data(ON_PREVIEW, both.clone()).await;
    assert_eq!(window["items"][0], json!(named));
    bench.crane.inner().unprepared = true;
    let window = bench.data(ON_PREVIEW, both).await;
    let starts = "At the end the services start, and from then on they start with the server";
    let restart = "At the end the panel restarts. This takes a few seconds, and you stay signed in";
    assert_eq!(window["items"], json!([starts, restart]));
    press(&bench).await;
    bench.finish().await;
}

#[tokio::test]
async fn a_part_without_services_promises_no_start_of_them_and_says_what_it_warns_of() {
    let bench = yard().await;
    bench.crane.inner().unprepared = true;
    let hook = pick(&["yard.hook"]);
    bench.data(OFF, hook.clone()).await;
    let window = bench.data(ON_PREVIEW, hook).await;
    assert_eq!(window["items"], json!(["Old ropes stop holding"]));
    bench.finish().await;
}

#[tokio::test]
async fn a_part_tells_a_refusal_of_its_program_in_its_own_words_and_the_others_in_the_common_ones()
{
    let bench = yard().await;
    bench.data(OFF, pick(&["yard.hook"])).await;
    let common = "the server is not ready for it: choose one";
    let own = "the yard has two doors, close one and turn the part on again: choose one";
    for (id, name, key, reason) in [
        ("yard.hook", "Hook", "two_doors", own),
        ("yard.hook", "Hook", "no_door", common),
        ("yard.lift", "Lift", "two_doors", common),
    ] {
        bench.crane.inner().refusal = Some(ProgramRefusal {
            key: key.to_owned(),
            detail: Some("choose one".to_owned()),
        });
        let window = bench.data(ON_PREVIEW, pick(&[id])).await;
        let told = json!(format!("{name} cannot be turned on: {reason}"));
        assert_eq!(
            (&window["refused"], &window["banner"]),
            (&json!(true), &told)
        );
        bench.data(ON, pick(&[id])).await;
        let task = bench.crane.queued(SETUP).pop().expect("the task is queued");
        let refused = bench.run(&task, None).await.0.expect_err(key);
        assert_eq!(refused.params()["reason"], json!(reason), "{id} {key}");
    }
    bench.finish().await;
}

#[tokio::test]
async fn a_component_whose_programs_need_it_restarts_the_panel_once_it_is_on_and_says_so_before() {
    let bench = yard().await;
    let port = pick(&["yard.port"]);
    bench.data(OFF, port.clone()).await;
    let window = bench.data(ON_PREVIEW, port.clone()).await;
    let restart = "At the end the panel restarts. This takes a few seconds, and you stay signed in";
    assert_eq!(window["items"][2], json!(restart));
    let lift = press(&bench).await;
    bench.data(ON, port).await;
    let port = bench.crane.queued(SETUP).pop().expect("the port is queued");
    for (task, restarts) in [(lift, 0), (port, 1)] {
        bench.run(&task, None).await.0.expect("the component is on");
        assert_eq!(bench.crane.queued(RESTART).len(), restarts);
    }
    let (_, spec) = bench.crane.queued(RESTART).remove(0);
    assert_eq!(spec.params["reason"], json!("component on yard.port"));
    let scope = Scope::Functions(vec![RESTART.to_owned()]);
    assert_eq!(spec.principal.scope, scope);
    bench.finish().await;
}

#[tokio::test]
async fn a_loaded_product_restarts_the_panel_when_a_component_of_its_programs_waits_for_it() {
    let composition = Composition::new()
        .module(&TASKS)
        .product(&KIT)
        .enabled(["yard"]);
    let bench = bench_of(composition).await;
    let id = json!({ "id": "yard" });
    let window = bench.data("keel.product.enable_preview", id.clone()).await;
    let restart = "At the end the panel restarts. This takes a few seconds, and you stay signed in";
    assert_eq!(window["items"], json!([restart]));
    bench.data("keel.product.enable", id).await;
    let task = bench.crane.queued("keel.product.setup").pop();
    let task = task.expect("the task is queued");
    let done = bench.run(&task, None).await.0.expect("the product is on");
    assert_eq!(done["restart"], json!(true));
    assert_eq!(bench.crane.queued(RESTART).len(), 1);
    bench.finish().await;
}

#[tokio::test]
async fn turning_a_product_on_leaves_the_program_of_components_that_are_off_alone() {
    let composition = Composition::new()
        .module(&TASKS)
        .product(&KIT)
        .enabled(Vec::<String>::new());
    let bench = bench_of(composition).await;
    let id = json!({ "id": "yard" });
    let cases: [(&[&str], &[&str]); 2] = [
        (&["yard.lift"], &["preview"]),
        (&["yard.lift", "yard.gate", "yard.hook"], &[]),
    ];
    for (off, asked) in cases {
        let entry = json!({ "at": "2026-12-25T10:00:00Z", "by": "olga", "mode": "stopped" });
        let record: Value = off
            .iter()
            .map(|id| ((*id).to_owned(), entry.clone()))
            .collect();
        let stored = format!(
            "INSERT INTO keel_kv (key, value) VALUES ('components', '{record}') \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value RETURNING key"
        );
        bench.database.rows(&stored).await;
        bench.data("keel.product.enable_preview", id.clone()).await;
        assert_eq!(bench.crane.asked(), asked, "{off:?}");
    }
    bench.data("keel.product.enable", id).await;
    let task = bench.crane.queued("keel.product.setup").pop();
    let task = task.expect("the task is queued");
    let done = bench.run(&task, None).await.0.expect("the product is on");
    assert_eq!(done["changed"], json!(true));
    assert!(bench.crane.asked().is_empty());
    bench.finish().await;
}

#[tokio::test]
async fn a_failed_installation_leaves_the_component_off_with_the_reason_until_the_next_press() {
    let bench = yard().await;
    let settle = bench.crane.queued(SETTLE).pop().expect("the services stop");
    bench.run(&settle, None).await.0.expect("nothing answers");
    for step in ["start", "follow"] {
        bench.crane.inner().fails = Some(step);
        let task = press(&bench).await;
        bench.run(&task, None).await.0.expect_err(step);
        let failed = [json!("failed"), json!(true), json!(task.0)];
        assert_eq!(row(&bench).await, failed, "{step}");
        let page = bench.data(LIST, json!({})).await;
        let running = json!("Off, lift is still running");
        assert_eq!(page["data"][0]["stateText"], running, "{step}");
        let notice = &page["notice"];
        assert_eq!(notice["title"], json!("Lift was not turned on"));
        assert_eq!(notice["open"]["params"]["id"], json!(task.0));
        let text = notice["text"].as_str().expect("the reason");
        assert!(text.starts_with("Reason: "), "{text}");
    }
    bench.crane.inner().fails = None;
    let task = press(&bench).await;
    bench.run(&task, None).await.0.expect("the repeat succeeds");
    assert_eq!(row(&bench).await[0], json!("on"));
    assert_eq!(bench.data(LIST, json!({})).await["notice"], Value::Null);
    bench.finish().await;
}

#[tokio::test]
async fn a_component_with_nothing_to_install_is_held_while_its_neighbour_installs_and_bears_no_mark_of_it()
 {
    let bench = yard().await;
    bench.data(OFF, pick(&["yard.gate"])).await;
    let pair = pick(&["yard.gate", "yard.port"]);
    bench.crane.inner().fails = Some("follow");
    let answer = bench.data(ON, pair.clone()).await;
    let task = bench.crane.queued(SETUP).pop().expect("the task is queued");
    assert_eq!(answer["task"]["id"], json!(task.0));
    assert_eq!(bench.data(ON, pair).await, answer);
    bench.run(&task, None).await.0.expect_err("the port fails");
    let off = [json!("off"), Value::Null, Value::Null];
    assert_eq!(row_of(&bench, "yard.gate").await, off);

    let answer = bench.data(ON, pick(&["yard.gate"])).await;
    assert_eq!(
        (&answer["changed"], &answer["task"]),
        (&json!(true), &Value::Null)
    );
    let on = [json!("on"), Value::Null, Value::Null];
    assert_eq!(row_of(&bench, "yard.gate").await, on);
    let left = [json!("unfinished"), json!(true), json!(task.0)];
    assert_eq!(row_of(&bench, "yard.port").await, left);

    bench.data(ON, pick(&["yard.port"])).await;
    let task = bench
        .crane
        .queued(SETUP)
        .pop()
        .expect("the port is repeated");
    let (key, params) = bench.refusal(OFF, pick(&["yard.gate"])).await;
    assert_eq!(key, "keel.product.error.installing");
    assert_eq!(
        (&params["name"], &params["task"]),
        (&json!("Port"), &json!(task.0))
    );
    bench.finish().await;
}

fn offered<'a>(actions: &'a [Action], rows: &[&Value]) -> Vec<&'a Action> {
    let shown = |action: &Action, row: &Value| {
        let fields = row.as_object().expect("a row").clone();
        let context = Context {
            fields,
            ..Context::default()
        };
        let hidden = action.hidden_if.as_ref().expect("a rule");
        !hidden.eval(&context).expect("the rule reads the row")
    };
    actions
        .iter()
        .filter(|action| rows.iter().all(|row| shown(action, row)))
        .collect()
}

#[tokio::test]
async fn one_turn_on_fits_a_row_and_any_selection_and_opens_the_window_only_to_install() {
    let bench = yard().await;
    bench.data(OFF, pick(&["yard.gate"])).await;
    let registry = bench.kernel.registry();
    let list = registry.function(LIST).expect("the list");
    let ui = list.descriptor().ui.as_ref().expect("the screen");
    let turn_on: Vec<Action> = ui
        .actions
        .iter()
        .filter(|action| action.function.as_deref() == Some(ON))
        .cloned()
        .collect();
    for action in &turn_on {
        let own = format!("keel.component.action.{}", action.id);
        let caption = action.label.as_deref().unwrap_or(&own);
        assert_eq!(caption, "keel.component.action.on", "{}", action.id);
    }
    let page = bench.data(LIST, json!({})).await;
    let rows = page["data"].as_array().expect("the rows");
    let of = |id: &str| rows.iter().find(|row| row["id"] == id).expect("the row");
    let (lift, gate) = (of("yard.lift"), of("yard.gate"));
    for (selected, window) in [
        (vec![gate], false),
        (vec![lift], true),
        (vec![lift, gate], true),
    ] {
        let fitting = offered(&turn_on, &selected);
        let pressed = fitting.first().expect("one Turn on is enabled");
        assert_eq!(pressed.confirm.is_some(), window, "{}", pressed.id);
    }
    for row in [lift, gate] {
        let in_menu = offered(&turn_on, &[row])
            .into_iter()
            .filter(|action| ui.row_actions.contains(&action.id))
            .count();
        assert_eq!(in_menu, 1, "{}", row["id"]);
    }
    bench.finish().await;
}

#[tokio::test]
async fn what_the_server_forbids_or_another_component_lacks_is_said_before_anything_changes() {
    let bench = yard().await;
    bench.data(OFF, pick(&["yard.gate"])).await;
    for func in [ON, ON_PREVIEW] {
        let (key, params) = bench.refusal(func, pick(&["yard.port"])).await;
        assert_eq!(key, "keel.component.error.needs", "{func}");
        assert_eq!(params["component"], json!("yard.gate"), "{func}");
    }
    assert!(bench.crane.queued(SETUP).is_empty());

    bench.crane.inner().missing = Some(ProgramPolicy {
        key: "software.deny".to_owned(),
        add: Vec::new(),
        remove: vec!["podman".to_owned()],
    });
    let window = bench.data(ON_PREVIEW, pick(&["yard.lift"])).await;
    assert_eq!(window["refused"], json!(true));
    let banner = window["banner"].as_str().expect("the reason");
    assert!(
        banner.starts_with("Lift cannot be turned on: root forbade podman on this server"),
        "{banner}"
    );
    let task = press(&bench).await;
    bench.crane.asked();
    let refused = bench.run(&task, None).await.0.expect_err("refused");
    assert_eq!(refused.key(), "keel.product.error.refused");
    assert_eq!(bench.crane.asked(), ["preview"]);
    assert_eq!(row(&bench).await[0], json!("failed"));
    bench.finish().await;
}
