use std::fs;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Duration, Utc};
use keel::types::{ErrorCode, TaskState};
use keel_testkit::{Harness, Who, tokio};

use crate::backup::{DOMAIN, SCHEDULED_JOB, archive, backed_up, created, hosted, panel, state_is};
use crate::publish::account_deleted;
use crate::remote::execute;
use crate::support::{Site, data, eventually, rows, run_job};

pub(crate) const STORAGE: &str = "01K5ZCM3RJ5X0V0H2Q9W8E7R6S";
pub(crate) const CONNECTED: &str = "INSERT INTO backup_storage (id, name, endpoint, bucket, prefix, region, access_key, secret_sealed, state, checked_at, created_at, updated_at) VALUES ('01K5ZCM3RJ5X0V0H2Q9W8E7R6S', 'Cellar', 'https://storage.example.com', 'copies', 'panel/', 'test-1', 'login', 'sealed', 'down', now(), now(), now())";
const COPIES: &str = "SELECT source_id || ' ' || state FROM backup_copy ORDER BY created_at, id";
const UNBOUND: &str = "SELECT (account_id IS NULL)::text || ' ' || to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') FROM backup_copy WHERE state = 'stored'";
const KEPT: &str = "SELECT id || ' ' || local::text FROM hosting_backup ORDER BY created_at, id";
const RULE_EDIT: &str = "hosting.backup.rule.edit";
pub(crate) const SCHEDULE_CREATE: &str = "hosting.backup.schedule.create";
const SCHEDULE_EDIT: &str = "hosting.backup.schedule.edit";
const SCHEDULE_DELETE: &str = "hosting.backup.schedule.delete";
const SCHEDULE_GET: &str = "hosting.backup.schedule.get";
const SCHEDULE_LIST: &str = "hosting.backup.schedule.list";
pub(crate) const DELETE: &str = "hosting.backup.delete";

pub(crate) fn instant(at: &str) -> DateTime<Utc> {
    at.parse().expect("an instant")
}

pub(crate) async fn started(site: &Site) -> Harness {
    panel(site, Some(instant("2026-09-26T02:30:00Z"))).await
}

pub(crate) async fn ruled(harness: &Harness, keep_local: u32, keep_remote: u32) {
    let storage = (keep_remote > 0).then_some(STORAGE);
    let rule = json!({
        "enabled": true,
        "schedule": "0 3 * * *",
        "keepLocal": keep_local,
        "keepRemote": keep_remote,
        "storage": storage,
    });
    let reply = harness.call(Who::Admin, RULE_EDIT, rule).await;
    assert_eq!(data(&reply)["storage"], json!(storage));
}

pub(crate) async fn taken(harness: &Harness, site: &str) -> String {
    let backup = backed_up(harness, site).await;
    assert_eq!(backup["state"], "active", "{backup}");
    harness.clock().advance(Duration::minutes(1));
    backup["id"].as_str().expect("an id").to_owned()
}

pub(crate) async fn arrived(harness: &Harness, backup: &str) {
    let sql = format!(
        "UPDATE backup_copy SET state = 'stored', attempts = 1, stored_at = now() WHERE source_id = '{backup}'"
    );
    execute(harness, &sql).await;
}

pub(crate) async fn refused(
    harness: &Harness,
    who: Who,
    function: &str,
    params: Value,
) -> (ErrorCode, String) {
    let reply = harness.call(who, function, params).await;
    let error = reply.error().expect("a refusal");
    (error.code, error.key.clone())
}

pub(crate) async fn neighbour(harness: &Harness, domain: &str) -> String {
    let user = rows(harness, "SELECT id FROM hosting_user").await.remove(0);
    let site = json!({ "user": user, "domain": domain, "root": domain });
    let id = created(harness, "hosting.site.create", site).await;
    state_is(harness, "hosting_site", &id, "active").await;
    id
}

#[tokio::test]
async fn the_rule_backs_up_the_sites_without_an_exception_and_a_rule_turned_off_backs_up_none() {
    let site = Site::new();
    let harness = started(&site).await;
    let (common, _) = hosted(&harness, &site).await;
    let own = neighbour(&harness, "own.example.org").await;
    let off = neighbour(&harness, "off.example.org").await;
    let later = json!({ "site": own, "schedule": "0 5 * * *" });
    created(&harness, SCHEDULE_CREATE, later).await;
    let never = json!({ "site": off, "schedule": "0 3 * * *", "mode": "off" });
    data(&harness.call(Who::Admin, SCHEDULE_CREATE, never).await);
    ruled(&harness, 2, 0).await;
    let ran = "SELECT params_json->>'site' FROM task_job WHERE function = 'hosting.backup.run' ORDER BY created_at, id";

    let next = "SELECT to_char(next_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24') FROM (SELECT next_at FROM hosting_backup_rule UNION ALL SELECT next_at FROM hosting_backup_schedule) AS planned ORDER BY 1";
    let never = "9999-01-01 00";

    run_job(&harness, SCHEDULED_JOB).await;
    let planned = ["2026-09-26 03", "2026-09-26 05", never];
    assert_eq!(rows(&harness, next).await, planned);

    harness.clock().set(instant("2026-09-26T03:00:00Z"));
    run_job(&harness, SCHEDULED_JOB).await;
    eventually("the site without an exception is backed up", async || {
        rows(&harness, ran).await == [common.clone()]
    })
    .await;
    let planned = ["2026-09-26 05", "2026-09-27 03", never];
    assert_eq!(rows(&harness, next).await, planned);

    let paused =
        json!({ "enabled": false, "schedule": "0 3 * * *", "keepLocal": 2, "keepRemote": 0 });
    let paused = harness.call(Who::Admin, RULE_EDIT, paused).await;
    assert_eq!(data(&paused)["nextAt"], Value::Null);
    harness.clock().set(instant("2026-09-27T03:00:00Z"));
    run_job(&harness, SCHEDULED_JOB).await;
    eventually("the site with a time of its own is backed up", async || {
        rows(&harness, ran).await == [common.clone(), own.clone()]
    })
    .await;
    let planned = ["2026-09-27 03", "2026-09-27 05", never];
    assert_eq!(rows(&harness, next).await, planned);
    harness.finish().await;
}

#[tokio::test]
async fn a_backup_its_storage_cannot_take_stays_whole_and_is_offered_again_every_hour() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    execute(&harness, "CREATE FUNCTION refuse_copies() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'no copies today'; END $$").await;
    let refuse = "CREATE TRIGGER refuse_copies BEFORE INSERT ON backup_copy FOR EACH ROW EXECUTE FUNCTION refuse_copies()";
    let relent = "DROP TRIGGER refuse_copies ON backup_copy";
    let told = async |id: &str| {
        let sql = format!(
            "SELECT state || ' ' || (storage_id IS NOT NULL)::text || ' ' || coalesce(unsent LIKE '%recorded no digest of %', false)::text || ' ' || (unsent IS NOT NULL)::text || ' ' || (SELECT count(*) FROM backup_copy WHERE source_id = b.id)::text FROM hosting_backup b WHERE id = '{id}'"
        );
        rows(&harness, &sql).await.remove(0)
    };

    execute(&harness, refuse).await;
    let first = taken(&harness, &site_id).await;
    assert_eq!(told(&first).await, "active true false true 0");
    assert!(archive(&site, &first).exists());

    execute(&harness, relent).await;
    let aside = site.path("backups").join("aside");
    fs::rename(archive(&site, &first), &aside).expect("the archive is moved away");
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(told(&first).await, "active true false true 0");
    let of_site = json!({ "scope": { "site": site_id } });
    let page = harness
        .call(Who::A1, "hosting.backup.site.list", of_site)
        .await;
    let page = data(&page);
    let gone =
        "The file of this backup is no longer on the server, and it never reached the storage";
    assert_eq!(
        json!([page["data"][0]["reason"], page["notice"]]),
        json!([gone, null])
    );

    fs::rename(&aside, archive(&site, &first)).expect("the archive is moved back");
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(told(&first).await, "active true false false 1");
    let same = "SELECT (b.digest = c.digest)::text || ' ' || (b.tag = c.details->>'tag')::text || ' ' || (c.details->>'domain') FROM hosting_backup b JOIN backup_copy c ON c.source_id = b.id";
    assert_eq!(rows(&harness, same).await, [format!("true true {DOMAIN}")]);

    ruled(&harness, 0, 5).await;
    execute(&harness, refuse).await;
    let second = taken(&harness, &site_id).await;
    execute(&harness, relent).await;
    let digest = format!(".keel-panel-{second}.tar.zst.sha256");
    fs::remove_file(site.path("backups").join(digest)).expect("the digest is removed");
    for _ in 0..2 {
        run_job(&harness, SCHEDULED_JOB).await;
        assert_eq!(told(&second).await, "active false true true 0");
        assert!(archive(&site, &second).exists());
    }
    harness.finish().await;
}

#[tokio::test]
async fn archives_leave_the_server_once_they_are_stored_and_a_storage_that_is_down_holds_two() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 0, 1).await;
    let problems = "SELECT subject FROM notify_problem WHERE key = 'hosting.backup.problem.unsent' AND cleared_at IS NULL";

    let one = taken(&harness, &site_id).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert!(archive(&site, &one).exists());
    arrived(&harness, &one).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert!(!archive(&site, &one).exists());
    assert_eq!(rows(&harness, KEPT).await, [format!("{one} false")]);

    let two = taken(&harness, &site_id).await;
    let three = taken(&harness, &site_id).await;
    assert!(archive(&site, &two).exists());
    assert!(rows(&harness, problems).await.is_empty());
    let four = taken(&harness, &site_id).await;
    assert!(!archive(&site, &two).exists());
    assert_eq!(
        rows(&harness, KEPT).await,
        [
            format!("{one} false"),
            format!("{three} true"),
            format!("{four} true")
        ]
    );
    assert_eq!(
        rows(&harness, problems).await,
        std::slice::from_ref(&site_id)
    );

    arrived(&harness, &three).await;
    arrived(&harness, &four).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(rows(&harness, KEPT).await, [format!("{four} false")]);
    let copies = [
        format!("{one} deleting"),
        format!("{three} deleting"),
        format!("{four} stored"),
    ];
    assert_eq!(rows(&harness, COPIES).await, copies);
    assert!(rows(&harness, problems).await.is_empty());

    ruled(&harness, 1, 0).await;
    let five = taken(&harness, &site_id).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, KEPT).await,
        [format!("{four} false"), format!("{five} true")]
    );
    assert_eq!(rows(&harness, COPIES).await, copies);
    harness.finish().await;
}

#[tokio::test]
async fn the_newest_full_backup_outlives_the_incomplete_ones_until_a_full_one_is_made() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    ruled(&harness, 1, 0).await;
    let full = taken(&harness, &site_id).await;
    for sql in [
        "CREATE FUNCTION leave_out() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.left_out := 3; NEW.left_out_first := 'a.jpg'; RETURN NEW; END $$",
        "CREATE TRIGGER leave_out BEFORE UPDATE ON hosting_backup FOR EACH ROW WHEN (OLD.state = 'pending') EXECUTE FUNCTION leave_out()",
    ] {
        execute(&harness, sql).await;
    }
    for _ in 0..3 {
        let last = taken(&harness, &site_id).await;
        assert_eq!(
            rows(&harness, KEPT).await,
            [format!("{full} true"), format!("{last} true")]
        );
        assert!(archive(&site, &full).exists());
    }
    execute(&harness, "DROP TRIGGER leave_out ON hosting_backup").await;
    let fresh = taken(&harness, &site_id).await;
    assert_eq!(rows(&harness, KEPT).await, [format!("{fresh} true")]);
    assert!(!archive(&site, &full).exists());
    harness.finish().await;
}

#[tokio::test]
async fn a_smaller_number_in_the_storage_waits_for_a_new_copy_to_arrive() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let one = taken(&harness, &site_id).await;
    let two = taken(&harness, &site_id).await;
    arrived(&harness, &one).await;
    arrived(&harness, &two).await;

    ruled(&harness, 5, 1).await;
    run_job(&harness, SCHEDULED_JOB).await;
    let three = taken(&harness, &site_id).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, COPIES).await,
        [
            format!("{one} stored"),
            format!("{two} stored"),
            format!("{three} queued")
        ]
    );

    arrived(&harness, &three).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        rows(&harness, COPIES).await,
        [
            format!("{one} deleting"),
            format!("{two} deleting"),
            format!("{three} stored")
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_rule_turned_off_stops_the_sending_and_removes_nothing() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let one = taken(&harness, &site_id).await;
    let two = taken(&harness, &site_id).await;
    let three = taken(&harness, &site_id).await;
    arrived(&harness, &one).await;
    for sql in [
        format!("DELETE FROM backup_copy WHERE source_id = '{three}'"),
        format!("UPDATE hosting_backup SET digest = NULL, tag = NULL WHERE id = '{three}'"),
    ] {
        execute(&harness, &sql).await;
    }
    let off = json!({ "enabled": false, "schedule": "0 3 * * *", "keepLocal": 1, "keepRemote": 1, "storage": STORAGE });
    data(&harness.call(Who::Admin, RULE_EDIT, off).await);
    run_job(&harness, SCHEDULED_JOB).await;
    let four = taken(&harness, &site_id).await;
    let all = [&one, &two, &three, &four].map(|id| format!("{id} true"));
    assert_eq!(rows(&harness, KEPT).await, all);
    for id in [&one, &two, &three, &four] {
        assert!(archive(&site, id).exists(), "{id}");
    }
    assert_eq!(
        rows(&harness, COPIES).await,
        [format!("{one} stored"), format!("{two} queued")]
    );
    let sent = "SELECT id FROM hosting_backup WHERE storage_id IS NOT NULL ORDER BY created_at, id";
    assert_eq!(rows(&harness, sent).await, [one, two]);
    harness.finish().await;
}

#[tokio::test]
async fn a_deleted_account_leaves_the_copies_that_arrived_for_a_month() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let one = taken(&harness, &site_id).await;
    let two = taken(&harness, &site_id).await;
    arrived(&harness, &one).await;
    assert_eq!(account_deleted(&harness).await, TaskState::Done);
    eventually("the archives of the account leave the server", async || {
        !archive(&site, &one).exists() && !archive(&site, &two).exists()
    })
    .await;
    assert!(rows(&harness, KEPT).await.is_empty());
    assert_eq!(rows(&harness, COPIES).await, [format!("{one} stored")]);
    assert_eq!(rows(&harness, UNBOUND).await, ["true 2026-10-26"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_backup_is_deleted_here_or_everywhere_and_a_deleted_site_leaves_its_copies_for_a_month() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let one = taken(&harness, &site_id).await;
    let two = taken(&harness, &site_id).await;
    let three = taken(&harness, &site_id).await;
    arrived(&harness, &one).await;
    arrived(&harness, &three).await;
    let deleted = async |params: Value| {
        let reply = harness.call(Who::A1, DELETE, params).await;
        data(&reply)["deleted"].clone()
    };

    assert_eq!(deleted(json!({ "ids": [one, two] })).await, 2);
    eventually("both archives leave the server", async || {
        !archive(&site, &one).exists() && !archive(&site, &two).exists()
    })
    .await;
    assert_eq!(
        rows(&harness, KEPT).await,
        [format!("{one} false"), format!("{three} true")]
    );
    assert_eq!(
        rows(&harness, COPIES).await,
        [format!("{one} stored"), format!("{three} stored")]
    );

    let only_there = "hosting.backup.error.only_there".to_owned();
    for ids in [json!([one]), json!([one, three])] {
        let refusal = refused(&harness, Who::A1, DELETE, json!({ "ids": ids })).await;
        assert_eq!(refusal, (ErrorCode::Conflict, only_there.clone()));
    }
    assert_eq!(
        deleted(json!({ "ids": [one], "everywhere": true })).await,
        1
    );
    assert_eq!(rows(&harness, KEPT).await, [format!("{three} true")]);
    assert_eq!(
        rows(&harness, COPIES).await,
        [format!("{one} deleting"), format!("{three} stored")]
    );

    let gone = json!({ "ids": [site_id] });
    data(&harness.call(Who::A1, "hosting.site.delete", gone).await);
    eventually("the archive of the deleted site goes", async || {
        !archive(&site, &three).exists()
    })
    .await;
    assert!(rows(&harness, KEPT).await.is_empty());
    assert_eq!(rows(&harness, UNBOUND).await, ["true 2026-10-26"]);
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_of_the_rule_keeps_the_storage_and_the_number_it_does_not_name() {
    let site = Site::new();
    let harness = started(&site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 2, 5).await;
    let named = |here: u32, changes: Value| {
        let mut rule = json!({ "enabled": true, "schedule": "0 4 * * *", "keepLocal": here });
        let changes = changes.as_object().expect("an object").clone();
        rule.as_object_mut().expect("an object").extend(changes);
        rule
    };
    for (here, changes, wanted) in [
        (0, json!({}), json!([STORAGE, 5])),
        (0, json!({ "keepRemote": 7 }), json!([STORAGE, 7])),
        (1, json!({ "storage": null }), json!([null, 0])),
        (1, json!({}), json!([null, 0])),
    ] {
        let edited = harness
            .call(Who::Admin, RULE_EDIT, named(here, changes))
            .await;
        let rule = data(&edited);
        assert_eq!(json!([rule["storage"], rule["keepRemote"]]), wanted);
    }
    let blamed = async |here: u32, changes: Value| {
        let reply = harness
            .call(Who::Admin, RULE_EDIT, named(here, changes))
            .await;
        let error = reply.error().expect("a refusal");
        error.fields[0].path.clone()
    };
    let chosen = json!({ "storage": STORAGE });
    assert_eq!(blamed(1, chosen).await, "keepRemote");
    ruled(&harness, 0, 5).await;
    let nowhere = json!({ "storage": null });
    assert_eq!(blamed(0, nowhere).await, "keepLocal");
    let emptied = json!({ "keepRemote": null });
    assert_eq!(blamed(1, emptied).await, "keepRemote");
    let lost = "UPDATE hosting_backup_rule SET storage_id = 'gone'";
    execute(&harness, lost).await;
    assert_eq!(blamed(1, json!({})).await, "storage");
    harness.finish().await;
}

#[tokio::test]
async fn a_storage_that_is_disconnected_leaves_the_rule_and_its_exceptions_with_it() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 0, 5).await;
    let own = json!({
        "site": site_id,
        "schedule": "0 5 * * *",
        "keepLocal": 0,
        "keepRemote": 3,
        "storage": STORAGE,
    });
    data(&harness.call(Who::Admin, SCHEDULE_CREATE, own).await);
    let ids = json!({ "ids": [STORAGE] });
    let numbers = "SELECT keep_local::text || ' ' || keep_remote::text || ' ' || coalesce(storage_id, '-') FROM hosting_backup_rule UNION ALL SELECT keep_local::text || ' ' || keep_remote::text || ' ' || coalesce(storage_id, '-') FROM hosting_backup_schedule ORDER BY 1 DESC";
    let before = [format!("0 5 {STORAGE}"), format!("0 3 {STORAGE}")];

    let preview = harness
        .call(Who::Admin, "backup.storage.preview", ids.clone())
        .await;
    assert_eq!(data(&preview)["items"], json!(["All sites", DOMAIN]));

    for sql in [
        "CREATE FUNCTION refuse_leaving() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'it stays'; END $$",
        "CREATE TRIGGER refuse_leaving BEFORE DELETE ON backup_storage FOR EACH ROW EXECUTE FUNCTION refuse_leaving()",
    ] {
        execute(&harness, sql).await;
    }
    let kept = harness
        .call(Who::Admin, "backup.storage.delete", ids.clone())
        .await;
    assert!(kept.error().is_some(), "{:?}", kept.data());
    assert_eq!(rows(&harness, numbers).await, before);

    execute(&harness, "DROP TRIGGER refuse_leaving ON backup_storage").await;
    let gone = harness.call(Who::Admin, "backup.storage.delete", ids).await;
    assert_eq!(data(&gone)["deleted"], 1);
    assert_eq!(rows(&harness, numbers).await, ["1 0 -", "1 0 -"]);

    let again = json!({ "enabled": true, "schedule": "0 3 * * *", "keepLocal": 1, "keepRemote": 5, "storage": STORAGE });
    let again = harness.call(Who::Admin, RULE_EDIT, again).await;
    let error = again.error().expect("a storage that is gone is refused");
    assert_eq!(error.fields[0].path, "storage");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.backup.rule.error.storage_gone")
    );

    let missed =
        "UPDATE hosting_backup_rule SET keep_local = 0, keep_remote = 5, storage_id = 'gone'";
    execute(&harness, missed).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(rows(&harness, numbers).await, ["1 0 -", "1 0 -"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_client_moves_its_schedule_and_neither_what_the_administrator_set_nor_an_exception() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    let forbidden = ErrorCode::ForbiddenField;
    let sent =
        json!({ "site": site_id, "schedule": "0 3 * * *", "keepRemote": 1, "storage": STORAGE });
    let (code, _) = refused(&harness, Who::A1, SCHEDULE_CREATE, sent).await;
    assert_eq!(code, forbidden);
    let ruleless =
        json!({ "enabled": true, "schedule": "0 3 * * *", "keepLocal": 1, "keepRemote": 0 });
    let (code, _) = refused(&harness, Who::A1, RULE_EDIT, ruleless).await;
    assert_eq!(code, ErrorCode::Forbidden);

    let nightly = json!({ "site": site_id, "schedule": "0 3 * * *" });
    let begun = harness.call(Who::A1, SCHEDULE_CREATE, nightly).await;
    let id = data(&begun)["id"].as_str().expect("an id").to_owned();
    let state = "SELECT mode || ' ' || schedule || ' ' || keep::text || ' ' || keep_local::text || ' ' || keep_remote::text || ' ' || to_char(next_at AT TIME ZONE 'UTC', 'YYYY') FROM hosting_backup_schedule";
    let limits = json!({ "id": id, "schedule": "0 3 * * *", "keepLocal": 2, "keepRemote": 1, "storage": STORAGE });
    data(&harness.call(Who::Admin, SCHEDULE_EDIT, limits).await);
    let moved = json!({ "id": id, "schedule": "0 4 * * *", "keep": 5 });
    let moved = harness.call(Who::A1, SCHEDULE_EDIT, moved).await;
    assert_eq!(rows(&harness, state).await, ["own 0 4 * * * 5 2 1 2026"]);
    let later = json!({ "id": id, "schedule": "0 6 * * *" });
    data(&harness.call(Who::A1, SCHEDULE_EDIT, later).await);
    assert_eq!(rows(&harness, state).await, ["own 0 6 * * * 5 2 1 2026"]);
    let opened = harness
        .call(Who::A1, SCHEDULE_GET, json!({ "id": id }))
        .await;
    let listed = harness.call(Who::A1, SCHEDULE_LIST, json!({})).await;
    let shown = [
        data(&begun),
        data(&moved),
        data(&opened),
        &data(&listed)["data"][0],
    ];
    for row in shown {
        assert_eq!(row["mode"], "own", "{row}");
        for hidden in ["keepLocal", "keepRemote", "storage"] {
            assert_eq!(row.get(hidden), None, "{hidden} in {row}");
        }
    }
    let reset = json!({ "id": id, "schedule": "0 4 * * *", "keepLocal": null });
    let (code, _) = refused(&harness, Who::A1, SCHEDULE_EDIT, reset).await;
    assert_eq!(code, forbidden);

    let off = json!({ "id": id, "schedule": "0 4 * * *", "keep": 5, "mode": "off" });
    data(&harness.call(Who::Admin, SCHEDULE_EDIT, off).await);
    let listed = harness.call(Who::A1, SCHEDULE_LIST, json!({})).await;
    let row = &data(&listed)["data"][0];
    assert_eq!(
        json!([row["mode"], row["when"], row["nextAt"]]),
        json!(["off", "not backed up", null])
    );
    let back = json!({ "id": id, "schedule": "0 1 * * *" });
    let ids = json!({ "ids": [id] });
    for (function, params, key) in [
        (
            SCHEDULE_EDIT,
            back,
            "hosting.backup.schedule.error.turned_off",
        ),
        (SCHEDULE_DELETE, ids, "hosting.backup.schedule.error.ruled"),
    ] {
        let refusal = refused(&harness, Who::A1, function, params).await;
        assert_eq!(refusal, (ErrorCode::Conflict, key.to_owned()));
    }
    assert_eq!(rows(&harness, state).await, ["off 0 4 * * * 5 2 1 9999"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_time_chosen_from_the_lists_is_saved_as_its_expression_and_told_in_words() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;

    let weekly = json!({ "enabled": true, "every": "week", "at": "23:00", "weekday": "sunday", "keepLocal": 3 });
    let weekly = harness.call(Who::Admin, RULE_EDIT, weekly).await;
    let weekly = data(&weekly);
    assert_eq!(
        json!([
            weekly["schedule"],
            weekly["every"],
            weekly["at"],
            weekly["weekday"],
            weekly["keepRemote"]
        ]),
        json!(["0 23 * * 0", "week", "23:00", "sunday", 0])
    );

    let own = json!({ "site": site_id, "every": "sixHours", "keep": 5 });
    let id = created(&harness, SCHEDULE_CREATE, own).await;
    let listed = harness
        .call(Who::A1, "hosting.backup.schedule.list", json!({}))
        .await;
    assert_eq!(data(&listed)["data"][0]["when"], "Every 6 hours");
    let get = "hosting.backup.schedule.get";
    let opened = harness.call(Who::A1, get, json!({ "id": id })).await;
    let opened = data(&opened);
    assert_eq!(
        json!([opened["schedule"], opened["every"]]),
        json!(["0 */6 * * *", "sixHours"])
    );

    let state = "SELECT schedule || ' ' || keep::text || ' ' || coalesce(keep_remote::text, '-') || ' ' || coalesce(storage_id, '-') FROM hosting_backup_schedule";
    let limits =
        json!({ "id": id, "every": "day", "at": "05:00", "keepRemote": 3, "storage": STORAGE });
    data(&harness.call(Who::Admin, SCHEDULE_EDIT, limits).await);
    assert_eq!(
        rows(&harness, state).await,
        [format!("0 5 * * * 5 3 {STORAGE}")]
    );
    let cleared = json!({ "id": id, "mode": "off", "storage": null });
    data(&harness.call(Who::Admin, SCHEDULE_EDIT, cleared).await);
    assert_eq!(rows(&harness, state).await, ["0 5 * * * 5 0 -"]);

    let unsaid = json!({ "id": id, "every": "day", "mode": "own" });
    let reply = harness.call(Who::Admin, SCHEDULE_EDIT, unsaid).await;
    let error = reply.error().expect("a time is missing");
    assert!(
        error
            .fields
            .iter()
            .any(|field| field.path == "at"
                && field.key.as_deref() == Some("cron.pace.error.missing")),
        "{error:?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_exception_begins_from_the_rule_and_follows_it_until_its_storage_is_changed() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 3, 14).await;

    let fresh = "hosting.backup.schedule.fresh";
    let begun = harness.call(Who::Admin, fresh, json!({})).await;
    let begun = data(&begun);
    assert_eq!(
        json!([
            begun["every"],
            begun["at"],
            begun["mode"],
            begun["keepLocal"],
            begun["storage"],
            begun["keepRemote"]
        ]),
        json!(["day", "03:00", "own", 3, STORAGE, 14])
    );
    let plain = harness.call(Who::A1, fresh, json!({})).await;
    assert_eq!(
        data(&plain),
        &json!({ "schedule": "0 3 * * *", "every": "day", "at": "03:00", "keep": 7 })
    );

    let id = created(
        &harness,
        SCHEDULE_CREATE,
        json!({ "site": site_id, "every": "day", "at": "04:00" }),
    )
    .await;
    let get = "hosting.backup.schedule.get";
    let opened = harness.call(Who::Admin, get, json!({ "id": id })).await;
    let opened = data(&opened);
    let shown = json!([opened["keepLocal"], opened["storage"], opened["keepRemote"]]);
    assert_eq!(shown, json!([7, STORAGE, 14]));

    let state = "SELECT coalesce(keep_local::text, '-') || ' ' || coalesce(keep_remote::text, '-') || ' ' || coalesce(storage_id, '-') FROM hosting_backup_schedule";
    let moved = json!({ "id": id, "every": "day", "at": "06:00", "keepLocal": 7, "storage": STORAGE, "keepRemote": 14 });
    data(&harness.call(Who::Admin, SCHEDULE_EDIT, moved).await);
    assert_eq!(rows(&harness, state).await, ["- - -"]);
    ruled(&harness, 3, 5).await;
    let opened = harness.call(Who::Admin, get, json!({ "id": id })).await;
    assert_eq!(data(&opened)["keepRemote"], 5);

    let here = json!({ "id": id, "every": "day", "at": "06:00", "storage": null });
    data(&harness.call(Who::Admin, SCHEDULE_EDIT, here).await);
    assert_eq!(rows(&harness, state).await, ["- 0 -"]);
    let listed = harness
        .call(Who::Admin, "hosting.backup.rules", json!({}))
        .await;
    assert_eq!(data(&listed)["data"][1]["keeps"], "7 on the server");
    harness.finish().await;
}

#[tokio::test]
async fn an_exception_made_as_offered_keeps_the_number_of_the_rule_and_follows_its_storage() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    let attic = "01K5ZCM3RJ5X0V0H2Q9W8E7R6T";
    let second = CONNECTED
        .replace(STORAGE, attic)
        .replace("Cellar", "Attic")
        .replace("panel/", "attic/");
    execute(&harness, &second).await;
    ruled(&harness, 3, 14).await;

    let fresh = "hosting.backup.schedule.fresh";
    let begun = harness.call(Who::Admin, fresh, json!({})).await;
    let begun = data(&begun);
    let own = json!({
        "site": site_id,
        "every": "day",
        "at": "04:00",
        "mode": begun["mode"],
        "keepLocal": begun["keepLocal"],
        "storage": begun["storage"],
        "keepRemote": begun["keepRemote"],
    });
    data(&harness.call(Who::Admin, SCHEDULE_CREATE, own).await);
    let state = "SELECT keep_local::text || ' ' || coalesce(keep_remote::text, '-') || ' ' || coalesce(storage_id, '-') FROM hosting_backup_schedule";
    assert_eq!(rows(&harness, state).await, ["3 - -"]);

    let moved = json!({ "enabled": true, "schedule": "0 3 * * *", "keepLocal": 3, "keepRemote": 14, "storage": attic });
    data(&harness.call(Who::Admin, RULE_EDIT, moved).await);
    let listed = harness
        .call(Who::Admin, "hosting.backup.rules", json!({}))
        .await;
    assert_eq!(
        data(&listed)["data"][1]["keeps"],
        "3 on the server, 14 in “Attic”"
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_exception_with_nothing_on_the_server_opens_with_nothing_while_the_rule_is_off() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 3, 14).await;

    let own = json!({ "site": site_id, "schedule": "0 4 * * *", "keepLocal": 0, "keepRemote": 14, "storage": STORAGE });
    let id = data(&harness.call(Who::Admin, SCHEDULE_CREATE, own).await)["id"].clone();
    let paused =
        json!({ "enabled": false, "schedule": "0 3 * * *", "keepLocal": 3, "keepRemote": 0 });
    data(&harness.call(Who::Admin, RULE_EDIT, paused).await);
    let opened = harness
        .call(Who::Admin, SCHEDULE_GET, json!({ "id": id }))
        .await;
    assert_eq!(data(&opened)["keepLocal"], 0);
    harness.finish().await;
}

#[tokio::test]
async fn this_server_counts_the_copy_of_a_site_until_it_has_left_for_the_storage() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 0, 1).await;
    let here = async || {
        let page = harness
            .call(Who::Admin, "backup.storage.list", json!({}))
            .await;
        data(&page)["data"][0].clone()
    };

    let one = taken(&harness, &site_id).await;
    let sql = format!("SELECT bytes::text FROM hosting_backup WHERE id = '{one}'");
    let bytes: u64 = rows(&harness, &sql).await[0].parse().expect("a size");
    let row = here().await;
    assert_eq!(
        json!([row["copies"], row["used"]]),
        json!([1, bytes]),
        "{row}"
    );
    let directory = site.path("backups").display().to_string();
    let dumps = harness.data_dir().join("backups/databases");
    let place = row["place"].as_str().expect("a place");
    let both = format!(" · {directory} · {}", dumps.display());
    assert!(place.ends_with(&both), "{place}");

    run_job(&harness, SCHEDULED_JOB).await;
    arrived(&harness, &one).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert!(!archive(&site, &one).exists());
    let row = here().await;
    assert_eq!(json!([row["copies"], row["used"]]), json!([0, 0]), "{row}");
    harness.finish().await;
}
