use std::fs;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::sdk::serde_json::{self, Map};
use keel::types::ErrorCode;
use keel_kernel::http::Projection;
use keel_testkit::{Harness, Who, tokio};

use crate::db_live::{Scene, by_server, postgres, server_of};
use crate::support::{Site, create, data, eventually, panel, rows, state_becomes};

const RECOMPUTE: &str = "hosting.database.recompute";
const OPTIONS: &str = "hosting.database.options";
const LIST: &str = "hosting.database.list";
const USER_LIST: &str = "hosting.database.user.list";
const USER_GET: &str = "hosting.database.user.get";
const UNASSIGNED: &str = "hosting.database.unassigned.list";
const COUNT: &str = "hosting.database.unassigned.count";
const ADOPT: &str = "hosting.database.adopt";
const SCREENS: [&str; 13] = [
    "hosting.database.adopt",
    "hosting.database.create",
    "hosting.database.list",
    "hosting.database.recompute",
    "hosting.database.server.create",
    "hosting.database.server.edit",
    "hosting.database.server.list",
    "hosting.database.unassigned.list",
    "hosting.database.user.create",
    "hosting.database.user.edit",
    "hosting.database.user.get",
    "hosting.database.user.list",
    "hosting.database.widget",
];

#[tokio::test]
async fn the_database_screens_match_their_snapshots_per_level() {
    let site = Site::new();
    let harness = panel(&site).await;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/panel/snapshots");
    for (who, level) in [
        (Who::Admin, "admin"),
        (Who::Reseller, "reseller"),
        (Who::A1, "user"),
    ] {
        let projection = Projection::new(harness.registry(), harness.principal(who));
        let mut shown = Map::new();
        for function in harness.registry().functions() {
            if SCREENS.contains(&function.name()) && projection.admit(function).is_ok() {
                shown.insert(
                    function.name().to_owned(),
                    serde_json::to_value(projection.project(function)).expect("a descriptor"),
                );
            }
        }
        let shown = format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(shown)).expect("json")
        );
        let file = dir.join(format!("database_screens.{level}.json"));
        if std::env::var_os("KEEL_UPDATE_SNAPSHOTS").is_some() {
            fs::create_dir_all(&dir).expect("the snapshot directory");
            fs::write(&file, &shown).expect("a snapshot written");
        }
        let kept = fs::read_to_string(&file).unwrap_or_default();
        assert!(
            kept == shown,
            "{} differs; rerun with KEEL_UPDATE_SNAPSHOTS=1 and review the diff",
            file.display()
        );
    }
    harness.finish().await;
}

async fn made(harness: &Harness, who: Who, function: &str, table: &str, params: Value) -> String {
    let reply = harness.call(who, function, params).await;
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    let sql = format!("SELECT state FROM {table} WHERE id = '{id}'");
    eventually(&format!("{table} {id} active"), async || {
        rows(harness, &sql).await == ["active"]
    })
    .await;
    id
}

async fn database(harness: &Harness, who: Who, name: &str) -> String {
    let params = json!({ "name": name });
    made(
        harness,
        who,
        "hosting.database.create",
        "hosting_database",
        params,
    )
    .await
}

async fn login(harness: &Harness, who: Who, name: &str, databases: &[&str]) -> String {
    let params = json!({ "name": name, "password": "long enough", "databases": databases });
    made(
        harness,
        who,
        "hosting.database.user.create",
        "hosting_database_user",
        params,
    )
    .await
}

fn values_of(choices: &Value) -> Vec<String> {
    choices
        .as_array()
        .expect("choices")
        .iter()
        .map(|choice| choice["label"].as_str().expect("a label").to_owned())
        .collect()
}

async fn narrowed(harness: &Harness, who: Who, values: Value) -> (Vec<String>, Vec<String>) {
    let reply = harness
        .call(
            who,
            RECOMPUTE,
            json!({ "values": values, "changed": "owner" }),
        )
        .await;
    let answer = data(&reply);
    assert_eq!(answer["values"], json!({ "existing": null, "rights": [] }));
    (
        values_of(&answer["options"]["rights"]),
        values_of(&answer["options"]["existing"]),
    )
}

#[tokio::test]
async fn the_forms_offer_the_logins_and_databases_of_the_chosen_owner_and_server_only() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    let amber = create(&harness, Who::A1, "amber").await;
    let bob = create(&harness, Who::A2, "bob").await;
    for user in [&alice, &amber, &bob] {
        state_becomes(&harness, user, "active").await;
    }
    let shop = database(&harness, Who::Admin, "hp_alice_shop").await;
    let blog = made(
        &harness,
        Who::Admin,
        "hosting.database.create",
        "hosting_database",
        json!({ "name": "hp_amber_blog", "owner": amber }),
    )
    .await;
    let theirs = database(&harness, Who::A2, "hp_bob_crm").await;
    let mine = login(&harness, Who::Admin, "hp_alice_app", &[&shop]).await;
    login(&harness, Who::A2, "hp_bob_app", &[&theirs]).await;

    let of_alice = narrowed(&harness, Who::Admin, json!({ "owner": alice })).await;
    assert_eq!(
        of_alice,
        (
            vec!["hp_alice_shop".to_owned()],
            vec!["hp_alice_app".to_owned()]
        )
    );
    let of_the_account = narrowed(&harness, Who::A1, json!({ "server": "local" })).await;
    assert_eq!(
        of_the_account.0,
        ["hp_alice_shop".to_owned(), "hp_amber_blog".to_owned()]
    );
    for refused in [
        json!({ "owner": bob }),
        json!({ "owner": "bob" }),
        json!({ "owner": "nobody" }),
        json!({ "server": Id::generate().to_string() }),
    ] {
        assert_eq!(
            narrowed(&harness, Who::A1, refused.clone()).await,
            (Vec::new(), Vec::new()),
            "{refused}"
        );
    }
    let picked = harness
        .call(
            Who::Admin,
            RECOMPUTE,
            json!({
                "values": {
                    "owner": alice,
                    "existing": mine,
                    "rights": [
                        { "database": shop, "read": true },
                        { "database": theirs, "read": true },
                    ],
                },
                "changed": "owner",
            }),
        )
        .await;
    assert_eq!(
        data(&picked)["values"],
        json!({ "rights": [{ "database": shop, "read": true }] })
    );
    let other = harness
        .call(
            Who::Admin,
            RECOMPUTE,
            json!({ "values": { "owner": alice }, "changed": "name" }),
        )
        .await;
    assert_eq!(data(&other), &json!({ "values": {}, "options": {} }));

    let edited = harness
        .call(Who::Admin, OPTIONS, json!({ "scope": { "id": mine } }))
        .await;
    assert_eq!(values_of(&data(&edited)["data"]), ["hp_alice_shop"]);
    let unseen = harness
        .call(Who::A2, OPTIONS, json!({ "scope": { "id": mine } }))
        .await;
    assert_eq!(values_of(&data(&unseen)["data"]), ["hp_bob_crm"]);

    let listed = harness.call(Who::A1, LIST, json!({})).await;
    let owners: Vec<&Value> = data(&listed)["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| &row["owner"])
        .collect();
    assert_eq!(owners, [&json!("hp_alice"), &json!("hp_amber")]);
    assert_ne!(blog, shop);

    login(&harness, Who::Admin, "hp_alice_idle", &[]).await;
    let logins = harness.call(Who::A1, USER_LIST, json!({})).await;
    let shown: Vec<Value> = data(&logins)["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            json!([
                row["name"],
                row["owner"],
                row["databases"],
                row["count"],
                row["addresses"]
            ])
        })
        .collect();
    assert_eq!(
        shown,
        [
            json!(["hp_alice_app", "hp_alice", "hp_alice_shop", 1, "localhost"]),
            json!(["hp_alice_idle", "hp_alice", "none", 0, "localhost"])
        ]
    );
    let got = harness.call(Who::A1, USER_GET, json!({ "id": mine })).await;
    assert_eq!(
        data(&got)["identity"],
        "Login hp_alice_app on This server, owner hp_alice. These do not change."
    );
    assert_eq!(data(&got)["reach"], "Databases of hp_alice on This server.");
    harness.finish().await;
}

#[tokio::test]
async fn the_count_of_unassigned_databases_is_empty_when_there_are_none() {
    let site = Site::new();
    let harness = panel(&site).await;
    for (stored, shown) in [("NULL", Value::Null), ("0", Value::Null), ("3", json!(3))] {
        harness
            .db()
            .execute(Statement::from_string(
                DbBackend::Postgres,
                format!("UPDATE hosting_database_server SET unassigned_count = {stored}"),
            ))
            .await
            .expect("a stored count");
        let counted = harness.call(Who::Admin, COUNT, json!({})).await;
        assert_eq!(data(&counted)["count"], shown, "{stored}");
    }
    let refused = harness.call(Who::Reseller, COUNT, json!({})).await;
    assert_eq!(
        refused.error().expect("a refusal").code,
        ErrorCode::Forbidden
    );
    harness.finish().await;
}

#[tokio::test]
async fn unassigned_databases_of_one_server_are_selected_by_name_and_taken_over() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let a = scene.database(&harness, "a", "").await;
    let closed = scene
        .database(&harness, "closed", "ALLOW_CONNECTIONS false")
        .await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let server = server_of(&harness, scene.server("prod1-postgres", postgres().port)).await;

    let listed = harness
        .call(Who::Admin, UNASSIGNED, by_server(&server, &scene.prefix))
        .await;
    let page = data(&listed);
    let keys: Vec<Value> = page["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["id"].clone())
        .collect();
    assert_eq!(
        keys,
        [
            json!(format!("{server}/{a}")),
            json!(format!("{server}/{closed}"))
        ]
    );
    assert_eq!(page["heading"], "Unassigned databases on prod1-postgres");
    let about = page["notes"][0].as_str().expect("the note");
    assert!(about.starts_with("Databases on the server"), "{about}");

    let b = scene.database(&harness, "b", "").await;
    let other = Id::generate().to_string();
    let mixed = harness
        .call(
            Who::Admin,
            ADOPT,
            json!({ "names": [format!("{server}/{a}"), format!("{other}/{b}")], "owner": alice }),
        )
        .await;
    let error = mixed.error().expect("a mix of servers is refused");
    assert_eq!(error.fields[0].path, "names", "{error:?}");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.database.error.one_server")
    );
    let selected = harness
        .call(
            Who::Admin,
            ADOPT,
            json!({ "names": [format!("{server}/{a}"), format!("{server}/{b}")], "owner": alice }),
        )
        .await;
    assert_eq!(data(&selected)["adopted"], json!([a, b]));
    let bare = harness
        .call(
            Who::Admin,
            ADOPT,
            json!({ "server": server, "names": [a], "owner": alice }),
        )
        .await;
    assert_eq!(data(&bare)["refused"][0]["name"], json!(a));

    let empty = harness
        .call(
            Who::Admin,
            UNASSIGNED,
            by_server(&server, "no such database"),
        )
        .await;
    assert_eq!(data(&empty).get("notes"), None);
    assert_eq!(data(&empty).get("heading"), None);
    scene.clean(&harness).await;
    harness.finish().await;
}
