use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keel_sdk::prelude::*;
use keel_sdk::system::{Caller, CallerOptions};
use keel_sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use keel_testkit::{Harness, Who, tokio};
use serde_json::json;

const EN: &str = r#"{ "yard": {
    "brand": "Yard",
    "menu": { "sites": "Sites", "ftp": "FTP accounts" },
    "ftp": { "component": { "program": { "vsftpd": "Serves the accounts" } } },
    "component": {
        "site": "Web server", "ftp": "FTP server", "keeps": "Accounts and files are kept.",
        "install": "Install", "modules": "{count} modules", "drop": "The FTP server is removed.",
        "accounts": "{count} accounts", "accounts_kept": "{count} FTP accounts keep working",
        "accounts_lost": "{count} FTP accounts can no longer sign in"
    }
} }"#;
const LIST: &str = "keel.component.list";
const ON: &str = "keel.component.on";
const OFF: &str = "keel.component.off";
const DROP: &str = "yard.ftp.drop";
const PURGE: &str = "yard.ftp.purge";
const PREVIEW: &str = "keel.component.preview";
const SETTLE: &str = "keel.component.settle";
const PATIENCE: Duration = Duration::from_secs(15);

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Default)]
struct Engine {
    unit: Mutex<Unit>,
    gate: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Unit {
    stopped: bool,
    disabled: bool,
    missing: bool,
    silent: bool,
    stuck: bool,
    asked: Vec<ServiceTarget>,
}

impl Engine {
    fn unit(&self) -> MutexGuard<'_, Unit> {
        self.unit.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> ServiceNow {
        let unit = self.unit();
        ServiceNow {
            name: "vsftpd".to_owned(),
            running: !unit.stopped,
            enabled: Some(!unit.disabled),
        }
    }
}

struct Vsftpd(Arc<Engine>);

#[async_trait]
impl ComponentServices for Vsftpd {
    fn names(&self) -> Vec<String> {
        vec!["vsftpd".to_owned()]
    }

    async fn look(&self, _: Call<()>) -> Result<Vec<ServiceNow>> {
        if self.0.unit().silent {
            return Err(KeelError::unavailable("yard.error.silent"));
        }
        if self.0.unit().missing {
            return Ok(Vec::new());
        }
        Ok(vec![self.0.now()])
    }

    async fn bring(
        &self,
        _: Call<()>,
        target: ServiceTarget,
        _: &[String],
    ) -> Result<Vec<ServiceOutcome>> {
        self.0.unit().asked.push(target);
        let _open = self.0.gate.lock().await;
        let error = {
            let mut unit = self.0.unit();
            if unit.stuck {
                Some(KeelError::unavailable("yard.error.stuck").param("detail", "a job failed"))
            } else {
                unit.stopped = target == ServiceTarget::Stopped;
                unit.disabled = unit.stopped;
                None
            }
        };
        Ok(vec![ServiceOutcome {
            now: self.0.now(),
            error,
        }])
    }
}

struct Programs;

fn install(screen: &str) -> ProgramOpen {
    ProgramOpen {
        when: ProgramState::Absent,
        label_key: "yard.component.install".to_owned(),
        screen: screen.to_owned(),
    }
}

fn modules() -> ProgramOpen {
    ProgramOpen {
        when: ProgramState::Running,
        label_key: "yard.component.modules".to_owned(),
        screen: "yard.site.list".to_owned(),
    }
}

#[async_trait]
impl ComponentPrograms for Programs {
    fn opens(&self) -> Vec<ProgramOpen> {
        vec![
            install("yard.ftp.list"),
            ProgramOpen {
                when: ProgramState::Partial,
                ..install("yard.ftp.list")
            },
            install("yard.later.install"),
            modules(),
        ]
    }

    fn removals(&self) -> Vec<ProgramRemoval> {
        let removal = |function: &str, preview: Option<&str>| ProgramRemoval {
            function: function.to_owned(),
            confirm_key: "yard.component.drop".to_owned(),
            preview: preview.map(str::to_owned),
        };
        vec![
            removal(DROP, None),
            removal(PURGE, Some("yard.later.removal")),
        ]
    }

    async fn list(&self, _: &Call<()>) -> Result<Vec<ProgramNow>> {
        let program = |id: &str, state, version: Option<&str>, screen: Option<&str>| ProgramNow {
            id: id.to_owned(),
            title: id.to_owned(),
            state,
            version: version.map(str::to_owned),
            note: None,
            open: screen.map(install),
            count: None,
            removal: None,
        };
        Ok(vec![
            ProgramNow {
                open: Some(modules()),
                count: Some(6),
                removal: Some(ProgramTarget {
                    function: DROP.to_owned(),
                    id: "server-1".to_owned(),
                }),
                ..program("vsftpd", ProgramState::Running, Some("3.0.5"), None)
            },
            program("extra", ProgramState::Absent, None, Some("yard.ftp.list")),
            ProgramNow {
                removal: Some(ProgramTarget {
                    function: PURGE.to_owned(),
                    id: "server-2".to_owned(),
                }),
                ..program(
                    "later",
                    ProgramState::Unknown,
                    None,
                    Some("yard.later.install"),
                )
            },
        ])
    }
}

static YARD: ModuleDef = ModuleDef {
    id: "yard",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let engine = Arc::new(Engine::default());
    for (key, name) in [("sites", "yard.site.list"), ("ftp", "yard.ftp.list")] {
        r.function(
            function::<Nothing, Nothing>(name)
                .kind(Kind::Get)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .menu(
            MenuNode::new(&format!("monitor/yard-{key}"), name).label(&format!("yard.menu.{key}")),
        );
    }
    r.function(
        function::<Nothing, Nothing>(PURGE)
            .kind(Kind::Action)
            .level(Level::Admin)
            .unowned()
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
    );
    r.function(
        function::<Nothing, Nothing>(DROP)
            .kind(Kind::Action)
            .level(Level::Admin)
            .unowned()
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
    )
    .provide(engine.clone())
    .contribute(ComponentDef::new("yard.site", "yard.component.site").order(10))
    .contribute(
        ComponentDef::new("yard.ftp", "yard.component.ftp")
            .order(20)
            .needs(["yard.site"])
            .facts(|_| async { Ok(ComponentFacts::new().holds("yard.component.accounts", 4)) })
            .switch("yard.component.keeps", Vsftpd(engine))
            .programs(Programs),
    )
    .i18n("en", EN);
    Ok(())
}

static PRODUCT: ProductManifest = ProductManifest {
    id: "yard",
    name: "yard.brand",
    version: "0.1.0",
    api: keel_types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: "yard.logo",
        hue: 200,
        chroma: 0.1,
    },
    modules: &[&YARD],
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

struct Yard {
    harness: Harness,
    engine: Arc<Engine>,
}

impl Yard {
    async fn boot() -> Self {
        let harness = Harness::new().product(&PRODUCT).boot().await;
        let services = harness.registry().services();
        let engine = services.get::<Engine>().expect("the engine");
        Self { harness, engine }
    }

    async fn ask(&self, func: &str, params: Value) -> Value {
        let reply = self.harness.call(Who::Admin, func, params).await;
        assert!(reply.error().is_none(), "{func}: {:?}", reply.error());
        reply.data().expect("the data").clone()
    }

    async fn press(&self, func: &str) -> Value {
        self.ask(func, json!({ "ids": ["yard.ftp"] })).await
    }

    async fn page(&self) -> (Value, Value) {
        let page = self.ask(LIST, json!({})).await;
        let row = &page["data"][1];
        assert_eq!(row["id"], "yard.ftp");
        let shown = json!([
            row["state"],
            row["stateText"],
            row["startable"],
            row["stoppable"]
        ]);
        (shown, page["notes"].clone())
    }

    async fn settle(&self) -> Result<Value> {
        let services = self.harness.registry().services();
        let caller = services.get::<dyn Caller>().expect("the caller");
        caller
            .call(
                self.harness.principal(Who::Admin).clone(),
                SETTLE,
                json!({ "ids": ["yard.ftp"] }),
                CallerOptions::default(),
            )
            .await
    }

    async fn asked(&self, times: usize) {
        let started = Instant::now();
        while self.engine.unit().asked.len() != times {
            assert!(started.elapsed() < PATIENCE, "not asked {times} times");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn settled(&self, times: usize) {
        let started = Instant::now();
        let count = "SELECT count(*)::text FROM keel_outbox WHERE type = 'keel.component.settled'";
        while self.harness.database().rows(count).await != [times.to_string()] {
            assert!(started.elapsed() < PATIENCE, "not settled {times} times");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn a_part_stops_with_its_service_and_comes_back_with_it_and_the_last_press_wins() {
    let yard = Yard::boot().await;
    let pressed = json!({ "ids": ["yard.ftp"], "changed": true, "services": ["vsftpd"] });
    assert_eq!(yard.press(OFF).await, pressed);
    yard.settled(1).await;
    assert!(yard.engine.unit().stopped);
    let (row, notes) = yard.page().await;
    assert_eq!(row, json!(["off", null, true, false]));
    assert_eq!(notes, Value::Null);
    let hide = json!({ "ids": ["yard.ftp"], "hide": true });
    assert_eq!(
        yard.ask(OFF, hide).await,
        json!({ "ids": ["yard.ftp"], "changed": false })
    );
    assert_eq!(yard.page().await.0, row);

    assert_eq!(yard.press(ON).await, pressed);
    yard.settled(2).await;
    assert!(!yard.engine.unit().stopped);
    assert_eq!(yard.page().await.0, json!(["on", null, false, true]));

    for func in [OFF, ON, OFF] {
        yard.press(func).await;
    }
    yard.settled(5).await;
    assert!(yard.engine.unit().stopped);
    assert_eq!(yard.page().await.0, json!(["off", null, true, false]));
    yard.harness.finish().await;
}

#[tokio::test]
async fn a_service_that_does_not_follow_is_told_and_the_same_press_tries_again() {
    let yard = Yard::boot().await;
    yard.engine.unit().stuck = true;
    yard.press(OFF).await;
    yard.settled(1).await;
    assert_eq!(
        yard.page().await.0,
        json!(["off", "Off, vsftpd is still running", true, true])
    );
    let told = yard.ask(PREVIEW, json!({ "ids": ["yard.ftp"] })).await;
    assert_eq!(told["banner_status"], "warning");
    assert_eq!(told["option"], Value::Null);
    let failed = yard.settle().await.unwrap_err();
    assert_eq!(failed.key(), "keel.component.error.not_stopped");
    assert_eq!(failed.params()["services"], "vsftpd");

    yard.engine.unit().stuck = false;
    assert_eq!(yard.press(OFF).await["changed"], false);
    yard.settled(3).await;
    assert!(yard.engine.unit().stopped);

    yard.engine.unit().stuck = true;
    yard.press(ON).await;
    yard.settled(4).await;
    assert_eq!(
        yard.page().await.0,
        json!(["on", "On, vsftpd is stopped", true, true])
    );
    let failed = yard.settle().await.unwrap_err();
    assert_eq!(failed.key(), "keel.component.error.not_started");

    let params = json!({ "ids": ["yard.ftp"] });
    let outside = yard.harness.call(Who::Admin, SETTLE, params).await;
    assert_eq!(
        outside.error().expect("a refusal").key,
        "keel.error.internal_only"
    );
    yard.harness.finish().await;
}

#[tokio::test]
async fn a_service_that_does_not_answer_or_disagrees_only_about_the_next_start_is_told_apart() {
    let yard = Yard::boot().await;
    yard.engine.unit().silent = true;
    assert_eq!(
        yard.page().await.0,
        json!(["on", "On, the state of vsftpd is unknown", false, true])
    );
    yard.press(OFF).await;
    yard.settled(1).await;
    assert_eq!(
        yard.page().await.0,
        json!(["off", "Off, the state of vsftpd is unknown", true, true])
    );
    yard.engine.unit().silent = false;
    yard.engine.unit().disabled = false;
    assert_eq!(
        yard.page().await.0,
        json!([
            "off",
            "Off, vsftpd starts again with the server",
            true,
            true
        ])
    );
    yard.press(ON).await;
    yard.settled(2).await;
    yard.engine.unit().disabled = true;
    assert_eq!(
        yard.page().await.0,
        json!([
            "on",
            "On, vsftpd does not start with the server",
            true,
            true
        ])
    );
    yard.harness.finish().await;
}

#[tokio::test]
async fn a_part_on_its_way_says_so_and_a_hide_does_not_cancel_the_start_pressed_before_it() {
    let yard = Yard::boot().await;
    let closed = yard.engine.gate.lock().await;
    yard.press(OFF).await;
    yard.asked(1).await;
    assert_eq!(
        yard.page().await.0,
        json!(["off", "Stopping vsftpd", true, true])
    );
    yard.press(ON).await;
    yard.ask(OFF, json!({ "ids": ["yard.ftp"], "hide": true }))
        .await;
    drop(closed);
    yard.settled(2).await;
    let both = [ServiceTarget::Stopped, ServiceTarget::Running];
    assert_eq!(yard.engine.unit().asked, both);
    assert!(!yard.engine.unit().stopped);
    assert_eq!(yard.page().await.0, json!(["hidden", null, true, true]));

    yard.press(OFF).await;
    yard.settled(3).await;
    let closed = yard.engine.gate.lock().await;
    yard.press(ON).await;
    yard.asked(4).await;
    assert_eq!(
        yard.page().await.0,
        json!(["on", "Starting vsftpd", true, true])
    );
    drop(closed);
    yard.settled(4).await;
    assert_eq!(yard.page().await.0, json!(["on", null, false, true]));
    yard.harness.finish().await;
}

#[tokio::test]
async fn a_record_that_cannot_be_read_fails_the_task_and_no_service_is_touched() {
    let yard = Yard::boot().await;
    yard.harness
        .database()
        .rows("INSERT INTO keel_kv (key, value) VALUES ('components', '[]') RETURNING key")
        .await;
    let failed = yard.settle().await.unwrap_err();
    assert_eq!(failed.key(), "keel.component.error.unreadable");
    assert!(yard.engine.unit().asked.is_empty());
    yard.harness.finish().await;
}

#[tokio::test]
async fn a_hidden_part_keeps_its_service_until_it_is_turned_off_for_real() {
    let yard = Yard::boot().await;
    let hidden = json!(["hidden", null, true, true]);
    let band = json!([
        "FTP server is hidden, but vsftpd is still running. Turn it off to stop it, or leave it as it is."
    ]);
    yard.harness
        .database()
        .rows(
            r#"INSERT INTO keel_kv (key, value) VALUES ('components',
            '{ "yard.ftp": { "at": "2026-12-25T10:00:00Z", "by": "admin" } }') RETURNING key"#,
        )
        .await;
    assert_eq!(yard.page().await, (hidden.clone(), band.clone()));

    yard.press(ON).await;
    yard.settled(1).await;
    let hide = json!({ "ids": ["yard.ftp"], "hide": true });
    assert_eq!(
        yard.ask(OFF, hide).await,
        json!({ "ids": ["yard.ftp"], "changed": true })
    );
    assert_eq!(yard.page().await, (hidden, band));

    yard.press(ON).await;
    yard.settled(2).await;
    let site = json!({ "ids": ["yard.site"] });
    assert_eq!(
        yard.ask(OFF, site.clone()).await,
        json!({ "ids": ["yard.site"], "changed": true })
    );
    assert_eq!(
        yard.page().await.0,
        json!(["hidden", "Hidden with Web server", false, true])
    );
    yard.ask(ON, site).await;
    assert_eq!(yard.engine.unit().asked, [ServiceTarget::Running; 2]);

    yard.ask(OFF, json!({ "ids": ["yard.ftp"], "hide": true }))
        .await;
    assert_eq!(yard.press(OFF).await["changed"], true);
    yard.settled(3).await;
    assert!(yard.engine.unit().stopped);
    yard.harness.finish().await;
}

#[tokio::test]
async fn the_dialog_of_a_part_that_stops_counts_who_loses_it_and_of_a_hidden_one_stays_as_it_was() {
    let yard = Yard::boot().await;
    let preview = "keel.component.preview";
    let ftp = json!({ "ids": ["yard.ftp"] });
    let banner = "vsftpd stops now and stays stopped after a restart of the server. Accounts and files are kept.";
    assert_eq!(
        yard.ask(preview, ftp.clone()).await,
        json!({
            "title": "Turn off FTP server",
            "banner": banner,
            "banner_status": "warning",
            "text": "What this changes",
            "items": [
                "4 FTP accounts can no longer sign in",
                "The FTP accounts section leaves the menu for everyone",
                "Problems about it are no longer reported",
            ],
            "option": {
                "param": "hide",
                "label": "Only hide it, keep vsftpd running",
                "hint": "4 FTP accounts keep working",
                "content": {
                    "banner": "Nothing is stopped or deleted. 4 FTP accounts keep working. Turn it on again here at any time.",
                    "text": "Hidden from everyone in the menu, on the home page and in forms. Problems about them are no longer reported.",
                    "items": ["FTP accounts"],
                },
            },
        })
    );
    let site = json!({ "ids": ["yard.site"] });
    assert_eq!(
        yard.ask(preview, site.clone()).await["banner"],
        "Nothing is stopped or deleted. 4 FTP accounts keep working. Turn it on again here at any time."
    );
    for missing in [false, true] {
        *yard.engine.unit() = Unit {
            stopped: true,
            disabled: true,
            missing,
            ..Unit::default()
        };
        assert_eq!(
            yard.ask(preview, ftp.clone()).await["banner"],
            "Nothing is deleted. Turn it on again here at any time."
        );
        assert_eq!(
            yard.ask(preview, site.clone()).await["banner"],
            "Nothing is stopped or deleted. Turn it on again here at any time."
        );
    }
    *yard.engine.unit() = Unit::default();
    yard.ask(OFF, json!({ "ids": ["yard.ftp"], "hide": true }))
        .await;
    let again = yard.ask(preview, ftp).await;
    assert_eq!(again["banner"], banner);
    assert_eq!(
        again["items"],
        json!(["4 FTP accounts can no longer sign in"])
    );
    yard.harness.finish().await;
}

#[tokio::test]
async fn the_programs_of_a_part_stand_under_it_and_link_only_to_screens_that_exist() {
    let yard = Yard::boot().await;
    let page = yard.ask(LIST, json!({})).await;
    let program = |id: &str, more: Value| {
        let mut row = json!({
            "id": format!("yard.ftp:{id}"),
            "name": id,
            "icon": null,
            "sections": null,
            "facts": null,
            "needs": null,
            "blocked": false,
            "startable": false,
            "stoppable": false,
            "program": true,
        });
        if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
            row.extend(more.clone());
        }
        row
    };
    assert_eq!(page["total"], 5);
    assert_eq!(
        page["data"].as_array().map(|rows| rows[2..].to_vec()),
        Some(vec![
            program(
                "vsftpd",
                json!({
                    "state": "running", "sections": "Serves the accounts",
                    "facts": "3.0.5, 6 modules", "openScreen": "yard.site.list",
                    "removeId": "server-1", "removeWith": DROP,
                })
            ),
            program(
                "extra",
                json!({ "state": "absent", "facts": "Install", "openScreen": "yard.ftp.list" })
            ),
            program("later", json!({})),
        ])
    );
    let list = yard.harness.registry().function(LIST).expect("the list");
    let ui = list.descriptor().ui.as_ref().expect("the screen");
    let screens: Vec<&str> = ui
        .columns
        .iter()
        .flat_map(|column| &column.links)
        .filter_map(|link| link.screen.as_deref())
        .collect();
    assert_eq!(screens, ["yard.ftp.list", "yard.site.list"]);
    assert_eq!(
        ui.row_actions,
        ["on", "on_install", "off", "modules", "install", "remove"]
    );
    assert_eq!(ui.fixed_if, None);
    let install = ui
        .actions
        .iter()
        .find(|action| action.id == "install")
        .and_then(|action| action.hidden_if.as_ref())
        .expect("the condition of the installation");
    for (state, hidden) in [("absent", false), ("partial", false), ("running", true)] {
        let row = json!({ "fields": { "state": state, "openScreen": "yard.ftp.list" } });
        let row: keel_types::expr::Context = serde_json::from_value(row).expect("a row");
        assert_eq!(install.eval(&row).ok(), Some(hidden), "{state}");
    }
    let removal = yard
        .ask("keel.component.removal", json!({ "id": "server-1" }))
        .await;
    assert_eq!(removal["text"], "The FTP server is removed.");

    yard.ask(OFF, json!({ "ids": ["yard.ftp"], "hide": true }))
        .await;
    let page = yard.ask(LIST, json!({})).await;
    assert_eq!(
        page["data"][2],
        program(
            "vsftpd",
            json!({ "state": "running", "sections": "Serves the accounts", "facts": "3.0.5" })
        )
    );
    assert_eq!(
        page["data"][3],
        program("extra", json!({ "state": "absent" }))
    );
    yard.harness.finish().await;
}
