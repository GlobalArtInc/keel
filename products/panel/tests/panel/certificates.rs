use std::fs;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::Duration as Span;
use keel_testkit::{Builder, Harness, Reply, Who, tokio};

use crate::remote::execute;
use crate::restored::forget_the_marks_of;
use crate::sites::{OUTDATED, problems_become};
use crate::support::{Site, composed, create, data, eventually, rows, run_job, state_becomes};

const SOURCE: &str = "hosting_certificate.confirmed";
const REISSUE_JOB: &str = "hosting.certificate.reissue";
const RENEW_JOB: &str = "hosting.certificate.renew";
const POLL_JOB: &str = "notify.problems.poll";
const NOWHERE: &str = "https://127.0.0.1:9/directory";
const ROWS: &str = "SELECT domain || ' ' || kind || ' ' || state || ' ' || coalesce(error, '-') || ' ' || coalesce(installed, '-') || ' ' || confirmed FROM hosting_certificate ORDER BY domain";
const AWAITED: &str = "pending hosting.certificate.error.awaited - true";
const LOST: &str = "error hosting.certificate.error.lost - true";
const QUEUE: &str = "SELECT reissue_tries || ' ' || extract(epoch FROM reissue_at)::bigint FROM hosting_certificate WHERE kind = 'acme'";
const SETTLE: Duration = Duration::from_millis(500);

pub(crate) fn with_certificates(site: &Site) -> Builder {
    composed(site).section(
        "hosting_certificate",
        json!({
            "certs_dir": site.path("certs").display().to_string(),
            "challenges_dir": site.path("acme").display().to_string(),
        }),
    )
}

async fn started_again(harness: Harness, site: &Site) -> Harness {
    let database = harness.stop().await;
    with_certificates(site).database(database).boot().await
}

async fn hosted(harness: &Harness, site: &Site, user: &str, domain: &str) -> (String, String) {
    let made = harness
        .call(
            Who::A1,
            "hosting.site.create",
            json!({ "user": user, "domain": domain }),
        )
        .await;
    let id = data(&made)["id"].as_str().expect("a site id").to_owned();
    let stem = uploaded(harness, site, &id, domain).await;
    (id, stem)
}

pub(crate) async fn upload(harness: &Harness, id: &str, domain: &str) -> Reply {
    let key = rcgen::KeyPair::generate().expect("a key");
    let certificate = rcgen::CertificateParams::new(vec![domain.to_owned()])
        .expect("certificate parameters")
        .self_signed(&key)
        .expect("a certificate");
    harness
        .call(
            Who::A1,
            "hosting.certificate.upload",
            json!({ "site": id, "certificate": certificate.pem(), "key": key.serialize_pem() }),
        )
        .await
}

pub(crate) async fn uploaded(harness: &Harness, site: &Site, id: &str, domain: &str) -> String {
    data(&upload(harness, id, domain).await);
    let sql = format!(
        "SELECT installed FROM hosting_certificate WHERE domain = '{domain}' AND state = 'active' AND confirmed"
    );
    eventually("the uploaded pair is served", async || {
        !rows(harness, &sql).await.is_empty() && block(site, domain).contains("listen 443 ssl;")
    })
    .await;
    rows(harness, &sql).await.remove(0)
}

fn block(site: &Site, domain: &str) -> String {
    fs::read_to_string(site.vhost(domain)).unwrap_or_default()
}

fn called(site: &Site, command: &str) -> usize {
    site.calls().iter().filter(|call| *call == command).count()
}

async fn becomes(harness: &Harness, expected: &[String]) {
    eventually(&format!("{expected:?}"), async || {
        rows(harness, ROWS).await == expected
    })
    .await;
}

async fn ordered(harness: &Harness, times: usize) {
    let sql = "SELECT count(*) || ' ' || count(*) FILTER (WHERE state IN ('queued', 'running')) FROM task_job WHERE function = 'hosting.certificate.issue'";
    eventually(&format!("{times} finished orders"), async || {
        rows(harness, sql).await == [format!("{times} 0")]
    })
    .await;
}

async fn refused(harness: &Harness) {
    let shown = rows(harness, ROWS).await;
    assert!(
        shown[0].starts_with("acme.example acme error ")
            && !shown[0].contains("hosting.certificate.error."),
        "{shown:?}"
    );
}

#[tokio::test]
async fn a_site_whose_files_are_gone_opens_without_tls_and_its_certificate_is_ordered_with_growing_pauses()
 {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let directory = json!({ "key": "hosting.certificate.directory", "value": NOWHERE });
    data(&harness.call(Who::Admin, "settings.set", directory).await);
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let (ours, _) = hosted(&harness, &site, &user, "acme.example").await;
    hosted(&harness, &site, &user, "own.example").await;
    execute(
        &harness,
        "UPDATE hosting_certificate SET not_after = created_at + interval '5 days'",
    )
    .await;
    execute(
        &harness,
        "UPDATE hosting_certificate SET kind = 'acme' WHERE domain = 'acme.example'",
    )
    .await;
    forget_the_marks_of(&harness, SOURCE).await;
    for domain in ["acme.example", "own.example"] {
        fs::remove_file(site.vhost(domain)).expect("the block goes");
    }
    fs::remove_dir_all(site.path("certs")).expect("the pairs go");
    fs::create_dir(site.path("certs")).expect("an empty root");
    site.check_pairs();

    let harness = started_again(harness, &site).await;
    let lost = [
        format!("acme.example acme {AWAITED}"),
        format!("own.example uploaded {LOST}"),
    ];
    becomes(&harness, &lost).await;
    eventually("both sites are served without TLS", async || {
        ["acme.example", "own.example"].iter().all(|domain| {
            let block = block(&site, domain);
            block.contains("listen 80;") && !block.contains("listen 443")
        })
    })
    .await;
    run_job(&harness, POLL_JOB).await;
    let raised = "SELECT count(*)::text FROM notify_problem WHERE key = 'hosting.certificate.expiring' AND open";
    assert_eq!(rows(&harness, raised).await, ["0"]);

    let start = harness.clock().now();
    let queued = |tries: i32, hours: i64| {
        let due = harness.clock().now() + Span::hours(hours);
        [format!("{tries} {}", due.timestamp())]
    };
    run_job(&harness, REISSUE_JOB).await;
    ordered(&harness, 1).await;
    refused(&harness).await;
    assert_eq!(rows(&harness, QUEUE).await, queued(1, 1));
    run_job(&harness, REISSUE_JOB).await;
    ordered(&harness, 1).await;
    harness.clock().set(start + Span::minutes(61));
    execute(
        &harness,
        "UPDATE hosting_certificate SET error = 'hosting.certificate.error.paused' WHERE kind = 'acme'",
    )
    .await;
    for job in [RENEW_JOB, REISSUE_JOB] {
        run_job(&harness, job).await;
        ordered(&harness, 2).await;
    }
    assert_eq!(rows(&harness, QUEUE).await, queued(2, 2));

    fs::remove_file(site.vhost("acme.example")).expect("the block goes");
    harness.clock().set(start + Span::hours(9));
    run_job(&harness, REISSUE_JOB).await;
    ordered(&harness, 2).await;

    let by_hand = json!({ "site": ours });
    let asked = harness
        .call(Who::A1, "hosting.certificate.request", by_hand)
        .await;
    data(&asked);
    ordered(&harness, 3).await;
    refused(&harness).await;
    assert_eq!(rows(&harness, QUEUE).await, queued(2, 1));
    harness.finish().await;
}

#[tokio::test]
async fn a_certificate_whose_files_are_there_only_gets_its_mark() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let (_, stem) = hosted(&harness, &site, &user, "own.example").await;
    forget_the_marks_of(&harness, SOURCE).await;
    let row = "SELECT (to_jsonb(c) - 'confirmed')::text FROM hosting_certificate c";
    let state = async |harness: &Harness| (rows(harness, row).await, block(&site, "own.example"));
    let before = state(&harness).await;
    let reloads = called(&site, "systemctl reload nginx");
    site.check_pairs();
    fs::rename(site.path("certs"), site.path("away")).expect("the root is out of reach");

    let harness = started_again(harness, &site).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(state(&harness).await, before);
    assert_eq!(
        rows(&harness, ROWS).await,
        [format!("own.example uploaded active - {stem} false")]
    );
    fs::rename(site.path("away"), site.path("certs")).expect("the root is back");
    becomes(
        &harness,
        &[format!("own.example uploaded active - {stem} true")],
    )
    .await;
    assert_eq!(state(&harness).await, before);
    assert_eq!(called(&site, "systemctl reload nginx"), reloads);
    harness.finish().await;
}

#[tokio::test]
async fn a_row_older_than_the_pair_in_force_takes_that_pair_and_the_site_keeps_tls() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let domains = ["error.example", "pending.example"];
    let mut taken = Vec::new();
    for domain in domains {
        let (_, stem) = hosted(&harness, &site, &user, domain).await;
        taken.push(format!("{domain} uploaded active - {stem} true"));
    }
    let queue = "SELECT not_after || ' ' || reissue_tries || ' ' || coalesce(reissue_at::text, '-') FROM hosting_certificate ORDER BY domain";
    let valid = rows(&harness, queue).await;
    execute(
        &harness,
        "UPDATE hosting_certificate SET installed = 'keel-panel-older-' || domain, not_after = now(), state = split_part(domain, '.', 1), error = 'an earlier reason', reissue_at = now(), reissue_tries = 3",
    )
    .await;
    forget_the_marks_of(&harness, SOURCE).await;
    let blocks = || domains.map(|domain| block(&site, domain));
    let before = blocks();
    let reloads = called(&site, "systemctl reload nginx");
    site.check_pairs();

    let harness = started_again(harness, &site).await;
    becomes(&harness, &taken).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(rows(&harness, queue).await, valid);
    assert_eq!(blocks(), before);
    assert_eq!(called(&site, "systemctl reload nginx"), reloads);
    harness.finish().await;
}

#[tokio::test]
async fn a_start_leaves_a_site_on_https_whose_certificate_the_panel_does_not_hold() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let home = format!("from={};", site.home("shop").display());
    let domains = ["gone.example", "hand.example", "own.example"];
    let mut ids = Vec::new();
    for domain in domains {
        let (id, stem) = hosted(&harness, &site, &user, domain).await;
        ids.push(id);
        let pair = site.path("certs").join(&stem);
        let mut older = block(&site, domain).replace(&home, "from=$document_root;");
        assert!(!older.contains(&home), "{older}");
        if domain == "gone.example" {
            for suffix in ["crt", "key"] {
                fs::remove_file(pair.with_extension(suffix)).expect("the pair goes");
            }
        }
        if domain == "hand.example" {
            let pair = pair.display().to_string();
            older = older.replace(&pair, "/etc/letsencrypt/live/hand.example/pair");
            assert!(!older.contains(&pair), "{older}");
        }
        fs::write(site.vhost(domain), older).expect("the block of an older version");
    }
    let kept = || ["hand.example", "own.example"].map(|domain| block(&site, domain));
    let before = kept();
    execute(&harness, "DELETE FROM hosting_certificate").await;

    let harness = started_again(harness, &site).await;
    let left = |domain: &str| {
        format!(
            "{domain} critical - it serves https and the panel holds no certificate of the site; upload the certificate it uses"
        )
    };
    let open = [left("hand.example"), left("own.example")];
    problems_become(&harness, OUTDATED, &open).await;
    assert_eq!(kept(), before);
    let renewed = block(&site, "gone.example");
    assert!(
        renewed.contains(&home) && !renewed.contains("listen 443"),
        "{renewed}"
    );

    uploaded(&harness, &site, &ids[2], "own.example").await;
    problems_become(&harness, OUTDATED, &open[..1]).await;
    let served = block(&site, "own.example");
    assert!(
        served.contains(&home) && served.contains("listen 443 ssl;"),
        "{served}"
    );
    let edited = harness
        .call(
            Who::A1,
            "hosting.site.edit",
            json!({ "id": ids[1], "root": "hand.example" }),
        )
        .await;
    data(&edited);
    problems_become(&harness, OUTDATED, &[]).await;
    let written = block(&site, "hand.example");
    assert!(
        written.contains(&home) && !written.contains("listen 443"),
        "{written}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_certificate_without_files_stays_as_it_is_until_its_server_block_can_be_read() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let (_, stem) = hosted(&harness, &site, &user, "own.example").await;
    forget_the_marks_of(&harness, SOURCE).await;
    for suffix in ["crt", "key"] {
        fs::remove_file(site.path("certs").join(format!("{stem}.{suffix}")))
            .expect("the pair goes");
    }
    let unreadable = b"\xff\n";
    fs::write(site.vhost("own.example"), unreadable).expect("a block that is not text");
    site.check_pairs();

    let harness = started_again(harness, &site).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        rows(&harness, ROWS).await,
        [format!("own.example uploaded active - {stem} false")]
    );
    assert_eq!(
        fs::read(site.vhost("own.example")).expect("the block"),
        unreadable
    );
    fs::remove_file(site.vhost("own.example")).expect("the block goes");
    becomes(&harness, &[format!("own.example uploaded {LOST}")]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_certificate_the_last_stop_cut_short_says_so_and_only_an_ordered_one_is_ordered_again() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let directory = json!({ "key": "hosting.certificate.directory", "value": NOWHERE });
    data(&harness.call(Who::Admin, "settings.set", directory).await);
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    for domain in ["acme.example", "kept.example", "own.example"] {
        hosted(&harness, &site, &user, domain).await;
    }
    execute(
        &harness,
        "UPDATE hosting_certificate SET state = 'pending', kind = CASE domain WHEN 'own.example' THEN 'uploaded' ELSE 'acme' END",
    )
    .await;
    execute(
        &harness,
        "UPDATE hosting_certificate SET installed = NULL, not_after = NULL WHERE domain <> 'kept.example'",
    )
    .await;

    let harness = started_again(harness, &site).await;
    let shown = "SELECT domain || ' ' || state || ' ' || coalesce(error, '-') || ' ' || (reissue_at IS NOT NULL) FROM hosting_certificate ORDER BY domain";
    assert_eq!(
        rows(&harness, shown).await,
        [
            "acme.example error hosting.certificate.error.interrupted true",
            "kept.example pending - false",
            "own.example error hosting.certificate.error.upload_interrupted false",
        ]
    );
    run_job(&harness, REISSUE_JOB).await;
    ordered(&harness, 1).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_certificate_the_last_stop_cut_short_goes_on_as_what_was_asked_for_last() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let directory = json!({ "key": "hosting.certificate.directory", "value": NOWHERE });
    data(&harness.call(Who::Admin, "settings.set", directory).await);
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let mut ids = Vec::new();
    for domain in ["acme.example", "kept.example", "own.example"] {
        ids.push(hosted(&harness, &site, &user, domain).await.0);
    }
    execute(
        &harness,
        "DELETE FROM hosting_certificate WHERE domain <> 'kept.example'",
    )
    .await;
    fs::rename(site.path("certs"), site.path("away")).expect("the root is out of reach");
    let order = async |id: &str, times: usize| {
        let asked = harness
            .call(
                Who::A1,
                "hosting.certificate.request",
                json!({ "site": id }),
            )
            .await;
        data(&asked);
        ordered(&harness, times).await;
    };
    let send = async |id: &str, domain: &str| {
        data(&upload(&harness, id, domain).await);
        let state = format!("SELECT state FROM hosting_certificate WHERE domain = '{domain}'");
        eventually(&format!("the upload for {domain} is refused"), async || {
            rows(&harness, &state).await == ["error"]
        })
        .await;
    };
    send(&ids[0], "acme.example").await;
    order(&ids[0], 1).await;
    order(&ids[1], 2).await;
    order(&ids[2], 3).await;
    send(&ids[2], "own.example").await;
    let shown =
        "SELECT domain || ' ' || kind || ' ' || state FROM hosting_certificate ORDER BY domain";
    assert_eq!(
        rows(&harness, shown).await,
        [
            "acme.example acme error",
            "kept.example uploaded error",
            "own.example uploaded error",
        ]
    );
    execute(
        &harness,
        "UPDATE hosting_certificate SET state = 'pending', error = NULL",
    )
    .await;
    fs::rename(site.path("away"), site.path("certs")).expect("the root is back");

    let harness = started_again(harness, &site).await;
    let shown = "SELECT domain || ' ' || state || ' ' || coalesce(error, '-') FROM hosting_certificate ORDER BY domain";
    assert_eq!(
        rows(&harness, shown).await,
        [
            "acme.example error hosting.certificate.error.interrupted",
            "kept.example pending -",
            "own.example error hosting.certificate.error.upload_interrupted",
        ]
    );
    run_job(&harness, REISSUE_JOB).await;
    ordered(&harness, 4).await;
    harness.finish().await;
}
