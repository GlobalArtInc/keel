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
    for tiles in [&admin.1, &reseller.1, &user.1] {
        let mut tiles = tiles.clone();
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
