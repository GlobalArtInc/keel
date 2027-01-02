use keel::prelude::*;
use keel::types::Scope;
use keel_testkit::{Who, tokio};

use crate::apps::{
    DETAIL, DOMAIN, GET, IMAGES, LIST, PULL, Stand, WAIT, detail, ended_with, healthy,
};
use crate::apps_again::digest;
use crate::publications::waits;
use crate::support::{Answer, rows, running};
use crate::{data, run};

const CATALOG: &str = "containers.app.catalog";
const PANEL_CATALOG: &str = "hosting.app.catalog";
const SHARED: [&str; 7] = [
    "id", "name", "category", "version", "website", "license", "disk",
];
const REMOVE: &str = "containers.app.remove";
const ORDERED: &str = "SELECT options ->> 'ordered' FROM containers_app";

impl Stand {
    async fn card(&self, app: &Value) -> Value {
        data(&self.harness, GET, json!({ "id": app["id"] })).await
    }

    async fn card_of(&self, masks: &[&str], app: &Value) -> Value {
        let mut token = self.harness.principal(Who::Admin).clone();
        token.scope = Scope::Functions(masks.iter().map(|mask| (*mask).to_owned()).collect());
        let pick = json!({ "id": app["id"] });
        let reply = self.harness.call_as_principal(&token, GET, pick).await;
        assert!(reply.error().is_none(), "{:?}", reply.error());
        reply.data().expect("data").clone()
    }

    async fn told_removal(&self, app: &Value) -> [Value; 2] {
        let shown = self.card(app).await["removal"].clone();
        let listed = data(&self.harness, LIST, json!({})).await;
        [shown, listed["data"][0]["removal"].clone()]
    }

    async fn certificate_of(&self, app: &Value) -> [Value; 2] {
        let certificate = self.card(app).await["certificate"].clone();
        ["state", "until"].map(|name| certificate[name].clone())
    }

    async fn set(&self, assignment: &str) {
        let sql = format!("UPDATE containers_app SET {assignment}");
        run(self.harness.db(), &sql).await;
    }
}

fn common(apps: &Value, limit: impl Fn(&Value) -> u64) -> Vec<Value> {
    let apps = apps.as_array().expect("the applications");
    let mut told: Vec<Value> = apps
        .iter()
        .map(|app| {
            let mut kept = json!({
                "memory": {
                    "least": app["memory"]["least"],
                    "advised": app["memory"]["advised"],
                    "limit": limit(app),
                },
            });
            for name in SHARED {
                kept[name] = app[name].clone();
            }
            kept
        })
        .collect();
    told.sort_by_key(|app| app["id"].to_string());
    told
}

#[tokio::test]
async fn the_panel_lists_the_applications_as_the_catalogue_of_the_containers_tells_them() {
    let stand = Stand::new().await;
    let offered = data(&stand.harness, CATALOG, json!({})).await;
    let listed = data(&stand.harness, PANEL_CATALOG, json!({})).await;
    let told = common(&offered, |app| {
        let limits = app["limits"].as_array().expect("the limits");
        limits.iter().filter_map(|one| one["memory"].as_u64()).sum()
    });
    let shown = common(&listed["apps"], |app| {
        app["memory"]["limit"].as_u64().expect("the limit")
    });
    assert_eq!(shown, told);
    stand.harness.finish().await;
}

#[tokio::test]
async fn the_catalogue_tells_the_memory_limit_of_every_service() {
    let stand = Stand::new().await;
    let offers = data(&stand.harness, CATALOG, json!({})).await;
    let offers = offers.as_array().expect("the applications");
    let wordpress = offers.iter().find(|one| one["id"] == json!("wordpress"));
    assert_eq!(
        wordpress.expect("the application")["limits"],
        json!([{ "service": "db", "memory": 512 }, { "service": "web", "memory": 768 }])
    );
    stand.harness.finish().await;
}

#[tokio::test]
async fn an_installation_tells_its_stage_and_the_operation_only_while_a_stack_is_applied() {
    let stand = Stand::new().await;
    stand.agent.answers(PULL, running());
    stand.agent.answers(WAIT, running());
    let begun = stand.install().await;
    stand.waits_for(WAIT).await;
    stand.stands("installing setup").await;
    let operation = json!({ "id": rows(&stand.harness, ORDERED).await[0] });

    let shown = stand.card(&begun).await;
    assert_eq!(shown["stage"], json!("download"));
    assert_eq!(shown["operation"], operation);
    assert_eq!(shown["installedAt"], Value::Null);
    let masked = stand.card_of(&["containers.app.*"], &begun).await;
    assert_eq!(masked["operation"], Value::Null);
    let masks = ["containers.app.*", "containers.stack.get"];
    let masked = stand.card_of(&masks, &begun).await;
    assert_eq!(masked["operation"], operation);

    let image = json!({
        "id": "sha256:5", "tags": [], "digests": [format!("gitea/gitea@{}", digest())],
        "created": 0, "size": 500, "used_by": [],
    });
    for answer in [
        Answer::Fails("host.error.op"),
        Answer::Silent,
        Answer::Gives(json!([image])),
    ] {
        stand.agent.answers(IMAGES, answer);
        assert_eq!(stand.card(&begun).await["stage"], json!("prepare"));
    }

    for (state, step, is_set_up, stage, is_told) in [
        ("installing", "prepare", false, "check", false),
        ("installing", "setup", true, "start", true),
        ("installing", "start", true, "start", true),
        ("installing", "publish", true, "open", false),
        ("running", "done", true, "done", false),
        ("failed", "setup", false, "prepare", false),
        ("removing", "start", true, "start", false),
    ] {
        let assignment = format!("state = '{state}', step = '{step}', setup_done = {is_set_up}");
        stand.set(&assignment).await;
        let shown = stand.card(&begun).await;
        assert_eq!(shown["stage"], json!(stage), "{state} {step}");
        let wanted = if is_told { &operation } else { &Value::Null };
        assert_eq!(&shown["operation"], wanted, "{state} {step}");
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn an_installed_application_tells_its_moment_its_record_and_its_certificate() {
    let stand = Stand::new().await;
    let begun = stand.install().await;
    stand.stands("running done").await;

    let shown = stand.card(&begun).await;
    assert!(shown["installedAt"].is_string(), "{shown}");
    assert_eq!(shown["stage"], json!("done"));
    assert_eq!(shown["operation"], Value::Null);
    assert_eq!(shown["dnsRecord"], json!(false));
    assert_eq!(
        stand.certificate_of(&begun).await,
        [json!("none"), Value::Null]
    );

    stand
        .set("options = jsonb_set(options, '{dnsRecord}', 'true')")
        .await;
    assert_eq!(stand.card(&begun).await["dnsRecord"], json!(true));
    stand.set("installed_at = NULL").await;
    assert_eq!(stand.card(&begun).await["dnsRecord"], json!(false));

    let certificate = format!(
        "INSERT INTO hosting_certificate (id, account_id, site_id, domain, kind, state, not_after, created_at, updated_at) SELECT 'c', account_id, id, domain, 'acme', 'active', '2026-03-01T00:00:00Z', now(), now() FROM hosting_site WHERE domain = '{DOMAIN}'"
    );
    run(stand.harness.db(), &certificate).await;
    assert_eq!(
        stand.certificate_of(&begun).await,
        ["issued", "2026-03-01T00:00:00Z"]
    );
    let masked = stand.card_of(&["containers.app.*"], &begun).await;
    assert_eq!(masked["certificate"], Value::Null);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_failed_installation_tells_of_no_removal() {
    let stand = Stand::new().await;
    stand
        .agent
        .answers(DETAIL, detail(ended_with(2), healthy()));
    let begun = stand.install().await;
    stand.stands("failed setup").await;
    assert_eq!(stand.told_removal(&begun).await, [Value::Null, Value::Null]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_removal_that_is_underway_or_failed_tells_what_becomes_of_the_data() {
    let stand = Stand::new().await;
    let begun = stand.install().await;
    stand.stands("running done").await;
    let keep = json!({ "id": begun["id"], "data": false });
    let removal = data(&stand.harness, REMOVE, keep).await;
    waits(&stand.harness, &stand.agent).await;
    assert_eq!(stand.told_removal(&begun).await, ["keep", "keep"]);

    let task = json!({ "id": removal["task"]["id"] });
    data(&stand.harness, "task.cancel", task).await;
    stand.stands("failed done").await;
    assert_eq!(stand.told_removal(&begun).await, ["keep", "keep"]);
    stand.set("state = 'kept'").await;
    assert_eq!(stand.told_removal(&begun).await, [Value::Null, Value::Null]);
    stand.set("state = 'failed'").await;

    let erase = json!({ "id": begun["id"], "data": true, "confirm": DOMAIN });
    data(&stand.harness, REMOVE, erase).await;
    assert_eq!(stand.told_removal(&begun).await, ["data", "data"]);
    stand.harness.finish().await;
}
