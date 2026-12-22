use std::fs;
use std::os::unix::fs::symlink;

use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_system::cron::api::Outcome;
use keel_testkit::{Harness, Who, tokio};

use crate::support::{
    NAMESERVER, Site, create, dns, job_ends, rows, run_job, serving_as, state_becomes,
};

const TICK: &str = "dns.secondary.tick";
const MOVED: &str = "ns2.example.net";

async fn row(harness: &Harness, id: &str) -> String {
    let sql = format!(
        "SELECT serial || ' ' || state || ' ' || suspended || ' ' || coalesce(transfer_digest, '-') \
         FROM dns_zone WHERE id = '{id}'"
    );
    rows(harness, &sql).await.remove(0)
}

async fn serial(harness: &Harness, id: &str) -> i64 {
    let sql = format!("SELECT serial::text FROM dns_zone WHERE id = '{id}'");
    rows(harness, &sql).await[0].parse().expect("a serial")
}

async fn logged(harness: &Harness, id: &str) -> Vec<String> {
    let sql =
        format!("SELECT level || ' ' || text FROM dns_zone_log WHERE zone_id = '{id}' ORDER BY id");
    rows(harness, &sql).await
}

async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute(Statement::from_string(DbBackend::Postgres, sql))
        .await
        .expect("the statement runs");
}

fn closed_include(site: &Site, zone: &str) -> String {
    format!(
        "zone \"{zone}\" {{\n    type primary;\n    file \"{}\";\n    allow-transfer {{ none; }};\n}};\n",
        site.zone_file(zone).display()
    )
}

fn nameservers(site: &Site, zone: &str) -> Vec<String> {
    fs::read_to_string(site.zone_file(zone))
        .expect("the zone file")
        .lines()
        .filter(|line| line.starts_with("@ IN NS "))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn a_zone_refuses_transfers_while_the_installation_has_no_secondary() {
    let site = Site::new();
    let harness = dns(&site).await;
    let id = create(&harness, Who::A1, "closed.example").await;
    state_becomes(&harness, &id, "active").await;

    assert_eq!(
        fs::read_to_string(site.include("closed.example")).expect("the include"),
        closed_include(&site, "closed.example")
    );
    assert_eq!(
        site.index(),
        format!(
            "include \"{}\";\n",
            site.include("closed.example").display()
        )
    );
    assert_eq!(
        nameservers(&site, "closed.example"),
        [format!("@ IN NS {NAMESERVER}.")]
    );
    let applied = row(&harness, &id).await;
    let digest = applied.rsplit(' ').next().expect("the digest");
    assert_eq!(digest.len(), 64, "{applied}");

    run_job(&harness, TICK).await;
    assert_eq!(row(&harness, &id).await, applied);
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_created_before_the_digest_is_reapplied_once_with_transfers_closed() {
    let site = Site::new();
    let harness = dns(&site).await;
    let mut zones = Vec::new();
    for name in ["new.example", "old.example"] {
        let id = create(&harness, Who::A1, name).await;
        state_becomes(&harness, &id, "active").await;
        let open = format!(
            "zone \"{name}\" {{\n    type primary;\n    file \"{}\";\n}};\n",
            site.zone_file(name).display()
        );
        fs::write(site.include(name), open).expect("the include of the earlier release");
        zones.push((
            name,
            id.clone(),
            serial(&harness, &id).await,
            logged(&harness, &id).await,
        ));
    }
    execute(&harness, "UPDATE dns_zone SET transfer_digest = NULL").await;

    run_job(&harness, TICK).await;
    let mut digests = Vec::new();
    for (name, id, before, history) in &zones {
        let after = row(&harness, id).await;
        assert!(
            after.starts_with(&format!("{} active false ", before + 1)),
            "{after}"
        );
        digests.push(after.rsplit(' ').next().expect("the digest").to_owned());
        assert_eq!(
            fs::read_to_string(site.include(name)).expect("the include"),
            closed_include(&site, name)
        );
        let file = fs::read_to_string(site.zone_file(name)).expect("the zone file");
        assert!(
            file.contains(&format!("( {} 10800 3600 604800 3600 )", before + 1)),
            "{file}"
        );
        assert_eq!(&logged(&harness, id).await, history);
    }
    assert_eq!(digests[0], digests[1]);
    assert_eq!(digests[0].len(), 64);

    run_job(&harness, TICK).await;
    for (_, id, before, _) in &zones {
        assert_eq!(serial(&harness, id).await, before + 1);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_changed_nameserver_reaches_every_zone_with_a_new_serial() {
    let site = Site::new();
    let harness = dns(&site).await;
    let mut zones = Vec::new();
    for name in ["first.example", "second.example"] {
        let id = create(&harness, Who::A1, name).await;
        state_becomes(&harness, &id, "active").await;
        zones.push((name, id.clone(), serial(&harness, &id).await));
    }
    let database = harness.stop().await;
    let harness = serving_as(&site, MOVED).database(database).boot().await;

    run_job(&harness, TICK).await;
    for (name, id, before) in &zones {
        state_becomes(&harness, id, "active").await;
        assert_eq!(serial(&harness, id).await, before + 1);
        assert_eq!(nameservers(&site, name), [format!("@ IN NS {MOVED}.")]);
        let file = fs::read_to_string(site.zone_file(name)).expect("the zone file");
        assert!(
            file.contains(&format!(
                "@ IN SOA {MOVED}. hostmaster.example.net. ( {} ",
                before + 1
            )),
            "{file}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_suspended_zone_or_a_zone_in_error_is_not_reapplied() {
    let site = Site::new();
    let harness = dns(&site).await;
    let mut ids = Vec::new();
    for name in ["fails.example", "live.example", "suspended.example"] {
        let id = create(&harness, Who::A1, name).await;
        state_becomes(&harness, &id, "active").await;
        ids.push(id);
    }
    let [fails, live, suspended] = <[String; 3]>::try_from(ids).expect("three zones");
    site.fail_checks(true);
    let broken = create(&harness, Who::A1, "broken.example").await;
    state_becomes(&harness, &broken, "error").await;
    site.fail_checks(false);
    execute(
        &harness,
        &format!("UPDATE dns_zone SET suspended = true WHERE id = '{suspended}'"),
    )
    .await;
    execute(&harness, "UPDATE dns_zone SET transfer_digest = NULL").await;
    let elsewhere = site.path("elsewhere.zone");
    fs::write(&elsewhere, "").expect("the target of the link");
    fs::remove_file(site.zone_file("fails.example")).expect("the zone file is removed");
    symlink(&elsewhere, site.zone_file("fails.example")).expect("the zone file becomes a link");
    let untouched = [
        row(&harness, &broken).await,
        row(&harness, &suspended).await,
    ];
    let failing = serial(&harness, &fails).await;
    let living = serial(&harness, &live).await;

    assert_eq!(job_ends(&harness, TICK).await, Outcome::Failed);
    assert_eq!(
        [
            row(&harness, &broken).await,
            row(&harness, &suspended).await
        ],
        untouched
    );
    let failed = row(&harness, &fails).await;
    assert_eq!(failed, format!("{} error false -", failing + 1));
    let history = logged(&harness, &fails).await;
    assert!(
        history
            .last()
            .is_some_and(|line| line.starts_with(&format!("error serial {} failed: ", failing + 1))),
        "{history:?}"
    );
    let reapplied = row(&harness, &live).await;
    assert!(
        reapplied.starts_with(&format!("{} active false ", living + 1)),
        "{reapplied}"
    );
    assert!(!reapplied.ends_with(" -"), "{reapplied}");

    run_job(&harness, TICK).await;
    assert_eq!(row(&harness, &fails).await, failed);
    assert_eq!(row(&harness, &live).await, reapplied);
    assert_eq!(
        [
            row(&harness, &broken).await,
            row(&harness, &suspended).await
        ],
        untouched
    );
    harness.finish().await;
}
