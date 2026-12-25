use std::time::Duration;

use keel_kernel::components::{ComponentState, Switches};
use keel_sdk::Registrar;
use keel_sdk::prelude::*;
use keel_testkit::{Harness, Who, tokio};
use serde_json::json;

const EN: &str = r#"{ "yard": { "brand": "Yard", "component": { "title": "Part" } } }"#;
const STORED: &str = "SELECT value::text FROM keel_kv WHERE key = 'components'";

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Turn {
    ids: Vec<String>,
    off: bool,
    #[serde(default)]
    fail: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Turned {
    changed: Vec<String>,
}

static YARD: ModuleDef = ModuleDef {
    id: "yard",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: yard_init,
};

fn part(id: &str) -> ComponentDef {
    ComponentDef::new(id, "yard.component.title")
}

fn yard_init(r: &mut Registrar) -> Result<()> {
    for name in ["yard.site.touch", "yard.ftp.touch", "yard.mail.touch"] {
        r.function(
            function::<Nothing, Nothing>(name)
                .kind(Kind::Action)
                .mode(Mode::Read)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        );
    }
    r.function(
        function::<Turn, Turned>("yard.turn")
            .kind(Kind::Action)
            .level(Level::Admin)
            .unowned()
            .handler(|call: Call<Turn>| async move {
                let switches = call.require::<Switches>()?;
                let params = call.params();
                let changed = if params.off {
                    switches.turn_off(&call, &params.ids).await
                } else {
                    switches.turn_on(&call, &params.ids).await
                }
                .map_err(|error| {
                    KeelError::conflict("yard.refused").param("reason", error.to_string())
                })?;
                if params.fail {
                    return Err(KeelError::conflict("yard.failed"));
                }
                Ok(Turned { changed })
            }),
    )
    .contribute(part("yard.site"))
    .contribute(part("yard.ftp").needs(["yard.site"]))
    .contribute(part("yard.mail"))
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
    bridges: &[],
    menu: &[],
    levels: LevelLabels {
        labels: &[],
        disabled: &[],
    },
    account_kinds: &["user"],
    i18n: &[],
    assets: &[],
};

fn off(harness: &Harness) -> Vec<String> {
    harness.registry().components().off().into_iter().collect()
}

async fn settled(harness: &Harness, expected: &[&str]) {
    for _ in 0..100 {
        if off(harness) == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(off(harness), expected);
}

async fn turn(harness: &Harness, params: Value) -> std::result::Result<Value, (String, Value)> {
    let reply = harness.call(Who::Admin, "yard.turn", params).await;
    match reply.error() {
        Some(error) => Err((error.key.clone(), json!(error.params))),
        None => Ok(reply.data().expect("the data")["changed"].clone()),
    }
}

#[tokio::test]
async fn a_commit_replaces_the_state_a_rollback_leaves_it_and_the_next_start_reads_it() {
    let harness = Harness::new().product(&PRODUCT).boot().await;
    assert!(off(&harness).is_empty());

    let ids = json!(["yard.site"]);
    assert_eq!(
        turn(&harness, json!({ "ids": ids, "off": true })).await,
        Ok(ids.clone())
    );
    settled(&harness, &["yard.ftp", "yard.site"]).await;
    let stored: Value =
        serde_json::from_str(&harness.database().rows(STORED).await[0]).expect("a document");
    let record = &stored["yard.site"];
    assert_eq!(
        record["by"],
        json!(harness.principal(Who::Admin).login),
        "{stored}"
    );
    assert!(record["at"].is_string(), "{stored}");
    assert_eq!(stored.as_object().map(|stored| stored.len()), Some(1));

    let failed = turn(&harness, json!({ "ids": ids, "off": false, "fail": true })).await;
    assert_eq!(failed.unwrap_err().0, "yard.failed");
    assert_eq!(
        turn(&harness, json!({ "ids": ["yard.mail"], "off": true })).await,
        Ok(json!(["yard.mail"]))
    );
    settled(&harness, &["yard.ftp", "yard.mail", "yard.site"]).await;

    for (ids, reason) in [
        (
            json!(["yard.ftp"]),
            "the component yard.ftp needs yard.site, which is turned off",
        ),
        (
            json!(["yard.gone"]),
            "no module declares the component yard.gone",
        ),
    ] {
        let refused = turn(&harness, json!({ "ids": ids, "off": false })).await;
        assert_eq!(
            refused,
            Err(("yard.refused".to_owned(), json!({ "reason": reason })))
        );
    }

    let database = harness.stop().await;
    let harness = Harness::new()
        .product(&PRODUCT)
        .database(database)
        .boot()
        .await;
    assert_eq!(off(&harness), ["yard.ftp", "yard.mail", "yard.site"]);
    let states = harness
        .registry()
        .components()
        .states(harness.db())
        .await
        .expect("the states");
    assert_eq!(states["yard.mail"], ComponentState::Off);
    assert_eq!(
        states["yard.ftp"],
        ComponentState::OffWith("yard.site".to_owned())
    );
    assert_eq!(
        turn(&harness, json!({ "ids": ids, "off": false })).await,
        Ok(ids)
    );
    settled(&harness, &["yard.mail"]).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_unreadable_state_refuses_the_start_and_says_why() {
    let harness = Harness::new().product(&PRODUCT).boot().await;
    let database = harness.stop().await;
    database
        .rows("INSERT INTO keel_kv (key, value) VALUES ('components', '[]') RETURNING key")
        .await;
    let refused = Harness::new()
        .product(&PRODUCT)
        .database(database.handle())
        .try_boot()
        .await
        .map(drop)
        .expect_err("the start is refused");
    assert!(
        refused
            .to_string()
            .contains("keel_kv holds an unreadable components value"),
        "{refused}"
    );
    database.finish().await;
}
