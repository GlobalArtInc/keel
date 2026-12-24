use std::fs;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::secondary::{Primary, field_error};
use crate::support::{NAMESERVER, Site, composed, create, data, rows, run_job, state_becomes};

const TICK: &str = "dns.secondary.tick";
const GET: &str = "dns.settings.get";
const EDIT: &str = "dns.settings.edit";
const ERROR_NAMESERVERS: &str = "dns.settings.error.nameservers";
const SECONDARY: &str = "ns2.example.net";
const ADDRESS: &str = "198.51.100.7";

async fn booted(site: &Site) -> Harness {
    composed(site)
        .module(&keel_system::settings::MODULE)
        .boot()
        .await
}

async fn stamp(harness: &Harness, id: &str) -> String {
    rows(
        harness,
        &format!(
            "SELECT serial || ' ' || state || ' ' || coalesce(transfer_digest, '-') \
             FROM dns_zone WHERE id = '{id}'"
        ),
    )
    .await
    .remove(0)
}

fn heads(site: &Site, zone: &str) -> Vec<String> {
    fs::read_to_string(site.zone_file(zone))
        .expect("the zone file")
        .lines()
        .filter(|line| line.starts_with("@ IN "))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn the_settings_form_refuses_localhost_repeats_a_ninth_name_and_a_bad_address() {
    let site = Site::new();
    let harness = booted(&site).await;
    let edit = async |params: Value| harness.call(Who::Admin, EDIT, params).await;
    let nine: Vec<String> = (1..=9).map(|n| format!("ns{n}.globalart.dev")).collect();
    for (nameservers, path) in [
        (json!([]), "nameservers"),
        (json!(["localhost"]), "nameservers[0]"),
        (
            json!(["ns1.globalart.dev", "ns.localhost"]),
            "nameservers[1]",
        ),
        (
            json!(["ns1.globalart.dev", "NS1.GlobalArt.dev"]),
            "nameservers[1]",
        ),
        (
            json!(["ns1.globalart.dev", "ns2.globalart.dev; x"]),
            "nameservers[1]",
        ),
        (json!(nine), "nameservers[8]"),
    ] {
        let refused = edit(json!({ "nameservers": nameservers })).await;
        field_error(&refused, ErrorCode::Validation, path, ERROR_NAMESERVERS);
    }
    for (hostmaster, soa_name, path, key) in [
        ("tech", "", "hostmaster", "dns.settings.error.hostmaster"),
        (
            "te ch@globalart.dev",
            "",
            "hostmaster",
            "dns.settings.error.hostmaster",
        ),
        (
            "te\\ch@globalart.dev",
            "",
            "hostmaster",
            "dns.settings.error.hostmaster",
        ),
        (
            "",
            "ns1.globalart.dev.",
            "soaName",
            "dns.settings.error.soa_name",
        ),
        ("", "a b", "soaName", "dns.settings.error.soa_name"),
    ] {
        let refused = edit(json!({
            "nameservers": ["ns1.globalart.dev"],
            "hostmaster": hostmaster,
            "soaName": soa_name,
        }))
        .await;
        field_error(&refused, ErrorCode::Validation, path, key);
    }
    let user = harness
        .call(
            Who::A1,
            EDIT,
            json!({ "nameservers": ["ns1.globalart.dev"] }),
        )
        .await;
    assert_eq!(user.status(), 403, "{user:?}");
    for (key, value) in [
        ("dns.nameservers", json!(["localhost"])),
        (
            "dns.nameservers",
            json!(["ns1.globalart.dev", "ns1.globalart.dev"]),
        ),
        ("dns.hostmaster", json!("Tech@globalart.dev")),
        ("dns.soa_name", json!("ns0.localhost")),
    ] {
        let refused = harness
            .call(
                Who::Admin,
                "settings.set",
                json!({ "key": key, "value": value }),
            )
            .await;
        assert_eq!(
            refused.error().map(|error| error.code),
            Some(ErrorCode::Validation),
            "{key} {value}: {refused:?}"
        );
    }
    assert_eq!(
        rows(
            &harness,
            "SELECT count(*)::text FROM settings_value WHERE key LIKE 'dns.%'"
        )
        .await,
        ["0"]
    );

    let saved = edit(json!({
        "nameservers": ["NS1.GlobalArt.dev", "ns2.globalart.dev"],
        "hostmaster": "First.Last@GlobalArt.dev",
        "soaName": "",
    }))
    .await;
    assert_eq!(
        data(&saved)["nameservers"],
        json!(["ns1.globalart.dev", "ns2.globalart.dev"])
    );
    assert_eq!(data(&saved)["hostmaster"], "first.last@globalart.dev");
    harness.finish().await;
}

#[tokio::test]
async fn changing_the_list_reapplies_every_active_zone_on_the_next_tick() {
    let site = Site::new();
    let harness = booted(&site).await;
    let mut zones = Vec::new();
    for name in ["globalart.dev", "other.example"] {
        let id = create(&harness, Who::A1, name).await;
        state_becomes(&harness, &id, "active").await;
        zones.push((name, id));
    }
    let before = stamp(&harness, &zones[0].1).await;

    let saved = harness
        .call(
            Who::Admin,
            EDIT,
            json!({
                "nameservers": ["ns1.globalart.dev", "ns2.globalart.dev"],
                "hostmaster": "first.last@globalart.dev",
            }),
        )
        .await;
    assert_eq!(
        data(&saved)["warnings"].as_array().map(Vec::len),
        Some(2),
        "{saved:?}"
    );
    harness
        .call(
            Who::A1,
            "dns.record.create",
            json!({ "zone": zones[0].1, "type": "A", "name": "ns1", "value": "192.0.2.9" }),
        )
        .await;
    let read = harness.call(Who::Admin, GET, json!({})).await;
    let warnings = data(&read)["warnings"].clone();
    assert_eq!(warnings.as_array().map(Vec::len), Some(1), "{read:?}");
    assert!(
        warnings[0]
            .as_str()
            .is_some_and(|text| text.contains("ns2.globalart.dev")),
        "{warnings}"
    );

    run_job(&harness, TICK).await;
    for (name, id) in &zones {
        state_becomes(&harness, id, "active").await;
        let serial: i64 = stamp(&harness, id)
            .await
            .split(' ')
            .next()
            .and_then(|serial| serial.parse().ok())
            .expect("a serial");
        let lines = heads(&site, name);
        assert_eq!(
            lines,
            [
                format!(
                    "@ IN SOA ns1.globalart.dev. first\\.last.globalart.dev. ( {serial} 10800 3600 604800 3600 )"
                ),
                "@ IN NS ns1.globalart.dev.".to_owned(),
                "@ IN NS ns2.globalart.dev.".to_owned(),
            ],
            "{name}"
        );
    }
    assert_ne!(stamp(&harness, &zones[0].1).await, before);
    harness.finish().await;
}

#[tokio::test]
async fn opening_and_saving_the_form_unchanged_reapplies_no_zone() {
    let primary = Primary::boot(|builder| builder.module(&keel_system::settings::MODULE)).await;
    let remote = primary.pair().await;
    primary.register(&remote, SECONDARY, ADDRESS).await;
    let id = primary.zone(Who::A1, "kept.example").await;
    run_job(&primary.harness, TICK).await;
    let applied = stamp(&primary.harness, &id).await;

    let read = primary.harness.call(Who::Admin, GET, json!({})).await;
    let shown = data(&read).clone();
    assert_eq!(shown["nameservers"], json!([NAMESERVER, SECONDARY]));
    assert_eq!(shown["hostmaster"], "hostmaster@example.net");
    assert_eq!(shown["soaName"], "");
    let saved = primary
        .harness
        .call(
            Who::Admin,
            EDIT,
            json!({
                "nameservers": shown["nameservers"],
                "hostmaster": shown["hostmaster"],
                "soaName": shown["soaName"],
            }),
        )
        .await;
    assert_eq!(data(&saved)["nameservers"], shown["nameservers"]);
    run_job(&primary.harness, TICK).await;
    assert_eq!(stamp(&primary.harness, &id).await, applied);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn an_address_or_soa_name_left_out_is_kept_and_an_empty_one_resets() {
    let site = Site::new();
    let harness = booted(&site).await;
    let stored = async || {
        rows(
            &harness,
            "SELECT key || '=' || value::text FROM settings_value \
             WHERE key IN ('dns.hostmaster', 'dns.soa_name') ORDER BY key",
        )
        .await
    };
    let save = async |params: Value| {
        let reply = harness.call(Who::Admin, EDIT, params).await;
        data(&reply);
    };
    save(json!({
        "nameservers": ["ns1.globalart.dev"],
        "hostmaster": "tech@globalart.dev",
        "soaName": "hidden.globalart.dev",
    }))
    .await;
    let set = [
        "dns.hostmaster=\"tech@globalart.dev\"".to_owned(),
        "dns.soa_name=\"hidden.globalart.dev\"".to_owned(),
    ];
    assert_eq!(stored().await, set);
    save(json!({ "nameservers": ["ns2.globalart.dev"] })).await;
    assert_eq!(stored().await, set);
    save(json!({ "nameservers": ["ns2.globalart.dev"], "hostmaster": "", "soaName": "" })).await;
    assert_eq!(stored().await, ["dns.hostmaster=\"\"", "dns.soa_name=\"\""]);
    let missing = harness
        .call(
            Who::Admin,
            EDIT,
            json!({ "hostmaster": "tech@globalart.dev" }),
        )
        .await;
    assert_eq!(
        missing.error().map(|error| error.code),
        Some(ErrorCode::Validation),
        "{missing:?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_settings_form_reads_its_values_through_get_without_a_key() {
    let site = Site::new();
    let harness = booted(&site).await;

    let http = harness.http().await;
    let form = http
        .get(Who::Admin, &format!("/api/v1/functions/{EDIT}"))
        .await;
    assert_eq!(form.status, 200, "{}", form.body);
    assert_eq!(form.json()["ui"]["read"], json!(GET));
    assert_eq!(form.json()["key"], Value::Null);
    http.stop().await.expect("the server stops");

    let shown = harness.call(Who::Admin, GET, json!({})).await;
    let fields = &form_fields(&harness);
    for field in data(&shown).as_object().expect("an answer").keys() {
        if field != "warnings" {
            assert!(fields.contains(field), "{field}");
        }
    }
    harness.finish().await;
}

fn form_fields(harness: &Harness) -> Vec<String> {
    let descriptor = harness
        .registry()
        .function(EDIT)
        .expect("the form is registered")
        .descriptor()
        .clone();
    descriptor.params.as_value()["properties"]
        .as_object()
        .expect("properties")
        .keys()
        .cloned()
        .collect()
}
