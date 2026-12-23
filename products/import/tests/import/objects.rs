use keel::prelude::*;
use keel::types::{Context, Expr};
use keel_testkit::{Harness, Who, tokio};
use serde_json::Map;

use crate::plan::{full, planned, row};
use crate::support::{NAMESERVER, boot_dns, data, refusal, rows};

async fn source_id(harness: &Harness) -> String {
    rows(harness, "SELECT id FROM import_source").await[0]["id"]
        .as_str()
        .expect("a source")
        .to_owned()
}

async fn listed(harness: &Harness, query: Value) -> Value {
    let mut query = query;
    query["scope"] = json!({ "source_id": source_id(harness).await });
    data(&harness.call(Who::Admin, "import.object.list", query).await).clone()
}

fn names(page: &Value) -> Vec<String> {
    page["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["name"].as_str().expect("a name").to_owned())
        .collect()
}

async fn descriptor(harness: &Harness, name: &str) -> Value {
    let http = harness.http().await;
    let answer = http
        .get(Who::Admin, &format!("/api/v1/functions/{name}"))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    serde_json::from_str(&answer.body).expect("a descriptor")
}

#[tokio::test]
async fn the_list_filters_searches_sorts_and_stays_in_its_source() {
    let harness = boot_dns(NAMESERVER).await;
    planned(&harness, &full(), json!(["dns", "users"])).await;

    let all = listed(&harness, json!({ "pageSize": 50 })).await;
    assert_eq!(
        names(&all),
        [
            "example.net",
            "example.org",
            "ptr.example.org PTR",
            "replica.example",
            "admin",
            "alice",
            "bob"
        ]
    );
    assert_eq!(all["total"], json!(7));

    let zones = listed(
        &harness,
        json!({ "filters": [{ "key": "kind", "value": "zone" }] }),
    )
    .await;
    assert_eq!(names(&zones), ["example.net", "example.org"]);
    let loose = listed(
        &harness,
        json!({ "filters": [{ "key": "action", "value": ["not_carried"] }] }),
    )
    .await;
    assert_eq!(names(&loose), ["ptr.example.org PTR", "admin"]);
    let counted = listed(
        &harness,
        json!({ "filters": [{ "key": "records", "op": "gte", "value": "1" }] }),
    )
    .await;
    assert_eq!(names(&counted), ["example.net", "example.org"]);
    let found = listed(&harness, json!({ "search": "ALI" })).await;
    assert_eq!(names(&found), ["alice"]);
    let wild = listed(&harness, json!({ "search": "%" })).await;
    assert!(names(&wild).is_empty());

    let up = listed(
        &harness,
        json!({ "sort": { "key": "name", "dir": "asc" }, "pageSize": 50 }),
    )
    .await;
    let down = listed(
        &harness,
        json!({ "sort": { "key": "name", "dir": "desc" }, "pageSize": 50 }),
    )
    .await;
    assert_eq!(names(&up).first().map(String::as_str), Some("admin"));
    assert_eq!(names(&down).first(), names(&up).last());

    let nowhere = data(
        &harness
            .call(
                Who::Admin,
                "import.object.list",
                json!({ "scope": { "source_id": "01J00000000000000000000000" } }),
            )
            .await,
    )
    .clone();
    assert_eq!(nowhere["total"], json!(0));
    let (key, _, _) = refusal(
        &harness
            .call(
                Who::Admin,
                "import.object.list",
                json!({ "scope": { "source_id": 3 } }),
            )
            .await,
    );
    assert_eq!(key, "import.error.scope");
    harness.finish().await;
}

#[tokio::test]
async fn rows_that_share_a_name_page_without_a_gap_and_a_column_without_a_filter_is_refused() {
    let harness = boot_dns(NAMESERVER).await;
    let mut source = full();
    source
        .users
        .push(json!([4, "example.org", "on", 16, "Same", "x"]));
    planned(&harness, &source, json!(["dns", "users"])).await;
    let total = listed(&harness, json!({ "pageSize": 50 })).await["total"]
        .as_u64()
        .expect("a total");
    let mut seen = Vec::new();
    for page in 1..=total {
        let one = listed(
            &harness,
            json!({ "page": page, "pageSize": 1, "sort": { "key": "name", "dir": "asc" } }),
        )
        .await;
        seen.push(one["data"][0]["id"].as_str().expect("an id").to_owned());
    }
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), seen.len(), "{seen:?}");

    for key in ["changes", "severity"] {
        let reply = harness
            .call(
                Who::Admin,
                "import.object.list",
                json!({ "filters": [{ "key": key, "value": "x" }] }),
            )
            .await;
        let (found, _, whole) = refusal(&reply);
        assert_eq!(found, "keel.error.list.not_filterable", "{whole}");
        assert_eq!(reply.status(), 422, "{whole}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_object_screen_shows_a_zone_a_user_and_a_record() {
    let harness = boot_dns(NAMESERVER).await;
    let found = planned(&harness, &full(), json!(["dns", "users"])).await;

    let zone = row(&found, "example.org");
    let shown = data(
        &harness
            .call(Who::Admin, "import.object.get", json!({ "id": zone["id"] }))
            .await,
    )
    .clone();
    assert_eq!(shown["kind"], json!("zone"));
    assert_eq!(shown["action"], json!("create"));
    assert_eq!(shown["login"], Value::Null);
    let texts: Vec<&str> = shown["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .map(|change| change["text"].as_str().expect("a text"))
        .collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert_eq!(
        texts[0],
        "The name servers become ns1.example.net. Change them at the registrar"
    );
    assert_eq!(
        texts[1],
        "The other panel holds the name servers ns1.example.org"
    );
    assert_eq!(shown["value"], Value::Null);

    let user = row(&found, "alice");
    let shown = data(
        &harness
            .call(Who::Admin, "import.object.get", json!({ "id": user["id"] }))
            .await,
    )
    .clone();
    assert_eq!(shown["kind"], json!("user"));
    assert_eq!(shown["login"], json!("alice"));

    let record = row(&found, "ptr.example.org PTR");
    let shown = data(
        &harness
            .call(
                Who::Admin,
                "import.object.get",
                json!({ "id": record["id"] }),
            )
            .await,
    )
    .clone();
    assert_eq!(shown["kind"], json!("record"));
    assert_eq!(shown["action"], json!("not_carried"));
    assert_eq!(shown["changes"].as_array().map(Vec::len), Some(1));
    assert_eq!(shown["value"], json!("www.example.org"));
    assert_eq!(
        shown["changes"][0]["text"],
        json!("Keel does not store PTR records. The value stays in the report")
    );

    let (key, _, _) = refusal(
        &harness
            .call(
                Who::Admin,
                "import.object.get",
                json!({ "id": "01J00000000000000000000000" }),
            )
            .await,
    );
    assert_eq!(key, "keel.error.not_found");
    harness.finish().await;
}

#[tokio::test]
async fn the_list_shows_blockers_and_warnings_and_info_only_when_there_is_nothing_else() {
    let harness = boot_dns(NAMESERVER).await;
    let source = full();
    planned(&harness, &source, json!(["dns", "users"])).await;
    let all = listed(&harness, json!({ "pageSize": 50 })).await;
    let by = |name: &str| {
        all["data"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["name"] == json!(name))
            .unwrap_or_else(|| panic!("no row {name}"))
            .clone()
    };
    let zone = by("example.org");
    let text = zone["changes"].as_str().expect("a text");
    assert!(text.contains("ns1.example.net"), "{text}");
    assert!(!text.contains("ns1.example.org"), "{text}");
    assert!(!text.contains("hostmaster"), "{text}");
    let user = by("alice");
    let text = user["changes"].as_str().expect("a text");
    assert!(!text.is_empty(), "{user}");
    harness.finish().await;
}

#[tokio::test]
async fn a_record_row_names_the_whole_record_in_unicode_without_the_final_dot() {
    let harness = boot_dns(NAMESERVER).await;
    let mut source = full();
    source.records.extend([
        json!([1, "example.org", "PTR", "apex.example.org", 3600, null, 0]),
        json!([
            1,
            "_443._tcp.example.org",
            "TLSA",
            "3 1 1 ab",
            3600,
            null,
            0
        ]),
        json!([
            1,
            "xn--bcher-kva.example.org",
            "PTR",
            "x.example.org",
            3600,
            null,
            0
        ]),
    ]);
    let found = planned(&harness, &source, json!(["dns"])).await;
    let mut records: Vec<String> = found
        .iter()
        .filter(|row| row["kind"] == json!("record"))
        .map(|row| row["name"].as_str().expect("a name").to_owned())
        .collect();
    records.sort();
    assert_eq!(
        records,
        [
            "_443._tcp.example.org TLSA",
            "b\u{fc}cher.example.org PTR",
            "example.org PTR",
            "ptr.example.org PTR"
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_screens_follow_the_approved_layout() {
    let harness = boot_dns(NAMESERVER).await;
    let list = descriptor(&harness, "import.object.list").await;
    let columns: Vec<&str> = list["ui"]["columns"]
        .as_array()
        .expect("columns")
        .iter()
        .map(|column| column["key"].as_str().expect("a key"))
        .collect();
    assert_eq!(columns, ["name", "action", "changes", "kind", "records"]);
    let actions = list["ui"]["actions"].as_array().expect("actions");
    let action_of = |id: &str| {
        actions
            .iter()
            .find(|action| action["id"] == json!(id))
            .unwrap_or_else(|| panic!("no action {id}"))
    };
    let run = action_of("run");
    assert_eq!(run["role"], json!("new"));
    assert_eq!(run["function"], json!("import.run"));
    assert_eq!(run["screen"], Value::Null);
    assert_eq!(run["icon"], json!("play"));
    assert_eq!(run["confirm"], json!(true));
    assert_eq!(
        run["params"],
        json!({ "source": "$screen.params.source_id" })
    );
    let secrets = action_of("secrets");
    assert_eq!(secrets["role"], json!("download"));
    assert_eq!(secrets["function"], json!("import.run.secrets"));
    assert_eq!(secrets["icon"], json!("download"));
    assert_eq!(secrets["confirm"], json!(true));
    assert_eq!(
        secrets["params"],
        json!({ "source": "$screen.params.source_id" })
    );
    let hidden = |id: &str, fields: Value| {
        let action = actions
            .iter()
            .find(|action| action["id"] == json!(id))
            .unwrap_or_else(|| panic!("no action {id}"));
        let expr: Expr = serde_json::from_value(action["hidden_if"].clone()).expect("an expr");
        let fields: Map<String, Value> = fields.as_object().expect("fields").clone();
        expr.eval(&Context {
            fields,
            ..Context::default()
        })
        .expect("evaluates")
    };
    assert!(hidden(
        "include",
        json!({ "kind": "record", "action": "skipped" })
    ));
    assert!(!hidden(
        "include",
        json!({ "kind": "zone", "action": "skipped" })
    ));
    assert!(hidden(
        "skip",
        json!({ "kind": "record", "action": "not_carried" })
    ));

    let add_form = descriptor(&harness, "import.source.add").await;
    assert_eq!(
        add_form["params"]["properties"]["name"]["x-keel"]["upload"],
        json!("import.source.upload")
    );
    let sources = descriptor(&harness, "import.source.list").await;
    let source_columns: Vec<&str> = sources["ui"]["columns"]
        .as_array()
        .expect("columns")
        .iter()
        .map(|column| column["key"].as_str().expect("a key"))
        .collect();
    assert_eq!(source_columns.last(), Some(&"lastRunState"));
    let source_run = sources["ui"]["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .find(|action| action["id"] == json!("run"))
        .expect("the run action");
    assert_eq!(source_run["function"], json!("import.run"));
    assert_eq!(source_run["confirm"]["items"], json!("label"));
    assert!(
        sources["ui"]["actions"]
            .as_array()
            .expect("actions")
            .iter()
            .all(|action| action["id"] != json!("secrets"))
    );
    assert!(
        !sources["ui"]["row_actions"]
            .as_array()
            .expect("row actions")
            .contains(&json!("secrets"))
    );
    assert!(
        sources["ui"]["actions"]
            .as_array()
            .expect("actions")
            .iter()
            .all(|action| action["role"] != json!("upload"))
    );
    harness.finish().await;
}
