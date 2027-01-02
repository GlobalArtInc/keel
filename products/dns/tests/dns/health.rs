use std::time::Instant;

use keel::prelude::*;
use keel::sdk::chrono::Duration;
use keel::sdk::serde_json;
use keel_system::cron::api::Outcome;
use keel_testkit::{Harness, Who, tokio};

use crate::replicas::{
    CREATE, Copy, MANUAL, REPLICA_CREATE, SECRET, SYNC, events, replica_by_hand,
};
use crate::secondary::{Primary, carried, pulled};
use crate::support::{
    Echo, Site, composed, create, data, eventually, job_ends, peered, rows, run_job, run_poll,
    state_becomes,
};

const REPLICA_BEHIND: &str = "dns.replica.behind";
const REPLICA_CONFLICT: &str = "dns.replica.conflict";
const PRIMARY_FAILED: &str = "dns.primary.failed";
const SECONDARY_UNSEEN: &str = "dns.secondary.unseen";
const SECONDARY_BEHIND: &str = "dns.secondary.behind";
const LIST: &str = "dns.secondary.list";
const NAMESERVER: &str = "ns2.example.net";
const NOTIFIED: &str = "198.51.100.7";

async fn open(harness: &Harness, key: &str) -> Vec<Value> {
    rows(
        harness,
        &format!(
            "SELECT json_build_array(subject, severity, params_json)::text FROM notify_problem \
             WHERE key = '{key}' AND cleared_at IS NULL ORDER BY subject"
        ),
    )
    .await
    .iter()
    .map(|row| serde_json::from_str(row).expect("a problem"))
    .collect()
}

async fn one(harness: &Harness, sql: &str) -> String {
    rows(harness, sql).await.remove(0)
}

async fn health_of(copy: &Copy, name: &str) -> String {
    one(
        copy.secondary(),
        &format!(
            "SELECT coalesce(loaded::text, '-') || '|' || coalesce(behind_since::text, '-') \
             || '|' || updated_at::text FROM dns_replica WHERE name = '{name}'"
        ),
    )
    .await
}

async fn reported(primary: &Primary) -> String {
    one(
        &primary.harness,
        "SELECT array_to_string(behind, ',') FROM dns_secondary",
    )
    .await
}

#[tokio::test]
async fn a_replica_behind_for_fifteen_minutes_raises_a_problem_and_clears_it() {
    let copy = Copy::start().await;
    let zone = copy.primary.zone(Who::A1, "late.org").await;
    copy.sync().await;
    let secondary = copy.secondary();
    let label = copy.primary_row("label").await;
    let since = copy.primary_row("synced_at").await;
    let first = health_of(&copy, "late.org").await;
    assert!(first.starts_with(&format!("-|{since}|")), "{first}");
    run_poll(secondary).await;
    assert_eq!(open(secondary, REPLICA_BEHIND).await, Vec::<Value>::new());
    assert_eq!(reported(&copy.primary).await, "");

    secondary.clock().advance(Duration::minutes(16));
    eventually("the primary hears of the late zone", async || {
        copy.sync().await;
        reported(&copy.primary).await == "late.org"
    })
    .await;
    assert_eq!(health_of(&copy, "late.org").await, first);
    run_poll(secondary).await;
    assert_eq!(
        open(secondary, REPLICA_BEHIND).await,
        [json!([copy.source, "warning", { "label": label, "count": 1, "names": "late.org" }])]
    );

    let serial = one(
        &copy.primary.harness,
        &format!("SELECT serial::text FROM dns_zone WHERE id = '{zone}'"),
    )
    .await;
    copy.site
        .named()
        .serve("late.org", serial.parse().expect("a serial"));
    let announced = events(secondary).await;
    copy.sync().await;
    let updated = first.rsplit_once('|').map(|(_, at)| at).unwrap_or_default();
    assert_eq!(
        health_of(&copy, "late.org").await,
        format!("{serial}|-|{updated}")
    );
    assert_eq!(events(secondary).await, announced);
    run_poll(secondary).await;
    assert_eq!(open(secondary, REPLICA_BEHIND).await, Vec::<Value>::new());
    copy.sync().await;
    assert_eq!(reported(&copy.primary).await, "");
    copy.finish().await;
}

#[tokio::test]
async fn a_primary_failing_for_ten_minutes_raises_a_problem() {
    let copy = Copy::start().await;
    copy.primary.zone(Who::A1, "steady.org").await;
    copy.sync().await;
    let secondary = copy.secondary();
    let label = copy.primary_row("label").await;
    let own = copy.remote.own.clone();
    let url = one(
        secondary,
        &format!("SELECT url FROM peer_product WHERE id = '{own}'"),
    )
    .await;
    let point = async |to: &str| {
        rows(
            secondary,
            &format!("UPDATE peer_product SET url = '{to}' WHERE id = '{own}' RETURNING id"),
        )
        .await;
    };
    let failure =
        |error: &str| vec![json!([copy.source, "critical", { "label": label, "error": error }])];

    point("https://127.0.0.1:9").await;
    assert_eq!(job_ends(secondary, SYNC).await, Outcome::Failed);
    run_poll(secondary).await;
    assert_eq!(open(secondary, PRIMARY_FAILED).await, Vec::<Value>::new());
    secondary.clock().advance(Duration::minutes(11));
    assert_eq!(job_ends(secondary, SYNC).await, Outcome::Failed);
    run_poll(secondary).await;
    let failing = open(secondary, PRIMARY_FAILED).await;
    assert_eq!(failing.len(), 1, "{failing:?}");
    let params = &failing[0][2];
    assert_eq!(params["label"], json!(label), "{params}");
    assert_eq!(params["error"], json!("dns.primary.error.unreachable"));
    assert_eq!(params["url"], json!("https://127.0.0.1:9"));
    assert!(params["reason"].is_string(), "{params}");
    let shown = secondary
        .call(Who::Admin, "dns.primary.get", json!({ "id": copy.source }))
        .await;
    assert!(
        data(&shown).get("errorParams").is_none(),
        "{}",
        data(&shown)
    );
    point(&url).await;
    copy.sync().await;
    run_poll(secondary).await;
    assert_eq!(open(secondary, PRIMARY_FAILED).await, Vec::<Value>::new());
    assert_eq!(copy.primary_row("error_params").await, "");

    copy.site.fail_checks(true);
    copy.primary.zone(Who::A1, "broken.example").await;
    copy.sync().await;
    run_poll(secondary).await;
    assert_eq!(
        open(secondary, PRIMARY_FAILED).await,
        failure("zone broken.example/IN: the zone of the test is broken")
    );
    copy.site.fail_checks(false);
    copy.sync().await;
    run_poll(secondary).await;
    assert_eq!(open(secondary, PRIMARY_FAILED).await, Vec::<Value>::new());

    let link = copy.remote.link.clone();
    let scopes = format!("SELECT inbound_scopes_json::text FROM peer_product WHERE id = '{link}'");
    let granted = one(&copy.primary.harness, &scopes).await;
    rows(
        &copy.primary.harness,
        &format!(
            "UPDATE peer_product SET inbound_scopes_json = \
             '{{\"functions\": [\"dns.zone.list\"], \"level\": \"admin\"}}'::jsonb \
             WHERE id = '{link}' RETURNING id"
        ),
    )
    .await;
    secondary.clock().advance(Duration::minutes(11));
    assert_eq!(job_ends(secondary, SYNC).await, Outcome::Failed);
    run_poll(secondary).await;
    let refusal = open(secondary, PRIMARY_FAILED).await;
    assert_eq!(refusal.len(), 1, "{refusal:?}");
    assert_eq!(refusal[0][2]["error"], json!("keel.error.token_scope"));
    assert_eq!(refusal[0][2]["function"], json!("dns.secondary.pull"));
    let reply = secondary
        .call(Who::Admin, "dns.primary.sync", json!({ "id": copy.source }))
        .await;
    let error = reply.error().unwrap_or_else(|| panic!("{reply:?}"));
    assert_eq!(error.key, "dns.primary.error.refused", "{reply:?}");
    assert_eq!(
        error.params["key"],
        json!("The token is not scoped to dns.secondary.pull"),
        "{reply:?}"
    );
    for key in ["dns.primary.error.peer", "dns.primary.error.unheard"] {
        rows(
            secondary,
            &format!(
                "UPDATE dns_primary SET error_params = \
                 jsonb_set(error_params, '{{key}}', to_jsonb('{key}'::text)) \
                 WHERE id = '{}' RETURNING id",
                copy.source
            ),
        )
        .await;
        run_poll(secondary).await;
        let unworded = open(secondary, PRIMARY_FAILED).await;
        assert_eq!(unworded[0][2]["error"], json!("dns.primary.error.refused"));
        assert_eq!(unworded[0][2]["key"], json!(key));
    }
    rows(
        &copy.primary.harness,
        &format!(
            "UPDATE peer_product SET inbound_scopes_json = '{granted}'::jsonb \
             WHERE id = '{link}' RETURNING id"
        ),
    )
    .await;
    copy.sync().await;
    run_poll(secondary).await;
    assert_eq!(open(secondary, PRIMARY_FAILED).await, Vec::<Value>::new());

    data(
        &copy
            .primary
            .harness
            .call(
                Who::Admin,
                "dns.secondary.delete",
                json!({ "ids": [copy.server] }),
            )
            .await,
    );
    assert_eq!(job_ends(secondary, SYNC).await, Outcome::Failed);
    run_poll(secondary).await;
    assert_eq!(
        open(secondary, PRIMARY_FAILED).await,
        failure("dns.secondary.error.unknown")
    );
    copy.finish().await;
}

#[tokio::test]
async fn the_pull_stamps_the_secondary_with_what_it_reports() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let id = primary.register(&remote, NAMESERVER, NOTIFIED).await;
    let stamp = async || {
        let at = primary.harness.clock().now().to_rfc3339();
        one(
            &primary.harness,
            &format!(
                "SELECT (seen_at IS NOT DISTINCT FROM '{at}'::timestamptz)::text || ' ' \
                 || coalesce(seen_at::text, '-') || ' ' || array_to_string(behind, ',') \
                 FROM dns_secondary WHERE id = '{id}'"
            ),
        )
        .await
    };
    let unseen = stamp().await;
    assert!(unseen.starts_with("false - "), "{unseen}");
    let many: Vec<String> = (0..101).map(|at| format!("z{at}.org")).collect();
    for (behind, path, key) in [
        (json!(many), "behind", "keel.schema.maxItems"),
        (
            json!(["a.org", "B.org"]),
            "behind[1]",
            "dns.secondary.error.behind",
        ),
    ] {
        let answer = primary.pull(&remote, json!({ "behind": behind })).await;
        assert_eq!(answer.status, 422, "{}", answer.body);
        let fields = answer.json()["error"]["fields"].clone();
        assert_eq!(fields[0]["path"], json!(path), "{fields}");
        assert_eq!(fields[0]["key"], json!(key), "{fields}");
    }
    assert_eq!(stamp().await, unseen);

    let first = pulled(
        &primary
            .pull(&remote, json!({ "behind": ["b.org", "a.org"] }))
            .await,
    );
    let stamped = stamp().await;
    assert!(
        stamped.starts_with("true ") && stamped.ends_with(" b.org,a.org"),
        "{stamped}"
    );
    let listed = primary.harness.call(Who::Admin, LIST, json!({})).await;
    let row = &data(&listed)["data"][0];
    assert_eq!(row["behind"], json!(["b.org", "a.org"]));
    assert!(row["seenAt"].is_string(), "{row}");
    run_poll(&primary.harness).await;
    assert_eq!(
        open(&primary.harness, SECONDARY_BEHIND).await,
        [
            json!([id, "warning", { "nameserver": NAMESERVER, "count": "2", "names": "a.org, b.org" }])
        ]
    );
    pulled(
        &primary
            .pull(&remote, json!({ "behind": many[..100] }))
            .await,
    );
    run_poll(&primary.harness).await;
    assert_eq!(
        open(&primary.harness, SECONDARY_BEHIND).await,
        [json!([id, "warning", {
            "nameserver": NAMESERVER,
            "count": "100+",
            "names": "z0.org, z1.org, z10.org, z11.org, z12.org",
        }])]
    );

    primary.harness.clock().advance(Duration::minutes(1));
    let digest = first["digest"].clone();
    assert_eq!(
        pulled(&primary.pull(&remote, json!({ "digest": digest })).await),
        json!({ "digest": digest })
    );
    let again = stamp().await;
    assert!(
        again.starts_with("true ") && again.ends_with(' ') && again != stamped,
        "{again}"
    );
    run_poll(&primary.harness).await;
    assert_eq!(
        open(&primary.harness, SECONDARY_BEHIND).await,
        Vec::<Value>::new()
    );
    eventually("the audit of the creation", async || {
        rows(
            &primary.harness,
            "SELECT count(*)::text FROM audit_call WHERE function = 'dns.secondary.create'",
        )
        .await
            == ["1"]
    })
    .await;
    assert_eq!(
        rows(
            &primary.harness,
            "SELECT count(*)::text FROM audit_call WHERE function = 'dns.secondary.pull'",
        )
        .await,
        ["0"]
    );
    assert_eq!(
        rows(
            &primary.harness,
            "SELECT type FROM keel_outbox WHERE type LIKE 'dns.secondary.%'",
        )
        .await,
        ["dns.secondary.created"]
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_secondary_unseen_for_ten_minutes_raises_a_problem() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let id = primary.register(&remote, NAMESERVER, NOTIFIED).await;
    run_poll(&primary.harness).await;
    assert_eq!(
        open(&primary.harness, SECONDARY_UNSEEN).await,
        Vec::<Value>::new()
    );
    primary.harness.clock().advance(Duration::minutes(11));
    run_poll(&primary.harness).await;
    assert_eq!(
        open(&primary.harness, SECONDARY_UNSEEN).await,
        [json!([id, "warning", { "nameserver": NAMESERVER }])]
    );
    pulled(&primary.pull(&remote, json!({})).await);
    run_poll(&primary.harness).await;
    assert_eq!(
        open(&primary.harness, SECONDARY_UNSEEN).await,
        Vec::<Value>::new()
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn held_replicas_raise_one_problem_per_primary() {
    let copy = Copy::start().await;
    for name in ["a.org", "b.org", "c.org"] {
        copy.primary.zone(Who::A1, name).await;
    }
    for name in ["b.org", "c.org"] {
        let local = create(copy.secondary(), Who::A2, name).await;
        state_becomes(copy.secondary(), &local, "active").await;
    }
    copy.sync().await;
    assert_eq!(
        copy.replicas().await,
        [
            "a.org active",
            "b.org held dns.replica.error.taken",
            "c.org held dns.replica.error.taken"
        ]
    );
    let label = copy.primary_row("label").await;
    run_poll(copy.secondary()).await;
    assert_eq!(
        open(copy.secondary(), REPLICA_CONFLICT).await,
        [json!([copy.source, "warning", { "label": label, "count": 2, "names": "b.org, c.org" }])]
    );
    copy.finish().await;
}

#[tokio::test]
async fn a_dead_bind_ends_the_run_quickly_and_marks_the_copies() {
    let site = Site::new();
    let harness = peered(composed(&site)).boot().await;
    let created = harness
        .call(
            Who::Admin,
            CREATE,
            json!({ "label": "legacy", "addresses": [MANUAL] }),
        )
        .await;
    let source = data(&created)["id"].as_str().expect("an id").to_owned();
    rows(
        &harness,
        &format!(
            "INSERT INTO dns_replica (id, primary_id, name, serial, state, created_at, updated_at) \
             SELECT '01J9Q3W6B1R8N5X2K4T7M' || lpad(n::text, 5, '0'), '{source}', \
             'z' || lpad(n::text, 3, '0') || '.example', 7, 'active', now(), now() \
             FROM generate_series(1, 200) AS n RETURNING id"
        ),
    )
    .await;
    for at in 1..=200 {
        site.named().serve(&format!("z{at:03}.example"), 7);
    }
    let count = async |filter: &str| {
        one(
            &harness,
            &format!("SELECT count(*)::text FROM dns_replica WHERE {filter}"),
        )
        .await
    };
    run_job(&harness, SYNC).await;
    assert_eq!(count("loaded = 7 AND behind_since IS NULL").await, "200");

    site.named().silence(true);
    let started = Instant::now();
    run_job(&harness, SYNC).await;
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    assert_eq!(
        count("loaded IS NULL AND behind_since IS NOT NULL").await,
        "200"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_broken_replica_row_is_skipped_and_the_others_are_measured() {
    let site = Site::new();
    let harness = peered(composed(&site)).boot().await;
    let created = harness
        .call(
            Who::Admin,
            CREATE,
            json!({ "label": "legacy", "addresses": [MANUAL] }),
        )
        .await;
    let source = data(&created)["id"].as_str().expect("an id").to_owned();
    let broken = "01J9Q3W6B1R8N5X2K4T7M00002";
    rows(
        &harness,
        &format!(
            "INSERT INTO dns_replica \
             (id, primary_id, name, serial, loaded, behind_since, state, created_at, updated_at) \
             VALUES ('01J9Q3W6B1R8N5X2K4T7M00001', '{source}', 'good.example', 7, NULL, NULL, \
             'active', now(), now()), \
             ('{broken}', '{source}', 'broken.example', 4294967296, 5, now(), 'active', now(), now()), \
             ('01J9Q3W6B1R8N5X2K4T7M00003', '{source}', 'held.example', 7, 7, now(), 'held', \
             now(), now()) RETURNING id"
        ),
    )
    .await;
    for name in ["good.example", "broken.example"] {
        site.named().serve(name, 7);
    }
    assert_eq!(job_ends(&harness, SYNC).await, Outcome::Failed);
    assert_eq!(
        rows(
            &harness,
            "SELECT name || ' ' || coalesce(loaded::text, '-') || ' ' \
             || (behind_since IS NULL)::text FROM dns_replica ORDER BY name"
        )
        .await,
        [
            "broken.example 5 false",
            "good.example 7 true",
            "held.example - true"
        ]
    );
    let run = one(
        &harness,
        &format!(
            "SELECT error FROM cron_run WHERE job = '{SYNC}' AND outcome = 'failed' \
             ORDER BY started_at DESC LIMIT 1"
        ),
    )
    .await;
    assert!(
        run.contains("dns.replica.error.stored") && run.contains(broken),
        "{run}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_output_of_a_refused_check_is_masked_where_it_is_kept() {
    let site = Site::new();
    let harness = peered(composed(&site)).boot().await;
    let created = harness
        .call(
            Who::Admin,
            CREATE,
            json!({
                "label": "legacy",
                "addresses": [MANUAL],
                "key": { "name": "transfer.example.net", "algorithm": "hmac-sha512", "secret": SECRET },
            }),
        )
        .await;
    let source = data(&created)["id"].as_str().expect("an id").to_owned();
    replica_by_hand(&harness, &source, "kept.example").await;

    site.echo(Echo::Lines);
    data(
        &harness
            .call(
                Who::Admin,
                REPLICA_CREATE,
                json!({ "primary": source, "name": "fresh.example" }),
            )
            .await,
    );
    let sql = "SELECT state FROM dns_replica WHERE name = 'fresh.example'";
    eventually("the fresh replica refused", async || {
        rows(&harness, sql).await == ["error"]
    })
    .await;
    let kept = [
        one(
            &harness,
            "SELECT error FROM dns_replica WHERE name = 'fresh.example'",
        )
        .await,
        one(
            &harness,
            &format!("SELECT error FROM dns_primary WHERE id = '{source}'"),
        )
        .await,
    ];
    site.echo(Echo::Keys);
    assert_eq!(job_ends(&harness, SYNC).await, Outcome::Failed);
    let run = one(
        &harness,
        &format!(
            "SELECT error FROM cron_run WHERE job = '{SYNC}' AND outcome = 'failed' \
             ORDER BY started_at DESC LIMIT 1"
        ),
    )
    .await;
    site.echo(Echo::Off);
    for (text, mark) in kept.iter().zip(["fresh.example", "keel-dns-primary-"]) {
        assert!(
            text.contains(mark) && text.contains("secret \"***\""),
            "{text}"
        );
    }
    assert!(run.contains("secret \\\"***\\\""), "{run}");
    assert_eq!(carried(&harness, SECRET).await, Vec::<String>::new());
    harness.finish().await;
}
