use keel::prelude::*;
use keel::sdk::chrono::Duration;
use keel_testkit::{Harness, Who, tokio};

use crate::support::{Site, composed, create, data, eventually, rows, state_becomes};

const SOFTWARE: &str = "hosting.service.software";
const SITE: &str = "hosting.site.widget";
const DATABASE: &str = "hosting.database.widget";

fn queries(site: &Site) -> usize {
    site.calls()
        .iter()
        .filter(|line| line.starts_with("dpkg-query "))
        .count()
}

async fn booted(site: &Site) -> Harness {
    composed(site)
        .clock("2026-09-25T00:00:00Z".parse().expect("an instant"))
        .section(
            "hosting_database",
            json!({ "dumps_dir": site.path("dumps").display().to_string() }),
        )
        .boot()
        .await
}

#[tokio::test]
async fn the_software_card_asks_the_agent_once_an_hour_and_keeps_its_answer_while_the_agent_is_silent()
 {
    let site = Site::new();
    let harness = booted(&site).await;
    let first = data(&harness.call(Who::Admin, SOFTWARE, json!({})).await).clone();
    assert_eq!(first["nginx"], json!("1.26.3-3+deb13u1"));
    assert_eq!(first["php"], json!("8.4"));
    assert_eq!(first["mariadb"], json!("1:11.8.3-0+deb13u1"));
    assert_eq!(first["postfix"], json!("3.10.5-1~deb13u1"));
    assert_eq!(first["dovecot"], json!("1:2.4.1+dfsg1-6"));
    assert_eq!(first["vsftpd"], json!(null));
    assert_eq!(first["bind"], json!(null));
    let asked = queries(&site);
    assert_eq!(asked, 7);

    for _ in 0..2 {
        let again = harness.call(Who::Admin, SOFTWARE, json!({})).await;
        assert_eq!(data(&again), &first);
    }
    harness.clock().advance(Duration::minutes(59));
    let almost = harness.call(Who::Admin, SOFTWARE, json!({})).await;
    assert_eq!(data(&almost), &first);
    assert_eq!(queries(&site), asked);

    harness.clock().advance(Duration::minutes(2));
    site.silence("dpkg-query", true);
    let kept = harness.call(Who::Admin, SOFTWARE, json!({})).await;
    assert_eq!(data(&kept), &first);
    assert_eq!(queries(&site), asked + 1);

    site.silence("dpkg-query", false);
    let renewed = harness.call(Who::Admin, SOFTWARE, json!({})).await;
    assert_eq!(data(&renewed), &first);
    assert_eq!(queries(&site), asked + 1 + 7);
    let held = harness.call(Who::Admin, SOFTWARE, json!({})).await;
    assert_eq!(data(&held), &first);
    assert_eq!(queries(&site), asked + 1 + 7);

    for who in [Who::Reseller, Who::A1] {
        let refused = harness.call(who, SOFTWARE, json!({})).await;
        assert_eq!(refused.status(), 403, "{who}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_silent_agent_with_nothing_kept_fails_the_software_card_instead_of_showing_blanks() {
    let site = Site::new();
    site.silence("dpkg-query", true);
    let harness = booted(&site).await;
    let reply = harness.call(Who::Admin, SOFTWARE, json!({})).await;
    assert!(reply.error().is_some(), "{:?}", reply.data());
    harness.finish().await;
}

async fn site_and_database(harness: &Harness, who: Who, name: &str) {
    let user = create(harness, who, name).await;
    state_becomes(harness, &user, "active").await;
    let site = harness
        .call(
            who,
            "hosting.site.create",
            json!({ "user": user, "domain": format!("{name}.example"), "php": "8.4" }),
        )
        .await;
    data(&site);
    let database = harness
        .call(
            who,
            "hosting.database.create",
            json!({ "name": format!("hp_{name}_wp") }),
        )
        .await;
    data(&database);
}

#[tokio::test]
async fn the_site_and_database_counters_count_the_scope_of_the_caller_and_name_a_series_only_where_one_fits()
 {
    let site = Site::new();
    let harness = booted(&site).await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1.to_string(),
        harness.fixtures().accounts.a2.to_string(),
    );
    let _ = a2;
    site_and_database(&harness, Who::A1, "alice").await;
    site_and_database(&harness, Who::A2, "bob").await;
    site_and_database(&harness, Who::Unrelated, "carol").await;
    eventually("three sites rows", async || {
        rows(&harness, "SELECT count(*)::text FROM hosting_site").await == ["3"]
    })
    .await;

    for (function, count, total) in [
        (SITE, "hosting.site.count", "hosting.site.total"),
        (DATABASE, "hosting.database.count", "hosting.database.total"),
    ] {
        let own = harness.call(Who::A1, function, json!({})).await;
        assert_eq!(
            data(&own),
            &json!({ "value": 1.0, "unit": "count", "series": count, "subject": a1 }),
            "{function}"
        );
        let carol = harness.call(Who::Unrelated, function, json!({})).await;
        assert_eq!(data(&carol)["value"], json!(1.0), "{function}");
        let subtree = harness.call(Who::Reseller, function, json!({})).await;
        assert_eq!(
            data(&subtree),
            &json!({ "value": 2.0, "unit": "count" }),
            "{function}"
        );
        let everything = harness.call(Who::Admin, function, json!({})).await;
        assert_eq!(
            data(&everything),
            &json!({ "value": 3.0, "unit": "count", "series": total }),
            "{function}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_home_page_offers_each_level_its_tiles_and_only_an_administrator_the_server_cards() {
    let site = Site::new();
    let harness = booted(&site).await;
    let http = harness.http().await;
    let mut seen = Vec::new();
    for who in [Who::Admin, Who::Reseller, Who::A1] {
        let answer = http.get(who, "/api/v1/boot").await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let boot = answer.json();
        let cards: Vec<String> = boot["dashboard"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|widget| widget["func"].as_str().expect("a function").to_owned())
            .collect();
        let tiles: Vec<String> = boot["shortcuts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|tile| tile["screen"].as_str().expect("a screen").to_owned())
            .collect();
        seen.push((cards, tiles));
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
    let [admin, reseller, user]: [(Vec<String>, Vec<String>); 3] =
        seen.try_into().expect("three pages");
    assert!(
        admin.1.iter().any(|tile| tile == "backup.create"),
        "{:?}",
        admin.1
    );
    for (tiles, is_admin) in [(&admin.1, true), (&reseller.1, false), (&user.1, false)] {
        let mut tiles = tiles.clone();
        tiles.retain(|tile| !is_admin || tile != "backup.create");
        tiles.sort();
        assert_eq!(
            tiles,
            [
                "hosting.database.create",
                "hosting.site.create",
                "hosting.user.create"
            ]
        );
    }
    for func in [SOFTWARE, "stats.series"] {
        assert!(admin.0.iter().any(|card| card == func), "{:?}", admin.0);
        for other in [&reseller.0, &user.0] {
            assert!(!other.iter().any(|card| card == func), "{other:?}");
        }
    }
    for cards in [&admin.0, &reseller.0, &user.0] {
        assert!(cards.iter().any(|card| card == SITE), "{cards:?}");
        assert!(cards.iter().any(|card| card == DATABASE), "{cards:?}");
    }
}

#[tokio::test]
async fn one_request_carries_every_card_of_the_home_page_as_the_calls_of_its_functions_answer_it() {
    let site = Site::new();
    let harness = booted(&site).await;
    let user = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &user, "active").await;
    let http = harness.http().await;
    let mut kinds = Vec::new();
    for who in [Who::Admin, Who::A1] {
        let boot = http.get(who, "/api/v1/boot").await.json();
        let answer = http.get(who, "/api/v1/home?wait=true").await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let home = answer.json();
        let widgets = boot["dashboard"].as_array().expect("the dashboard");
        let cards = home["cards"].as_array().expect("the cards");
        assert_eq!(widgets.len(), cards.len(), "{who}");
        for (widget, card) in widgets.iter().zip(cards) {
            let func = widget["func"].as_str().expect("a function");
            assert_eq!(card["func"], widget["func"], "{who}");
            assert_eq!(card["state"]["phase"], json!("ready"), "{who}: {card}");
            let body = &card["state"]["body"];
            assert_eq!(body["kind"], widget["kind"], "{who}: {func}");
            kinds.push(body["kind"].clone());
            if body["kind"] == json!("chart") {
                let lines = body["lines"].as_array().expect("the lines");
                let series = widget["query"]["series"].as_array().expect("the series");
                assert_eq!(lines.len(), series.len());
                continue;
            }
            let params = match body["kind"].as_str() {
                Some("list") => json!({
                    "page": 1,
                    "pageSize": widget["limit"].as_u64().unwrap_or(5),
                    "filters": widget["query"].get("filters").cloned().unwrap_or(json!([])),
                }),
                _ => json!({}),
            };
            let reply = harness.call(who, func, params).await;
            let shown = match body["kind"].as_str() {
                Some("stat") => &body["stat"],
                Some("list") => &body["page"],
                Some("offer") => &body["offer"],
                _ => &body["data"],
            };
            assert_eq!(shown, data(&reply), "{who}: {func}");
        }
        let descriptors = home["descriptors"].as_array().expect("the descriptors");
        assert_eq!(descriptors.len(), cards.len(), "{who}");
    }
    for kind in ["stat", "props", "list", "chart"] {
        assert!(kinds.contains(&json!(kind)), "{kind}: {kinds:?}");
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
