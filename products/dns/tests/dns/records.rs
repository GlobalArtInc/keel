use std::fs;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{AssistantRight, ErrorCode};
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::support::{
    Site, audited, composed, create, data, dns, eventually, rows, state_becomes, traced, unmarked,
    zone_file_has,
};

const LIMIT: &str = "dns.record.max";

async fn record(harness: &Harness, who: Who, params: Value) -> Value {
    let reply = harness.call(who, "dns.record.create", params).await;
    data(&reply).clone()
}

async fn serial(harness: &Harness, zone: &str) -> i64 {
    let found = rows(
        harness,
        &format!("SELECT serial::text FROM dns_zone WHERE id = '{zone}'"),
    )
    .await;
    found
        .first()
        .and_then(|serial| serial.parse().ok())
        .expect("the serial of the zone")
}

async fn served(harness: &Harness, site: &Site, zone: &str, name: &str) -> i64 {
    state_becomes(harness, zone, "active").await;
    let serial = serial(harness, zone).await;
    eventually(
        &format!("the serial {serial} of {name} on disk"),
        async || {
            fs::read_to_string(site.zone_file(name))
                .is_ok_and(|file| file.contains(&format!("( {serial} ")))
        },
    )
    .await;
    serial
}

fn refusal(reply: &Reply) -> (String, String) {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("a refusal was expected, got {:?}", reply.data()));
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields.len(), 1, "{error:?}");
    (
        error.fields[0].path.clone(),
        error.fields[0].code.clone().unwrap_or_default(),
    )
}

#[tokio::test]
async fn a_record_of_every_type_validates_its_value_and_lands_in_the_rendered_zone() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let zone = create(&harness, Who::A1, "example.org").await;
    served(&harness, &site, &zone, "example.org").await;

    let entries = [
        json!({ "type": "A", "name": "@", "value": "192.0.2.1" }),
        json!({ "type": "AAAA", "name": "WWW", "value": "2001:db8::1", "ttl": 300 }),
        json!({ "type": "CNAME", "name": "alias", "value": "Web.Example.NET" }),
        json!({ "type": "MX", "name": "@", "value": "mail.example.net", "priority": 10 }),
        json!({ "type": "TXT", "name": "@", "value": "\"v=spf1 -all\" \"second part\"" }),
        json!({ "type": "TXT", "name": "mail", "value": format!("v=spf1 \"q\" \\ {}", "a".repeat(300)) }),
        json!({ "type": "CNAME", "name": "s1._domainkey", "value": "s1-org._domainkey.tenant.example" }),
        json!({ "type": "MX", "name": "quiet", "value": ".", "priority": 0 }),
        json!({ "type": "SRV", "name": "_imap._tcp", "value": ".", "priority": 0, "weight": 0, "port": 0 }),
        json!({ "type": "NS", "name": "sub", "value": "ns1.example.net" }),
        json!({ "type": "SRV", "name": "_sip._tcp", "value": "sip.example.net", "priority": 10, "weight": 5, "port": 5060 }),
        json!({ "type": "CAA", "name": "@", "value": "0 issue \"letsencrypt.org\"" }),
    ];
    for mut entry in entries {
        entry["zone"] = json!(zone);
        let created = record(&harness, Who::A1, entry.clone()).await;
        assert_eq!(created["zoneId"], json!(zone));
        assert_eq!(created["accountId"], json!(a1.to_string()));
        assert_eq!(created["type"], entry["type"]);
    }
    let unquoted = format!(
        "mail 3600 IN TXT \"v=spf1 \\\"q\\\" \\\\ {}\" \"{}\"",
        "a".repeat(242),
        "a".repeat(58)
    );
    let lines = [
        "@ 3600 IN A 192.0.2.1",
        "www 300 IN AAAA 2001:db8::1",
        "alias 3600 IN CNAME web.example.net.",
        "@ 3600 IN MX 10 mail.example.net.",
        "@ 3600 IN TXT \"v=spf1 -all\" \"second part\"",
        "s1._domainkey 3600 IN CNAME s1-org._domainkey.tenant.example.",
        "quiet 3600 IN MX 0 .",
        "_imap._tcp 3600 IN SRV 0 0 0 .",
        "sub 3600 IN NS ns1.example.net.",
        "_sip._tcp 3600 IN SRV 10 5 5060 sip.example.net.",
        "@ 3600 IN CAA 0 issue \"letsencrypt.org\"",
        unquoted.as_str(),
    ]
    .map(str::to_owned);
    zone_file_has(&site, "example.org", &lines).await;
    served(&harness, &site, &zone, "example.org").await;

    let listed = harness
        .call(
            Who::A1,
            "dns.record.list",
            json!({ "scope": { "zone_id": zone }, "pageSize": 50 }),
        )
        .await;
    assert_eq!(data(&listed)["total"], json!(12));
    let other = create(&harness, Who::A1, "other.example").await;
    let narrowed = harness
        .call(
            Who::A1,
            "dns.record.list",
            json!({ "scope": { "zone_id": other } }),
        )
        .await;
    assert_eq!(data(&narrowed)["total"], json!(0));
    let foreign = harness
        .call(
            Who::A2,
            "dns.record.list",
            json!({ "scope": { "zone_id": zone } }),
        )
        .await;
    assert_eq!(data(&foreign)["total"], json!(0));
    let intruder = harness
        .call(
            Who::A2,
            "dns.record.create",
            json!({ "zone": zone, "type": "A", "name": "x", "value": "192.0.2.9" }),
        )
        .await;
    assert_eq!(
        intruder.error().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );
    let above = harness
        .call(
            Who::Reseller,
            "dns.record.list",
            json!({ "scope": { "zone_id": zone }, "pageSize": 50 }),
        )
        .await;
    assert_eq!(data(&above)["total"], json!(12));
    harness.finish().await;
}

#[tokio::test]
async fn an_invalid_value_is_refused_on_the_field_before_the_transaction() {
    let site = Site::new();
    let harness = dns(&site).await;
    let zone = create(&harness, Who::A1, "example.org").await;
    let before = served(&harness, &site, &zone, "example.org").await;

    let descriptor = harness
        .registry()
        .function("dns.record.create")
        .expect("dns.record.create is registered")
        .descriptor()
        .clone();
    assert_eq!(descriptor.module, "dns_record");
    let attrs = &descriptor.params.as_value()["properties"]["value"]["x-keel"];
    assert_eq!(
        attrs["optionsBy"],
        json!({
            "field": "type",
            "cases": { "A": "host.address.options", "AAAA": "host.address.options6" }
        })
    );
    let cases = &attrs["checkBy"];
    assert_eq!(cases["field"], json!("type"));
    assert_eq!(
        cases["cases"],
        json!({
            "A": "ipv4", "AAAA": "ipv6", "TXT": "quoted", "NS": "domain", "CAA": "caa"
        })
    );

    let invalid = [
        ("A", "2001:db8::1", "check.ipv4"),
        ("A", "192.0.2", "check.ipv4"),
        ("AAAA", "192.0.2.1", "check.ipv6"),
        ("CNAME", "not a host", "check.domain"),
        ("MX", "mail_server.example.net", "check.domain"),
        ("NS", "ns1", "check.domain"),
        ("SRV", "sip.example.net.", "check.domain"),
        ("TXT", "caf\u{e9}", "check.quoted"),
        ("TXT", "\"line\nbreak\"", "check.quoted"),
        ("CAA", "0 issue letsencrypt.org", "check.caa"),
        ("CAA", "300 issue \"letsencrypt.org\"", "check.caa"),
    ];
    let unknown = Id::generate().to_string();
    for (kind, value, code) in invalid {
        for target in [zone.as_str(), unknown.as_str()] {
            let reply = harness
                .call(
                    Who::A1,
                    "dns.record.create",
                    json!({
                        "zone": target, "type": kind, "name": "www", "value": value,
                        "priority": 10, "weight": 1, "port": 5060
                    }),
                )
                .await;
            assert_eq!(
                refusal(&reply),
                ("value".to_owned(), code.to_owned()),
                "{kind} {value:?}"
            );
        }
    }
    let owner = harness
        .call(
            Who::A1,
            "dns.record.create",
            json!({ "zone": zone, "type": "A", "name": "a..b", "value": "192.0.2.1" }),
        )
        .await;
    assert_eq!(
        refusal(&owner),
        ("name".to_owned(), "schema.pattern".to_owned())
    );
    let mx = harness
        .call(
            Who::A1,
            "dns.record.create",
            json!({ "zone": zone, "type": "MX", "name": "@", "value": "mail.example.net" }),
        )
        .await;
    assert_eq!(
        refusal(&mx),
        ("priority".to_owned(), "schema.required".to_owned())
    );

    let kept = record(
        &harness,
        Who::A1,
        json!({ "zone": zone, "type": "A", "name": "www", "value": "192.0.2.1" }),
    )
    .await;
    let edited = harness
        .call(
            Who::A1,
            "dns.record.edit",
            json!({ "id": kept["id"], "type": "AAAA", "name": "www", "value": "192.0.2.1", "ttl": 3600 }),
        )
        .await;
    assert_eq!(
        refusal(&edited),
        ("value".to_owned(), "check.ipv6".to_owned())
    );
    assert_eq!(serial(&harness, &zone).await, before + 1);
    assert_eq!(
        rows(&harness, "SELECT type || ' ' || value FROM dns_record").await,
        ["A 192.0.2.1"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_address_may_stand_at_a_name_with_an_underscore_in_a_zone_of_an_earlier_release() {
    let site = Site::new();
    let harness = dns(&site).await;
    let zone = create(&harness, Who::A1, "example.org").await;
    served(&harness, &site, &zone, "example.org").await;
    let include = fs::read_to_string(site.include("example.org")).expect("the include");
    fs::write(
        site.include("example.org"),
        include.replace("    check-names warn;\n", ""),
    )
    .expect("the include of an earlier release");

    record(
        &harness,
        Who::A1,
        json!({ "zone": zone, "type": "A", "name": "my_host", "value": "192.0.2.1" }),
    )
    .await;
    let lines = ["my_host 3600 IN A 192.0.2.1".to_owned()];
    zone_file_has(&site, "example.org", &lines).await;
    served(&harness, &site, &zone, "example.org").await;
    assert_eq!(
        fs::read_to_string(site.include("example.org")).expect("the include"),
        include
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_cname_beside_another_record_or_at_the_zone_itself_is_refused_on_its_name() {
    let site = Site::new();
    let harness = dns(&site).await;
    let zone = create(&harness, Who::A1, "example.org").await;
    let web = json!({ "zone": zone, "type": "A", "name": "www", "value": "192.0.2.1" });
    record(&harness, Who::A1, web).await;
    let alias = json!({ "zone": zone, "type": "CNAME", "name": "docs", "value": "example.net" });
    let alias = record(&harness, Who::A1, alias).await;
    for (kind, name, value, key) in [
        ("CNAME", "@", "example.net", "dns.record.error.cname_apex"),
        (
            "CNAME",
            "WWW",
            "example.net",
            "dns.record.error.cname_beside",
        ),
        (
            "CNAME",
            "docs",
            "example.net",
            "dns.record.error.cname_beside",
        ),
        ("TXT", "docs", "text", "dns.record.error.cname_beside"),
    ] {
        let params = json!({ "zone": zone, "type": kind, "name": name, "value": value });
        let reply = harness.call(Who::A1, "dns.record.create", params).await;
        assert_eq!(refusal(&reply), ("name".to_owned(), key.to_owned()));
    }
    let edit = async |name: &str| {
        let params = json!({
            "id": alias["id"], "type": "CNAME", "name": name, "value": "example.com", "ttl": 300
        });
        harness.call(Who::A1, "dns.record.edit", params).await
    };
    for (name, key) in [
        ("@", "dns.record.error.cname_apex"),
        ("www", "dns.record.error.cname_beside"),
    ] {
        assert_eq!(
            refusal(&edit(name).await),
            ("name".to_owned(), key.to_owned())
        );
    }
    assert_eq!(data(&edit("docs").await)["value"], json!("example.com"));
    harness.finish().await;
}

#[tokio::test]
async fn a_long_text_is_saved_again_unchanged_and_one_too_long_once_quoted_is_refused() {
    let site = Site::new();
    let harness = dns(&site).await;
    let zone = create(&harness, Who::A1, "example.org").await;
    let created = record(
        &harness,
        Who::A1,
        json!({ "zone": zone, "type": "TXT", "name": "@", "value": "k".repeat(3900) }),
    )
    .await;
    let read = harness
        .call(Who::A1, "dns.record.get", json!({ "id": created["id"] }))
        .await;
    let value = data(&read)["value"].clone();
    assert!(
        value.as_str().is_some_and(|value| value.len() > 3900),
        "{value}"
    );
    let saved = harness
        .call(
            Who::A1,
            "dns.record.edit",
            json!({ "id": created["id"], "type": "TXT", "name": "@", "value": value, "ttl": 300 }),
        )
        .await;
    assert_eq!(data(&saved)["value"], value);
    assert_eq!(data(&saved)["ttl"], json!(300));

    let refused = harness
        .call(
            Who::A1,
            "dns.record.create",
            json!({ "zone": zone, "type": "TXT", "name": "@", "value": "k".repeat(3990) }),
        )
        .await;
    assert_eq!(
        refusal(&refused),
        ("value".to_owned(), "schema.maxLength".to_owned())
    );
    harness.finish().await;
}

#[tokio::test]
async fn every_change_bumps_the_serial_once_per_transaction() {
    let site = Site::new();
    let harness = dns(&site).await;
    let zone = create(&harness, Who::A1, "example.org").await;
    let other = create(&harness, Who::A1, "example.net").await;
    let start = served(&harness, &site, &zone, "example.org").await;
    let other_start = served(&harness, &site, &other, "example.net").await;

    let mut ids = Vec::new();
    for (step, name) in ["a", "b", "c"].into_iter().enumerate() {
        let created = record(
            &harness,
            Who::A1,
            json!({ "zone": zone, "type": "A", "name": name, "value": "192.0.2.1" }),
        )
        .await;
        ids.push(created["id"].as_str().expect("an id").to_owned());
        assert_eq!(
            serial(&harness, &zone).await,
            start + i64::try_from(step).expect("a step") + 1
        );
    }
    let foreign = record(
        &harness,
        Who::A1,
        json!({ "zone": other, "type": "A", "name": "d", "value": "192.0.2.4" }),
    )
    .await;
    assert_eq!(serial(&harness, &other).await, other_start + 1);
    let created = served(&harness, &site, &zone, "example.org").await;
    assert_eq!(created, start + 3);

    let grouped = harness
        .call(
            Who::A1,
            "dns.record.edit",
            json!({ "ids": ids, "fields": { "ttl": 300 }, "mask": ["ttl"] }),
        )
        .await;
    assert_eq!(data(&grouped)["updated"], json!(3));
    assert_eq!(serial(&harness, &zone).await, created + 1);
    zone_file_has(
        &site,
        "example.org",
        &["a", "b", "c"].map(|name| format!("{name} 300 IN A 192.0.2.1")),
    )
    .await;
    let grouped = served(&harness, &site, &zone, "example.org").await;

    let single = harness
        .call(
            Who::A1,
            "dns.record.edit",
            json!({ "id": ids[0], "type": "A", "name": "a", "value": "192.0.2.10", "ttl": 300 }),
        )
        .await;
    assert_eq!(data(&single)["value"], json!("192.0.2.10"));
    assert_eq!(serial(&harness, &zone).await, grouped + 1);

    let deleted = harness
        .call(
            Who::A1,
            "dns.record.delete",
            json!({ "ids": [ids[1], ids[2], foreign["id"]] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(3));
    assert_eq!(serial(&harness, &zone).await, grouped + 2);
    assert_eq!(serial(&harness, &other).await, other_start + 2);
    zone_file_has(&site, "example.org", &["a 300 IN A 192.0.2.10".to_owned()]).await;
    let last = served(&harness, &site, &zone, "example.org").await;
    assert_eq!(last, grouped + 2);
    let file = fs::read_to_string(site.zone_file("example.org")).expect("the zone file");
    assert!(!file.contains("\nb "), "{file}");
    assert!(!file.contains("\nc "), "{file}");
    served(&harness, &site, &other, "example.net").await;
    let file = fs::read_to_string(site.zone_file("example.net")).expect("the zone file");
    assert!(!file.contains("\nd "), "{file}");

    rows(
        &harness,
        &format!("UPDATE dns_zone SET serial = 2020010105 WHERE id = '{other}' RETURNING id"),
    )
    .await;
    record(
        &harness,
        Who::A1,
        json!({ "zone": other, "type": "A", "name": "e", "value": "192.0.2.5" }),
    )
    .await;
    assert_eq!(
        rows(
            &harness,
            &format!(
                "SELECT (serial = to_char(now() AT TIME ZONE 'UTC', 'YYYYMMDD')::bigint * 100)::text FROM dns_zone WHERE id = '{other}'"
            )
        )
        .await,
        ["true"],
        "a serial from an earlier day jumps to the first serial of today"
    );

    let events = rows(
        &harness,
        "SELECT type FROM keel_outbox WHERE type LIKE 'dns.record.%' ORDER BY seq",
    )
    .await;
    assert_eq!(
        events,
        [
            "dns.record.created",
            "dns.record.created",
            "dns.record.created",
            "dns.record.created",
            "dns.record.updated",
            "dns.record.updated",
            "dns.record.updated",
            "dns.record.updated",
            "dns.record.deleted",
            "dns.record.deleted",
            "dns.record.deleted",
            "dns.record.created",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn records_of_a_zone_over_the_limit_are_refused() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, $2, '2'::jsonb)",
            [a1.to_string().into(), LIMIT.into()],
        ))
        .await
        .expect("the limit of two records");
    let zone = create(&harness, Who::A1, "example.org").await;
    let other = create(&harness, Who::A1, "example.net").await;
    let start = served(&harness, &site, &zone, "example.org").await;

    for name in ["a", "b"] {
        record(
            &harness,
            Who::A1,
            json!({ "zone": zone, "type": "A", "name": name, "value": "192.0.2.1" }),
        )
        .await;
    }
    let refused = harness
        .call(
            Who::A1,
            "dns.record.create",
            json!({ "zone": zone, "type": "A", "name": "c", "value": "192.0.2.1" }),
        )
        .await;
    let error = refused.error().expect("the third record is over the limit");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(error.key, "keel.error.limit_exceeded");
    assert_eq!(error.params["limit"], json!(LIMIT));
    assert_eq!(error.params["max"], json!(2));
    assert_eq!(serial(&harness, &zone).await, start + 2);

    for name in ["a", "b"] {
        record(
            &harness,
            Who::A1,
            json!({ "zone": other, "type": "A", "name": name, "value": "192.0.2.2" }),
        )
        .await;
    }
    let reseller = harness
        .call(
            Who::Reseller,
            "dns.record.create",
            json!({ "zone": zone, "type": "A", "name": "c", "value": "192.0.2.1" }),
        )
        .await;
    assert_eq!(
        reseller.error().map(|error| error.code),
        Some(ErrorCode::LimitExceeded)
    );
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT count(*)::text FROM dns_record WHERE zone_id = '{zone}'")
        )
        .await,
        ["2"]
    );
    harness.finish().await;
}

fn column<'a>(ui: &'a Value, key: &str) -> &'a Value {
    ui["columns"]
        .as_array()
        .expect("columns")
        .iter()
        .find(|column| column["key"] == json!(key))
        .unwrap_or_else(|| panic!("the column {key}"))
}

#[tokio::test]
async fn a_zone_name_opens_its_records_page_and_the_type_is_a_tag() {
    let site = Site::new();
    let harness = dns(&site).await;
    let chosen = create(&harness, Who::A1, "chosen.example").await;
    let other = create(&harness, Who::A1, "other.example").await;
    for (zone, name) in [(&chosen, "www"), (&chosen, "mail"), (&other, "ftp")] {
        record(
            &harness,
            Who::A1,
            json!({ "zone": zone, "type": "A", "name": name, "value": "192.0.2.7" }),
        )
        .await;
    }

    let http = harness.http().await;
    let list = http.get(Who::A1, "/api/v1/functions/dns.zone.list").await;
    assert_eq!(list.status, 200, "{}", list.body);
    let ui = &list.json()["ui"];
    assert_eq!(ui["layout"], Value::Null);
    assert_eq!(ui["detail"], Value::Null);
    assert_eq!(
        column(ui, "name")["to"],
        json!({ "screen": "dns.record.list", "params": { "zone_id": "$id", "nameservers": "1" } })
    );
    let records = http.get(Who::A1, "/api/v1/functions/dns.record.list").await;
    assert_eq!(records.status, 200, "{}", records.body);
    let ui = &records.json()["ui"];
    assert_eq!(column(ui, "type")["type"], json!("tag"));
    assert_eq!(
        column(ui, "type")["hues"],
        json!({
            "A": 1, "CNAME": 2, "NS": 3, "MX": 4, "SOA": 5, "TXT": 6, "SRV": 7, "CAA": 8, "AAAA": 9
        })
    );
    let keys: Vec<&str> = ui["columns"]
        .as_array()
        .expect("columns")
        .iter()
        .map(|column| column["key"].as_str().expect("a key"))
        .collect();
    assert_eq!(keys, ["name", "ttl", "type", "value", "details"]);
    assert_eq!(ui["fixed_if"], json!({ "truthy": "fixed" }));
    http.stop().await.expect("the server stops");

    let detail = harness
        .call(
            Who::A1,
            "dns.record.list",
            json!({ "scope": { "zone_id": chosen }, "sort": { "key": "name", "dir": "asc" } }),
        )
        .await;
    assert_eq!(crate::support::names(&detail), ["mail", "www"]);
    assert_eq!(
        data(&detail)["heading"],
        json!("DNS records: chosen.example")
    );
    assert_eq!(data(&detail)["data"][0]["fixed"], json!(false));
    assert!(data(&detail)["data"][0].get("details").is_none());
    harness.finish().await;
}

#[tokio::test]
async fn ns_rows_come_only_with_the_nameservers_scope_on_page_one_and_are_fixed() {
    let site = Site::new();
    let harness = dns(&site).await;
    let chosen = create(&harness, Who::A1, "chosen.example").await;
    let foreign = create(&harness, Who::Admin, "root.example").await;
    for name in ["www", "mail"] {
        record(
            &harness,
            Who::A1,
            json!({ "zone": chosen, "type": "A", "name": name, "value": "192.0.2.7" }),
        )
        .await;
    }
    let scope = json!({ "zone_id": chosen, "nameservers": "1" });

    let page = harness
        .call(Who::A1, "dns.record.list", json!({ "scope": scope }))
        .await;
    let shown = data(&page)["data"].as_array().expect("a page");
    let fixed: Vec<&Value> = shown
        .iter()
        .filter(|row| row["fixed"] == json!(true))
        .collect();
    assert!(!fixed.is_empty());
    assert_eq!(data(&page)["total"], json!(fixed.len() + 2));
    for (index, row) in fixed.iter().enumerate() {
        assert_eq!(row["id"], json!(format!("ns:{index}")));
        assert_eq!(row["type"], json!("NS"));
        assert_eq!(row["name"], json!("chosen.example"));
        assert_eq!(row["ttl"], json!(3_600));
        assert_eq!(row["details"], json!("from Settings"));
    }
    assert!(
        shown[..fixed.len()]
            .iter()
            .all(|row| row["fixed"] == json!(true))
    );
    assert_eq!(data(&page)["heading"], json!("DNS records: chosen.example"));

    let plain = harness
        .call(
            Who::A1,
            "dns.record.list",
            json!({ "scope": { "zone_id": chosen } }),
        )
        .await;
    assert_eq!(data(&plain)["total"], json!(2));
    assert!(
        data(&plain)["data"]
            .as_array()
            .expect("a page")
            .iter()
            .all(|row| row["fixed"] == json!(false))
    );

    for params in [
        json!({ "scope": scope, "search": "www" }),
        json!({ "scope": scope, "filters": [{ "key": "type", "value": "A" }] }),
        json!({ "scope": scope, "page": 2, "pageSize": 1 }),
    ] {
        let page = harness
            .call(Who::A1, "dns.record.list", params.clone())
            .await;
        assert!(
            data(&page)["data"]
                .as_array()
                .expect("a page")
                .iter()
                .all(|row| row["fixed"] == json!(false)),
            "{params}"
        );
    }

    let denied = harness
        .call(
            Who::A1,
            "dns.record.list",
            json!({ "scope": { "zone_id": foreign, "nameservers": "1" } }),
        )
        .await;
    assert_eq!(data(&denied)["data"], json!([]));
    assert_eq!(data(&denied)["total"], json!(0));
    assert!(data(&denied).get("heading").is_none());
    harness.finish().await;
}

#[tokio::test]
async fn the_details_of_a_record_tell_the_numbers_of_mx_and_srv_and_nothing_of_a_stored_ns() {
    let site = Site::new();
    let harness = dns(&site).await;
    let zone = create(&harness, Who::A1, "details.example").await;
    for mut entry in [
        json!({ "type": "MX", "name": "a", "value": "mail.example.net", "priority": 10 }),
        json!({ "type": "SRV", "name": "b", "value": "sip.example.net", "priority": 20, "weight": 0, "port": 5060 }),
        json!({ "type": "NS", "name": "c", "value": "ns.example.net" }),
    ] {
        entry["zone"] = json!(zone);
        record(&harness, Who::A1, entry).await;
    }

    let page = harness
        .call(
            Who::A1,
            "dns.record.list",
            json!({ "scope": { "zone_id": zone }, "sort": { "key": "name", "dir": "asc" } }),
        )
        .await;
    let shown: Vec<Option<&str>> = data(&page)["data"]
        .as_array()
        .expect("a page")
        .iter()
        .map(|row| {
            row.get("details")
                .map(|text| text.as_str().expect("a text"))
        })
        .collect();
    assert_eq!(
        shown,
        [
            Some("priority 10"),
            Some("priority 20, weight 0, port 5060"),
            None
        ]
    );
    harness.finish().await;
}

fn record_ids(reply: &Reply) -> Vec<String> {
    data(reply)["data"]
        .as_array()
        .expect("a page")
        .iter()
        .map(|row| row["id"].as_str().expect("an id").to_owned())
        .collect()
}

#[tokio::test]
async fn the_name_servers_and_the_records_make_one_list_paged_without_gaps_or_repeats() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::settings::MODULE)
        .boot()
        .await;
    let set = harness
        .call(
            Who::Admin,
            "settings.set",
            json!({ "key": "dns.nameservers", "value": ["ns1.example.net", "ns2.example.net"] }),
        )
        .await;
    data(&set);
    const SIZE: usize = 5;
    for (zone_name, count) in [
        ("exact.example", SIZE),
        ("short.example", SIZE - 1),
        ("long.example", 2 * SIZE),
    ] {
        let zone = create(&harness, Who::A1, zone_name).await;
        for number in 0..count {
            record(
                &harness,
                Who::A1,
                json!({ "zone": zone, "type": "A", "name": format!("r{number:02}"), "value": "192.0.2.7" }),
            )
            .await;
        }
        let stored = record_ids(
            &harness
                .call(
                    Who::A1,
                    "dns.record.list",
                    json!({ "scope": { "zone_id": zone }, "pageSize": 100 }),
                )
                .await,
        );
        assert_eq!(stored.len(), count);
        let expected: Vec<String> = ["ns:0".to_owned(), "ns:1".to_owned()]
            .into_iter()
            .chain(stored)
            .collect();
        let pages = expected.len().div_ceil(SIZE);
        let mut seen = Vec::new();
        for number in 1..=pages + 1 {
            let page = harness
                .call(
                    Who::A1,
                    "dns.record.list",
                    json!({
                        "scope": { "zone_id": zone, "nameservers": "1" },
                        "page": number,
                        "pageSize": SIZE
                    }),
                )
                .await;
            assert_eq!(
                data(&page)["total"],
                json!(count + 2),
                "{zone_name} page {number}"
            );
            let ids = record_ids(&page);
            assert!(ids.len() <= SIZE, "{zone_name} page {number}: {ids:?}");
            assert_eq!(ids.is_empty(), number > pages, "{zone_name} page {number}");
            seen.extend(ids);
        }
        assert_eq!(seen, expected, "{zone_name}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_apex_shows_the_zone_name_beside_the_name_servers_and_stays_at_in_the_api() {
    let site = Site::new();
    let harness = dns(&site).await;
    let zone = create(&harness, Who::A1, "apex.example").await;
    let apex = record(
        &harness,
        Who::A1,
        json!({ "zone": zone, "type": "A", "name": "@", "value": "192.0.2.7" }),
    )
    .await;
    let id = apex["id"].as_str().expect("an id").to_owned();
    let names = async |scope: Value| {
        let page = harness
            .call(Who::A1, "dns.record.list", json!({ "scope": scope }))
            .await;
        data(&page)["data"]
            .as_array()
            .expect("a page")
            .iter()
            .filter(|row| row["fixed"] == json!(false))
            .map(|row| row["name"].as_str().expect("a name").to_owned())
            .collect::<Vec<_>>()
    };

    assert_eq!(
        names(json!({ "zone_id": zone, "nameservers": "1" })).await,
        ["apex.example"]
    );
    assert_eq!(names(json!({ "zone_id": zone })).await, ["@"]);
    let opened = harness
        .call(Who::A1, "dns.record.get", json!({ "id": id }))
        .await;
    assert_eq!(data(&opened)["name"], json!("@"));
    harness.finish().await;
}

#[tokio::test]
async fn record_numbers_admit_no_unlimited_and_priority_starts_at_ten() {
    let site = Site::new();
    let harness = dns(&site).await;
    for function in ["dns.record.create", "dns.record.edit"] {
        let descriptor = harness
            .registry()
            .function(function)
            .expect("the record function is registered")
            .descriptor()
            .clone();
        let properties = &descriptor.params.as_value()["properties"];
        for field in ["priority", "weight", "port"] {
            assert_eq!(
                properties[field]["x-ui"]["unlimited"],
                json!(false),
                "{function} {field}"
            );
        }
    }
    let descriptor = harness
        .registry()
        .function("dns.record.create")
        .expect("dns.record.create is registered")
        .descriptor()
        .clone();
    let properties = &descriptor.params.as_value()["properties"];
    assert_eq!(properties["priority"]["default"], json!(10));
    assert_eq!(properties["weight"]["default"], json!(0));
    assert_eq!(properties["port"]["default"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn a_new_outside_address_replaces_the_old_one_in_the_records_only_when_asked() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::settings::MODULE)
        .boot()
        .await;
    let listed = harness
        .call(Who::Admin, "host.address.list", json!({}))
        .await;
    let inner = data(&listed)["data"][0]["id"]
        .as_str()
        .expect("the main address")
        .to_owned();
    let mut zones = Vec::new();
    for (who, name, records) in [
        (
            Who::A1,
            "one.example",
            vec![
                ("A", "@", inner.clone()),
                ("A", "@", "203.0.113.10".to_owned()),
                ("A", "www", inner.clone()),
                ("A", "www", inner.clone()),
                ("A", "far", "192.0.2.77".to_owned()),
                ("TXT", "@", format!("\"{inner}\"")),
            ],
        ),
        (Who::A2, "two.example", vec![("A", "@", inner.clone())]),
        (
            Who::A1,
            "three.example",
            vec![("A", "@", "192.0.2.77".to_owned())],
        ),
    ] {
        let zone = create(&harness, who, name).await;
        for (kind, name, value) in records {
            let params = json!({ "zone": zone, "type": kind, "name": name, "value": value });
            record(&harness, who, params).await;
        }
        zones.push(zone);
    }
    let serials = async || {
        let mut serials = Vec::new();
        for zone in &zones {
            serials.push(serial(&harness, zone).await);
        }
        serials
    };
    let pointing = async |address: &str| {
        let sql = format!(
            "SELECT z.name || ' ' || r.type || ' ' || r.name FROM dns_record r JOIN dns_zone z ON z.id = r.zone_id \
             WHERE r.value = '{address}' ORDER BY 1"
        );
        rows(&harness, &sql).await
    };
    let edit = async |outside: Value, records: bool| {
        let params = json!({ "id": inner, "outside": outside, "records": records });
        data(&harness.call(Who::Admin, "host.address.edit", params).await);
    };
    let held = [
        "one.example A @",
        "one.example A www",
        "one.example A www",
        "two.example A @",
    ];
    let moved = ["one.example A @", "one.example A www", "two.example A @"];
    let before = serials().await;
    let read = harness
        .call(Who::Admin, "host.address.get", json!({ "id": inner }))
        .await;
    assert_eq!(data(&read)["recordsOffered"], json!(true));

    edit(json!("203.0.113.10"), false).await;
    assert_eq!(pointing(&inner).await, held);
    assert_eq!(serials().await, before);
    edit(Value::Null, false).await;

    edit(json!("203.0.113.10"), true).await;
    assert!(pointing(&inner).await.is_empty());
    assert_eq!(pointing("203.0.113.10").await, moved);
    let deleted = "SELECT count(*)::text FROM keel_outbox WHERE type = 'dns.record.deleted'";
    assert_eq!(rows(&harness, deleted).await, ["2"]);
    assert_eq!(
        pointing("192.0.2.77").await,
        ["one.example A far", "three.example A @"]
    );
    assert_eq!(serials().await, [before[0] + 1, before[1] + 1, before[2]]);
    zone_file_has(
        &site,
        "two.example",
        &["@ 3600 IN A 203.0.113.10".to_owned()],
    )
    .await;

    edit(Value::Null, true).await;
    assert_eq!(pointing(&inner).await, moved);
    harness.finish().await;
}

#[tokio::test]
async fn an_assistant_adds_edits_and_deletes_one_record_at_a_time_and_leaves_its_mark() {
    let site = Site::new();
    let harness = audited(&site).await;
    let zone = create(&harness, Who::A1, "example.org").await;
    served(&harness, &site, &zone, "example.org").await;
    let reading = harness.assistant(Who::A1, &[]);
    let changing = harness.assistant(Who::A1, &[AssistantRight::Change]);
    let removing = harness.assistant(Who::A1, &[AssistantRight::Remove]);
    let added = json!({ "zone": zone, "type": "A", "name": "www", "value": "192.0.2.7" });
    for assistant in [&reading, &removing] {
        let reply = harness
            .call_as_principal(assistant, "dns.record.create", added.clone())
            .await;
        assert_eq!(
            reply.error().expect("a refusal").key,
            "keel.error.token_scope"
        );
    }

    let function = "dns.record.create";
    let created = traced(&harness, &changing, "req-create", function, added).await;
    let id = created["id"].clone();
    zone_file_has(
        &site,
        "example.org",
        &["www 3600 IN A 192.0.2.7".to_owned()],
    )
    .await;
    let edit = json!({ "id": id, "type": "A", "name": "www", "value": "192.0.2.8", "ttl": 300 });
    traced(&harness, &changing, "req-edit", "dns.record.edit", edit).await;
    zone_file_has(&site, "example.org", &["www 300 IN A 192.0.2.8".to_owned()]).await;
    let other = record(
        &harness,
        Who::A1,
        json!({ "zone": zone, "type": "A", "name": "kept", "value": "192.0.2.9" }),
    )
    .await;

    for (assistant, ids, key) in [
        (&changing, json!([id]), "keel.error.token_scope"),
        (
            &removing,
            json!([id, other["id"]]),
            "keel.error.assistant.one",
        ),
    ] {
        let reply = harness
            .call_as_principal(assistant, "dns.record.delete", json!({ "ids": ids }))
            .await;
        assert_eq!(reply.error().expect("a refusal").key, key);
    }
    let function = "dns.record.delete";
    let single = json!({ "ids": [id] });
    let deleted = traced(&harness, &removing, "req-delete", function, single).await;
    assert_eq!(deleted, json!({ "deleted": 1 }));
    let left = "SELECT name FROM dns_record WHERE name IN ('www', 'kept')";
    assert_eq!(rows(&harness, left).await, ["kept"]);

    for request in ["req-create", "req-edit", "req-delete"] {
        assert_eq!(
            unmarked(&harness, request).await,
            Vec::<String>::new(),
            "{request}"
        );
    }
    harness.finish().await;
}
