use std::fs;
use std::os::unix::fs::PermissionsExt;

use keel::prelude::*;
use keel::sdk::runtime::CallBuilder;
use keel::types::Via;
use keel_testkit::{Harness, Who, tokio};

use crate::replicas::Copy;
use crate::support::{Site, composed, create, data, eventually, rows, state_becomes};

const SETTLED: &str =
    "SELECT count(*)::text FROM keel_outbox WHERE type = 'keel.component.settled'";

async fn switch(harness: &Harness, verb: &str) {
    let before = rows(harness, SETTLED).await;
    let function = format!("keel.component.{verb}");
    let ids = json!({ "ids": ["dns"] });
    let pressed = harness.call(Who::Admin, &function, ids).await;
    assert_eq!(data(&pressed)["services"], json!(["named"]));
    eventually(&format!("named is {verb}"), async || {
        rows(harness, SETTLED).await != before
    })
    .await;
}

async fn written(harness: &Harness, name: &str) {
    let mut inside = harness.principal(Who::A1).clone();
    inside.via = Via::Internal;
    let params = json!({ "name": name });
    let made = harness
        .call_as_principal(&inside, "dns.zone.create", params)
        .await;
    let id = data(&made)["id"].as_str().expect("an id");
    state_becomes(harness, id, "active").await;
}

#[tokio::test]
async fn keeldns_declares_dns_and_it_says_the_bind_it_runs_on_and_the_zones_it_holds() {
    let site = Site::new();
    let dpkg = site.path("bin").join("dpkg-query");
    fs::write(
        &dpkg,
        "#!/bin/sh\nprintf 'bind9\\tii \\t1:9.20.11-4+deb13u1\\n'\n",
    )
    .expect("the stub");
    fs::set_permissions(&dpkg, fs::Permissions::from_mode(0o755)).expect("the stub mode");
    let policy = format!(
        "policy:
  packages: {{ allow: [bind9] }}
  products:
    dns: {{ drop_in_prefix: keel-dns- }}
  tools: {{ dpkg_query: {} }}
",
        dpkg.display()
    );
    let harness = composed(&site).agent(&policy).boot().await;
    create(&harness, Who::A1, "example.net").await;
    let components = harness.registry().components();
    let declared: Vec<&str> = components
        .definitions()
        .iter()
        .map(|def| def.id())
        .collect();
    assert_eq!(declared, ["dns"]);
    let call = CallBuilder::new(harness.principal(Who::Admin).clone(), "facts")
        .services(harness.registry().services().clone())
        .read(harness.db().clone())
        .call(());
    let facts = components.definitions()[0]
        .gather(call)
        .await
        .expect("the facts");
    assert_eq!(
        facts,
        Some(
            ComponentFacts::new()
                .package("BIND", "9.20.11".to_owned())
                .holds("dns.component.zones", 1)
                .affects("dns.component.secondaries", 1)
                .affects("dns.component.outside", 1)
        )
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_name_server_that_is_off_writes_its_zones_asks_nobody_and_catches_up_when_it_is_on() {
    let copy = Copy::start().await;
    let first = "first.example active";
    copy.primary.zone(Who::A1, "first.example").await;
    copy.sync().await;
    assert_eq!(copy.replicas().await, [first]);

    switch(copy.secondary(), "off").await;
    written(copy.secondary(), "own.example").await;
    assert!(copy.site.zone_file("own.example").exists());
    let include = copy.site.include("own.example").display().to_string();
    assert!(copy.site.index().contains(&include));
    copy.primary.zone(Who::A1, "second.example").await;
    copy.sync().await;
    assert_eq!(copy.replicas().await, [first]);

    switch(copy.secondary(), "on").await;
    let second = "second.example active";
    eventually("the zones of the other server are asked for", async || {
        copy.replicas().await == [first, second]
    })
    .await;
    let calls = copy.site.read("systemctl.calls");
    let switched: Vec<&str> = calls
        .lines()
        .filter(|call| call.contains("--now"))
        .collect();
    assert_eq!(switched, ["disable --now named", "enable --now named"]);

    switch(&copy.primary.harness, "off").await;
    written(&copy.primary.harness, "third.example").await;
    copy.sync().await;
    let third = "third.example active";
    assert_eq!(copy.replicas().await, [first, second, third]);
    copy.finish().await;
}
