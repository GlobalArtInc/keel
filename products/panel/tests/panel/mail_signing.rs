use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use keel::prelude::*;
use keel::types::{ErrorCode, TaskState};
use keel_system::notify::api::ProblemSource;
use keel_testkit::{Harness, Who, tokio};

use crate::bridge::with_dns;
use crate::mail::mail;
use crate::publish::account_deleted;
use crate::remote::execute;
use crate::support::{
    FIRST_UID, Site, create, data, eventually, rows, run_job, seed_user, state_becomes,
};

const JOB: &str = "hosting.mail.sign";
const DOMAIN_CREATE: &str = "hosting.mail.domain.create";
const DOMAIN_LIST: &str = "hosting.mail.domain.list";
const DOMAIN_CHECK: &str = "hosting.mail.domain.check";
const DOMAIN_DELETE: &str = "hosting.mail.domain.delete";
const KEY_GET: &str = "hosting.mail.key.get";
const RECORD_LIST: &str = "hosting.mail.record.list";
const RECORD_PUBLISH: &str = "hosting.mail.record.publish";
const SEAL: &str = "system/etc/keel/mail-keys.key";
const OWED: &str = "SELECT name || ' ' || locked::text FROM hosting_user_removal";
const RECORDS: &str = "SELECT z.name || ' ' || r.name FROM dns_record r JOIN dns_zone z ON z.id = r.zone_id WHERE r.name LIKE '%._domainkey' ORDER BY 1";

fn keys(site: &Site) -> PathBuf {
    site.path("system/var/lib/keel-panel-dkim")
}

fn table(site: &Site) -> String {
    fs::read_to_string(keys(site).join("signers")).unwrap_or_default()
}

fn signed_by(domain: &str, selector: &str) -> String {
    format!("0:{domain} {selector}\nbox:{domain} {selector}\n")
}

fn key_files(site: &Site) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(keys(site))
        .expect("the folder of the keys")
        .map(|entry| entry.expect("an entry").file_name().into_string())
        .map(|name| name.expect("a name of letters"))
        .filter(|name| name.ends_with(".key"))
        .collect();
    names.sort();
    names
}

async fn domain_of(harness: &Harness, who: Who, name: &str) -> String {
    if who != Who::Admin {
        let zone = harness
            .call(who, "dns.zone.create", json!({ "name": name }))
            .await;
        data(&zone);
    }
    let account = harness.fixtures().accounts.a1;
    let params = match who {
        Who::Admin => json!({ "name": name, "account": account }),
        _ => json!({ "name": name }),
    };
    let made = harness.call(who, DOMAIN_CREATE, params).await;
    data(&made)["id"].as_str().expect("an id").to_owned()
}

async fn key_of(harness: &Harness, domain: &str) -> [String; 4] {
    let sql = |state: &str| {
        format!(
            "SELECT selector || ' ' || state || ' ' || public_key || ' ' || sealed FROM hosting_mail_key WHERE domain_id = '{domain}' AND state {state}"
        )
    };
    let current = sql("<> 'retired'");
    eventually("the domain has a key", async || {
        !rows(harness, &current).await.is_empty()
    })
    .await;
    let found = rows(harness, &current).await;
    let [row] = found.as_slice() else {
        panic!("one key was expected, got {}", found.len());
    };
    let parts: Vec<String> = row.split(' ').map(str::to_owned).collect();
    parts.try_into().expect("the four parts of a key")
}

async fn signs(harness: &Harness) {
    let sql = "UPDATE hosting_mail_key SET state = 'signing', signing_at = now() WHERE state = 'new' RETURNING id";
    rows(harness, sql).await;
    run_job(harness, JOB).await;
}

async fn problems(harness: &Harness) -> Vec<Value> {
    problems_of(harness, JOB).await
}

pub(crate) async fn problems_of(harness: &Harness, id: &str) -> Vec<Value> {
    let mut raised = Vec::new();
    for source in harness.registry().contributions().of::<ProblemSource>() {
        if source.id() == id {
            let db = Db::from_connection(harness.db().clone());
            raised.extend(source.poll(db).await.expect("the problems are told"));
        }
    }
    raised
        .iter()
        .map(|raise| json!({ "key": raise.key, "params": raise.params }))
        .collect()
}

#[tokio::test]
async fn every_mail_domain_gets_a_key_and_its_record_once_and_signs_for_its_own_users_alone() {
    let site = Site::new();
    site.set_up_signer();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let one = domain_of(&harness, Who::A1, "one.example").await;
    let two = domain_of(&harness, Who::A2, "two.example").await;
    let [selector, state, public, sealed] = key_of(&harness, &one).await;
    let [before, ..] = key_of(&harness, &two).await;
    assert_eq!(state, "new");
    assert!(
        selector.starts_with("keel2") && selector.len() == 15,
        "{selector}"
    );

    let forgotten = format!("DELETE FROM hosting_mail_key WHERE domain_id = '{two}' RETURNING id");
    assert_eq!(rows(&harness, &forgotten).await.len(), 1);
    run_job(&harness, JOB).await;
    let [second, ..] = key_of(&harness, &two).await;
    assert_ne!(second, before, "resolvers may still know the key of before");
    let placed = [("one.example", &selector), ("two.example", &second)]
        .map(|(zone, selector)| format!("{zone} {selector}._domainkey"));
    assert_eq!(rows(&harness, RECORDS).await, placed);
    assert_eq!(table(&site), "");
    let value = format!(
        "SELECT value FROM dns_record WHERE name = '{selector}._domainkey' AND zone_id = (SELECT id FROM dns_zone WHERE name = 'one.example')"
    );
    let value = rows(&harness, &value).await.concat();
    let value = value.replace(['"', ' '], "");
    assert_eq!(value, format!("v=DKIM1;k=rsa;p={public}"));

    let record = rows(
        &harness,
        "SELECT r.id FROM dns_record r JOIN dns_zone z ON z.id = r.zone_id WHERE z.name = 'one.example' AND r.name LIKE '%._domainkey'",
    )
    .await;
    let gone = harness
        .call(Who::A1, "dns.record.delete", json!({ "ids": record }))
        .await;
    data(&gone);
    run_job(&harness, JOB).await;
    assert_eq!(rows(&harness, RECORDS).await, placed[1..]);
    let again = harness
        .call(Who::A1, RECORD_PUBLISH, json!({ "ids": [one] }))
        .await;
    assert_eq!(data(&again)["added"], 1);
    assert_eq!(rows(&harness, RECORDS).await, placed);

    let user = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &user, "active").await;
    let a1 = harness.fixtures().accounts.a1;
    let kept = seed_user(
        &harness,
        &site,
        a1,
        "hp_seeded",
        FIRST_UID + 5,
        "keel-panel-seeded",
    )
    .await;
    signs(&harness).await;
    let uid = format!("SELECT uid::text FROM hosting_user WHERE id = '{user}'");
    let uid = rows(&harness, &uid).await.concat();
    let own = |uid: &str| format!("{uid}:one.example {selector}\n");
    let other = format!("0:two.example {second}\nbox:two.example {second}\n");
    let seeded = (FIRST_UID + 5).to_string();
    assert_eq!(
        table(&site),
        [own("0"), own(&uid), own(&seeded), own("box"), other.clone()].concat()
    );
    let listed = harness.call(Who::A1, DOMAIN_LIST, json!({})).await;
    assert_eq!(data(&listed)["data"][0]["signing"], "signing");
    let key = harness.call(Who::A1, KEY_GET, json!({ "id": one })).await;
    assert_eq!(data(&key)["signing"], "stopped", "nobody listens");

    let closed = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [user] }))
        .await;
    data(&closed);
    eventually("the closed user leaves the table", async || {
        table(&site) == [own("0"), own(&seeded), own("box"), other.clone()].concat()
    })
    .await;
    eventually("the unix account goes", async || {
        site.calls().iter().any(|call| call.starts_with("userdel"))
    })
    .await;

    let shut = |mode| fs::set_permissions(keys(&site), fs::Permissions::from_mode(mode));
    shut(0o550).expect("the folder takes no new table");
    let closed = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [kept] }))
        .await;
    data(&closed);
    eventually(
        "the account the table may still name is locked",
        async || site.locked("hp_seeded"),
    )
    .await;
    let removed = site
        .calls()
        .iter()
        .any(|call| call.starts_with("userdel") && call.ends_with(" hp_seeded"));
    assert!(!removed, "the uid of the account is free for somebody else");
    assert_eq!(table(&site), "");
    eventually("the removal is remembered", async || {
        rows(&harness, OWED).await == ["hp_seeded true"]
    })
    .await;
    let waits = problems_of(&harness, "hosting.user.removal").await;
    assert_eq!(waits[0]["params"]["name"], "hp_seeded");
    shut(0o750).expect("the folder takes a table again");
    run_job(&harness, JOB).await;
    assert_eq!(table(&site), format!("{}{}{other}", own("0"), own("box")));
    eventually("the account goes once the table is written", async || {
        site.calls()
            .iter()
            .any(|call| call.starts_with("userdel") && call.ends_with(" hp_seeded"))
    })
    .await;
    eventually("nothing waits for its removal", async || {
        rows(&harness, OWED).await.is_empty()
    })
    .await;
    let waits = problems_of(&harness, "hosting.user.removal").await;
    assert_eq!(waits, [Value::Null; 0]);

    for (function, params) in [
        (KEY_GET, json!({ "id": one })),
        (RECORD_LIST, json!({ "id": one })),
        (DOMAIN_LIST, json!({})),
        (DOMAIN_CHECK, json!({ "id": one })),
    ] {
        let reply = harness.call(Who::A1, function, params.clone()).await;
        let told = data(&reply).to_string();
        assert!(!told.contains(&sealed), "{function}");
        assert!(!told.contains("sealed"), "{function}");
        if params["id"].is_string() {
            let reply = harness.call(Who::A2, function, params).await;
            let error = reply.error().expect("a domain of another account");
            assert_eq!(error.code, ErrorCode::NotFound, "{function}");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_domain_or_an_account_that_goes_takes_its_key_its_record_and_its_rows_along() {
    let site = Site::new();
    site.set_up_signer();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let one = domain_of(&harness, Who::A1, "one.example").await;
    let two = domain_of(&harness, Who::A1, "two.example").await;
    let kept = domain_of(&harness, Who::A2, "kept.example").await;
    for domain in [&one, &two] {
        key_of(&harness, domain).await;
    }
    let [selector, ..] = key_of(&harness, &kept).await;
    run_job(&harness, JOB).await;
    signs(&harness).await;
    assert_eq!(table(&site).lines().count(), 6);
    assert_eq!(rows(&harness, RECORDS).await.len(), 3);

    let deleted = harness
        .call(Who::A1, DOMAIN_DELETE, json!({ "ids": [one] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], 1);
    eventually("the key of the domain goes", async || {
        key_files(&site).len() == 2
    })
    .await;
    assert_eq!(table(&site).lines().count(), 4);
    assert_eq!(rows(&harness, RECORDS).await.len(), 2);

    assert_eq!(account_deleted(&harness).await, TaskState::Done);
    eventually("the key of the account goes", async || {
        key_files(&site) == [format!("kept.example_{selector}.key")]
    })
    .await;
    assert_eq!(table(&site), signed_by("kept.example", &selector));
    harness.finish().await;
}

#[tokio::test]
async fn the_next_owner_of_a_uid_never_signs_for_the_domain_of_the_last_one() {
    let site = Site::new();
    site.set_up_signer();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let domain = domain_of(&harness, Who::A1, "one.example").await;
    let [selector, ..] = key_of(&harness, &domain).await;
    let user = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &user, "active").await;
    signs(&harness).await;
    let uid_of = async |user: &str| {
        let sql = format!("SELECT uid::text FROM hosting_user WHERE id = '{user}'");
        rows(&harness, &sql).await.concat()
    };
    let uid = uid_of(&user).await;
    let row = |uid: &str| format!("{uid}:one.example {selector}\n");
    let old = [row("0"), row(&uid), row("box")].concat();
    let left = format!("{}{}", row("0"), row("box"));
    assert_eq!(table(&site), old);

    for (function, id) in [(DOMAIN_DELETE, &domain), ("hosting.user.delete", &user)] {
        let gone = harness
            .call(Who::A1, function, json!({ "ids": [id] }))
            .await;
        data(&gone);
    }
    eventually("the account of the first user goes", async || {
        table(&site).is_empty() && site.passwd_line("hp_alice").is_none()
    })
    .await;

    let left_behind = || fs::write(keys(&site).join("signers"), &old).expect("an old table");
    left_behind();
    let next = create(&harness, Who::A2, "bob").await;
    state_becomes(&harness, &next, "active").await;
    assert_eq!(uid_of(&next).await, uid);
    assert_eq!(table(&site), left);

    left_behind();
    let gone = harness
        .call(Who::A2, "hosting.user.delete", json!({ "ids": [next] }))
        .await;
    data(&gone);
    eventually("the account of the next user goes", async || {
        site.passwd_line("hp_bob").is_none()
    })
    .await;
    assert_eq!(table(&site), left);
    harness.finish().await;
}

#[tokio::test]
async fn a_key_the_server_lost_comes_back_from_its_sealed_copy_or_is_replaced_and_told() {
    let site = Site::new();
    site.set_up_signer();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let domain = domain_of(&harness, Who::A1, "one.example").await;
    let before = key_of(&harness, &domain).await;
    signs(&harness).await;
    let signed = signed_by("one.example", &before[0]);
    assert_eq!(table(&site), signed);
    let file = keys(&site).join(format!("one.example_{}.key", before[0]));
    let held = fs::read(&file).expect("the key of the domain");

    fs::remove_file(&file).expect("the key goes");
    run_job(&harness, JOB).await;
    assert!(fs::read(&file).expect("the key is back") == held);
    assert_eq!(table(&site), signed);
    assert_eq!(
        key_of(&harness, &domain).await[..3],
        [&before[0], "signing", &before[2]]
    );
    assert_eq!(problems(&harness).await, [Value::Null; 0]);

    fs::remove_file(&file).expect("the key goes again");
    fs::write(site.path(SEAL), "7a".repeat(32)).expect("another sealing key");
    run_job(&harness, JOB).await;
    let retired = "SELECT sealed FROM hosting_mail_key WHERE state = 'retired'";
    assert_eq!(rows(&harness, retired).await, [before[3].clone()]);
    let after = key_of(&harness, &domain).await;
    assert_eq!(after[1], "new");
    assert!(after[0] != before[0] && after[2] != before[2]);
    assert_eq!(table(&site), "");
    let lost = json!({ "key": "hosting.mail.key.lost", "params": { "domain": "one.example" } });
    assert_eq!(problems(&harness).await, [lost]);
    signs(&harness).await;
    assert_eq!(table(&site), signed_by("one.example", &after[0]));
    assert_eq!(problems(&harness).await, [Value::Null; 0]);
    harness.finish().await;
}

#[tokio::test]
async fn beside_a_filter_of_the_server_nothing_is_a_problem_and_the_check_says_who_signs() {
    let site = Site::new();
    site.set_up_signer();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let domain = domain_of(&harness, Who::A1, "one.example").await;
    key_of(&harness, &domain).await;
    signs(&harness).await;
    site.filter_of_the_server();
    fs::remove_dir_all(keys(&site)).expect("the folder of the keys goes");
    for _ in 0..4 {
        run_job(&harness, JOB).await;
    }
    assert_eq!(problems(&harness).await, [Value::Null; 0]);
    let told = harness
        .call(Who::A1, DOMAIN_CHECK, json!({ "id": domain }))
        .await;
    let told = data(&told).to_string();
    assert!(
        told.contains("hosting.mail.check.dkim.own_filter"),
        "{told}"
    );
    let key = harness
        .call(Who::A1, KEY_GET, json!({ "id": domain }))
        .await;
    assert_eq!(data(&key)["signing"], "stopped");
    harness.finish().await;
}

#[tokio::test]
async fn an_unfinished_setup_is_told_to_everybody_and_the_way_out_to_an_administrator_alone() {
    let site = Site::new();
    fs::remove_file(site.path("system/etc/keel-mail-filter/ready")).expect("the mark goes");
    let harness = mail(&site, with_dns(&site)).boot().await;
    let domain = domain_of(&harness, Who::A1, "one.example").await;
    for (who, screen) in [
        (Who::Admin, json!("keel.component.list")),
        (Who::A1, Value::Null),
    ] {
        let listed = harness.call(who, DOMAIN_LIST, json!({})).await;
        let notice = &data(&listed)["notice"];
        assert_eq!(notice["title"], "The mail setup is not finished", "{who:?}");
        assert_eq!(notice["open"]["screen"], screen, "{who:?}");
    }
    let key = harness
        .call(Who::A1, KEY_GET, json!({ "id": domain }))
        .await;
    assert_eq!(
        *data(&key),
        json!({ "keys": [], "signing": "none", "startsByItself": false })
    );
    let made = "INSERT INTO hosting_mail_key (id, account_id, domain_id, selector, public_key, sealed, state, created_at) SELECT id, account_id, id, 'keel20261230', 'QUJD', 'sealed', 'new', now() FROM hosting_mail_domain RETURNING id";
    assert_eq!(rows(&harness, made).await.len(), 1);
    let key = harness
        .call(Who::A1, KEY_GET, json!({ "id": domain }))
        .await;
    assert_eq!(data(&key)["signing"], "new");
    assert_eq!(data(&key)["startsByItself"], false);
    harness.finish().await;
}

#[tokio::test]
async fn a_removal_that_waits_never_locks_a_user_made_again_in_its_place() {
    let site = Site::new();
    site.set_up_signer();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let domain = domain_of(&harness, Who::A1, "one.example").await;
    let [selector, ..] = key_of(&harness, &domain).await;
    signs(&harness).await;
    assert_eq!(table(&site), signed_by("one.example", &selector));

    let shut = |mode| fs::set_permissions(keys(&site), fs::Permissions::from_mode(mode));
    shut(0o550).expect("the folder takes no new table");
    let again = seed_user(
        &harness,
        &site,
        harness.fixtures().accounts.a1,
        "hp_seeded",
        FIRST_UID + 5,
        "keel-panel-seeded",
    )
    .await;
    let owed = format!(
        "INSERT INTO hosting_user_removal (id, name, uid, home, locked, confirmed, error, created_at) SELECT 'left', name, uid, home, false, true, 'host.error.unreachable', now() FROM hosting_user WHERE id = '{again}' RETURNING id"
    );
    assert_eq!(rows(&harness, &owed).await, ["left"]);
    eventually("the removal has nothing to wait for", async || {
        rows(&harness, OWED).await.is_empty()
    })
    .await;
    assert_eq!(table(&site), "", "the new table could not be written");
    assert!(!site.locked("hp_seeded"));
    let calls = site.calls();
    let is_touched = calls
        .iter()
        .any(|call| call.starts_with("userdel ") || call.starts_with("usermod "));
    assert!(!is_touched, "{calls:?}");

    site.break_check("getent", true);
    execute(&harness, "INSERT INTO hosting_user_removal (id, name, locked, confirmed, error, created_at) VALUES ('open', 'hp_open', false, true, 'host.error.unreachable', now())").await;
    eventually(
        "the problem says why the account is not locked",
        async || {
            let told = problems_of(&harness, "hosting.user.removal").await;
            told.iter().any(|problem| {
                let detail = problem["params"]["detail"].as_str().unwrap_or_default();
                problem["key"] == "hosting.user.removal_not_locked"
                    && detail.contains("is unreadable")
            })
        },
    )
    .await;
    shut(0o750).expect("the folder takes a table again");
    harness.finish().await;
}

#[tokio::test]
async fn the_limit_of_an_hour_reaches_the_server_and_a_mailbox_over_it_is_a_problem() {
    let site = Site::new();
    site.set_up_signer();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let domain = domain_of(&harness, Who::A1, "one.example").await;
    let made = harness
        .call(
            Who::A1,
            "hosting.mail.mailbox.create",
            json!({ "domain": domain, "local": "box", "password": "correct horse battery" }),
        )
        .await;
    data(&made);
    let set = harness
        .call(
            Who::Admin,
            "settings.set",
            json!({ "key": "hosting.mail.hourly_limit", "value": 30 }),
        )
        .await;
    data(&set);
    run_job(&harness, JOB).await;
    let limits = fs::read_to_string(keys(&site).join("limits")).expect("the limit is told");
    assert_eq!(limits, "hour 30\n");
    assert_eq!(problems(&harness).await, [Value::Null; 0]);

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a time after 1970")
        .as_secs();
    let folder = site.path("system/var/lib/keel-mail-filter");
    fs::create_dir_all(&folder).expect("the folder of the filter");
    let said = format!("{now} box@one.example\n{now} nobody@one.example\n");
    fs::write(folder.join("limited"), said).expect("what the filter says");
    run_job(&harness, JOB).await;
    let limited = json!({
        "key": "hosting.mail.mailbox.limited",
        "params": { "mailbox": "box@one.example", "limit": 30 }
    });
    assert_eq!(problems(&harness).await, [limited]);
    harness.finish().await;
}
