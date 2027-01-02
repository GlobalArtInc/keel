use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::ErrorCode;
use keel_testkit::{Builder, Harness, Reply, Who, tokio};

use crate::bridge::with_dns;
use crate::stops::{preview, switch};
use crate::support::{Site, chosen, composed, data, eventually, rows};

const DOMAIN_CREATE: &str = "hosting.mail.domain.create";
const MAILBOX_CREATE: &str = "hosting.mail.mailbox.create";
const MAILBOX_EDIT: &str = "hosting.mail.mailbox.edit";
const MAILBOX_DELETE: &str = "hosting.mail.mailbox.delete";
const PASSWORD: &str = "correct horse battery";
const SPF: &str = "\"v=spf1 mx -all\"";
const DMARC: &str = "\"v=DMARC1; p=none\"";
const RECORD_LIST: &str = "hosting.mail.record.list";
const RECORD_PUBLISH: &str = "hosting.mail.record.publish";
const DOMAIN_CHECK: &str = "hosting.mail.domain.check";
const BROKEN: &str = "postfix: [emerg] the configuration of the test is broken";

pub(crate) fn mail(site: &Site, builder: Builder) -> Builder {
    let owner = fs::metadata(site.path("passwd")).expect("the passwd of the site");
    let (uid, gid) = (owner.uid(), owner.gid());
    let passwd = fs::read_to_string(site.path("passwd")).expect("passwd");
    fs::write(
        site.path("passwd"),
        format!("{passwd}dovecot:x:{uid}:{gid}::/nonexistent:/usr/sbin/nologin\n"),
    )
    .expect("the dovecot user");
    let group = fs::read_to_string(site.path("group")).expect("group");
    fs::write(site.path("group"), format!("{group}dovecot:x:{gid}:\n")).expect("the dovecot group");
    mail_again(site, builder)
}

pub(crate) fn mail_again(site: &Site, builder: Builder) -> Builder {
    builder.section(
        "hosting_mail",
        json!({
            "maildirs_dir": site.path("maildirs").display().to_string(),
            "dumps_dir": site.path("dumps").display().to_string(),
        }),
    )
}

fn map(site: &Site, name: &str) -> String {
    fs::read_to_string(site.path("mail").join(format!("keel-panel-{name}"))).unwrap_or_default()
}

fn passwd_file(site: &Site) -> String {
    fs::read_to_string(site.path("dovecot").join("keel-panel-passwd")).unwrap_or_default()
}

pub(crate) async fn domain_of_a1(harness: &Harness, name: &str) -> String {
    let a1 = harness.fixtures().accounts.a1;
    created(
        harness,
        Who::Admin,
        DOMAIN_CREATE,
        json!({ "name": name, "account": a1 }),
    )
    .await
}

async fn created(harness: &Harness, who: Who, function: &str, params: Value) -> String {
    let reply = harness.call(who, function, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn state_is(harness: &Harness, table: &str, id: &str, state: &str) {
    let sql = format!("SELECT state FROM {table} WHERE id = '{id}'");
    eventually(&format!("{table} {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

async fn mailbox(harness: &Harness, domain: &str, local: &str) -> String {
    created(
        harness,
        Who::A1,
        MAILBOX_CREATE,
        json!({ "domain": domain, "local": local, "password": PASSWORD }),
    )
    .await
}

async fn account(harness: &Harness, verb: &str) {
    let a1 = harness.fixtures().accounts.a1;
    let reply = harness
        .call(
            Who::Reseller,
            &format!("keel.account.{verb}"),
            json!({ "id": a1 }),
        )
        .await;
    data(&reply);
}

#[tokio::test]
async fn a_mailbox_lands_in_the_virtual_maps_and_the_passwd_file() {
    let site = Site::new();
    let harness = mail(&site, composed(&site)).boot().await;
    assert!(harness.modules().contains(&"dns_peer".to_owned()));
    let domain = domain_of_a1(&harness, "Example.ORG").await;
    state_is(&harness, "hosting_mail_domain", &domain, "active").await;
    assert_eq!(map(&site, "domains"), "example.org OK\n");

    let reply = harness
        .call(
            Who::A1,
            MAILBOX_CREATE,
            json!({
                "domain": domain,
                "local": "Box",
                "password": PASSWORD,
                "quota": 512,
                "aliases": ["info"],
                "forwards": ["me@example.net"],
            }),
        )
        .await;
    let answer = data(&reply);
    assert_eq!(answer["address"], "box@example.org");
    assert!(answer.get("passwordHash").is_none(), "{answer}");
    let id = answer["id"].as_str().expect("an id").to_owned();
    state_is(&harness, "hosting_mailbox", &id, "active").await;

    assert_eq!(
        map(&site, "mailboxes"),
        format!("box@example.org keel-panel-{id}/Maildir/\n")
    );
    assert_eq!(
        map(&site, "aliases"),
        "box@example.org box@example.org, me@example.net\ninfo@example.org box@example.org\n"
    );
    let senders = "box@example.org box@example.org\ninfo@example.org box@example.org\n";
    assert_eq!(map(&site, "senders"), senders);
    let home = site.path("maildirs").join(format!("keel-panel-{id}"));
    let line = passwd_file(&site);
    let (user, rest) = line.split_once(':').expect("a passwd line");
    assert_eq!(user, "box@example.org");
    assert!(
        rest.starts_with("{ARGON2ID}$argon2id$v=19$m=19456,t=2,p=1$"),
        "{line}"
    );
    assert!(!rest.contains(PASSWORD), "{line}");
    assert!(
        line.ends_with(&format!(
            "::::{}::userdb_quota_storage_size=512M\n",
            home.display()
        )),
        "{line}"
    );
    let meta = fs::metadata(site.path("dovecot").join("keel-panel-passwd")).expect("the passwd");
    assert_eq!(meta.permissions().mode() & 0o777, 0o640);
    let mail = site.path("mail");
    let calls = site.calls();
    for expected in [
        "postfix check".to_owned(),
        format!(
            "postmap hash:{0}/keel-panel-domains hash:{0}/keel-panel-mailboxes hash:{0}/keel-panel-aliases",
            mail.display()
        ),
        "systemctl reload postfix".to_owned(),
        "doveconf -n".to_owned(),
        "systemctl reload dovecot".to_owned(),
    ] {
        assert!(calls.contains(&expected), "{expected} in {calls:?}");
    }

    let taken = harness
        .call(
            Who::A1,
            MAILBOX_CREATE,
            json!({ "domain": domain, "local": "info", "password": PASSWORD }),
        )
        .await;
    let error = taken.error().expect("an alias is taken as a mailbox name");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, "local");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.mail.mailbox.error.exists")
    );

    let reloads = || {
        let calls = site.calls();
        let is_reload = |call: &&String| *call == "systemctl reload postfix";
        calls.iter().filter(is_reload).count()
    };
    let before = reloads();
    account(&harness, "suspend").await;
    eventually("the suspended mailbox refuses logins", async || {
        passwd_file(&site).ends_with("userdb_quota_storage_size=512M nologin=y\n")
    })
    .await;
    assert_eq!(map(&site, "mailboxes").lines().count(), 1);
    assert_eq!(map(&site, "senders"), "");
    assert_eq!(reloads(), before + 1);
    let held = json!({ "domain": domain, "local": "held", "password": PASSWORD });
    let held = created(&harness, Who::Admin, MAILBOX_CREATE, held).await;
    state_is(&harness, "hosting_mailbox", &held, "active").await;
    assert_eq!(map(&site, "senders"), "");
    let resumed = "box@example.org box@example.org\nheld@example.org held@example.org\ninfo@example.org box@example.org\n";
    account(&harness, "resume").await;
    eventually(
        "the resumed mailboxes take logins and send again",
        async || !passwd_file(&site).contains("nologin=y") && map(&site, "senders") == resumed,
    )
    .await;
    data(
        &harness
            .call(Who::A1, MAILBOX_DELETE, json!({ "ids": [held] }))
            .await,
    );
    eventually("the other mailbox is gone", async || {
        map(&site, "senders") == senders
    })
    .await;

    fs::create_dir_all(home.join("Maildir/cur")).expect("a maildir");
    let backup = tempfile::tempdir().expect("a backup directory");
    let source = harness
        .registry()
        .contributions()
        .of::<BackupSource>()
        .find(|source| source.name() == "hosting_mail.maildirs")
        .expect("the maildirs are a backup source")
        .write_hook();
    source(BackupDir::new(
        "hosting_mail.maildirs",
        backup.path().to_owned(),
        Db::from_connection(harness.db().clone()),
        harness.data_dir(),
        harness.registry().services().clone(),
    ))
    .await
    .expect("the maildirs are archived");
    assert_eq!(
        fs::read_to_string(backup.path().join("maildirs.tar")).expect("the archive"),
        "the maildirs of the test\n"
    );
    assert!(site.calls().contains(&format!(
        "tar --create --file=- --directory={} .",
        site.path("maildirs").display()
    )));
    assert_eq!(
        fs::read_dir(site.path("dumps")).expect("the dumps").count(),
        0
    );

    let reply = harness
        .call(Who::A1, MAILBOX_DELETE, json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&reply)["deleted"], 1);
    eventually("the maildir is removed", async || !home.exists()).await;
    assert_eq!(map(&site, "mailboxes"), "");
    assert_eq!(map(&site, "aliases"), "");
    assert_eq!(map(&site, "senders"), "");
    assert_eq!(passwd_file(&site), "");
    assert_eq!(map(&site, "domains"), "example.org OK\n");
}

#[tokio::test]
async fn a_domain_with_a_zone_gets_mx_and_spf_through_the_bridge() {
    let site = Site::new();
    let harness = mail(&site, with_dns(&site)).boot().await;
    assert!(harness.modules().contains(&"dns_local".to_owned()));
    let zone = created(
        &harness,
        Who::A1,
        "dns.zone.create",
        json!({ "name": "zoned.example" }),
    )
    .await;
    let reply = harness
        .call(Who::A1, DOMAIN_CREATE, json!({ "name": "zoned.example" }))
        .await;
    assert_eq!(data(&reply)["needsRecords"], false);
    let domain = data(&reply)["id"].as_str().expect("an id").to_owned();
    let listed = harness
        .call(Who::A1, RECORD_LIST, json!({ "id": domain }))
        .await;
    assert_eq!(data(&listed)["zone"], json!(zone));
    assert_eq!(data(&listed)["zoneHidden"], false);
    let records = format!(
        "SELECT type || ' ' || name || ' ' || value || ' ' || coalesce(priority::text, '-') FROM dns_record WHERE zone_id = '{zone}' ORDER BY type, name COLLATE \"C\""
    );
    assert_eq!(
        rows(&harness, &records).await,
        [
            "MX @ zoned.example 10".to_owned(),
            format!("TXT @ {SPF} -"),
            format!("TXT _dmarc {DMARC} -"),
        ]
    );
    state_is(&harness, "hosting_mail_domain", &domain, "active").await;

    let bare = domain_of_a1(&harness, "bare.example").await;
    state_is(&harness, "hosting_mail_domain", &bare, "active").await;
    assert_eq!(
        rows(&harness, "SELECT count(*)::text FROM dns_record").await,
        ["3"]
    );
    assert_eq!(map(&site, "domains"), "bare.example OK\nzoned.example OK\n");

    let taken = harness
        .call(Who::A2, DOMAIN_CREATE, json!({ "name": "zoned.example" }))
        .await;
    let error = taken.error().expect("a mail domain exists once");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.mail.domain.error.exists")
    );
}

#[tokio::test]
async fn a_failing_postfix_check_rolls_back() {
    let site = Site::new();
    let harness = mail(&site, composed(&site)).boot().await;
    let domain = domain_of_a1(&harness, "example.org").await;
    let first = mailbox(&harness, &domain, "first").await;
    state_is(&harness, "hosting_mailbox", &first, "active").await;
    let mailboxes = map(&site, "mailboxes");
    let passwd = passwd_file(&site);
    let postmaps = |site: &Site| {
        site.calls()
            .iter()
            .filter(|call| call.starts_with("postmap "))
            .count()
    };
    let before = postmaps(&site);

    site.break_check("postfix", true);
    let second = mailbox(&harness, &domain, "second").await;
    state_is(&harness, "hosting_mailbox", &second, "error").await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT error FROM hosting_mailbox WHERE id = '{second}'")
        )
        .await,
        [BROKEN]
    );
    assert_eq!(map(&site, "mailboxes"), mailboxes);
    assert!(passwd_file(&site).starts_with(&passwd));
    assert!(passwd_file(&site).contains("second@example.org:{ARGON2ID}"));
    assert_eq!(postmaps(&site), before);
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT state FROM hosting_mailbox WHERE id = '{first}'")
        )
        .await,
        ["active"]
    );

    site.break_check("postfix", false);
    let reply = harness
        .call(
            Who::A1,
            MAILBOX_EDIT,
            json!({ "id": second, "quota": 0, "aliases": ["sales"], "forwards": ["me@example.net"] }),
        )
        .await;
    data(&reply);
    state_is(&harness, "hosting_mailbox", &second, "active").await;
    assert!(map(&site, "mailboxes").contains("second@example.org "));
    assert!(passwd_file(&site).contains("second@example.org:{ARGON2ID}"));
    assert_eq!(postmaps(&site), before + 1);

    site.break_check("postmap", true);
    let third = mailbox(&harness, &domain, "third").await;
    state_is(&harness, "hosting_mailbox", &third, "error").await;
    let placed = map(&site, "mailboxes");
    assert!(placed.contains("third@example.org "));
    let failed = postmaps(&site);
    assert_eq!(failed, before + 2);

    site.break_check("postmap", false);
    let reply = harness
        .call(
            Who::A1,
            MAILBOX_EDIT,
            json!({ "id": second, "password": "another horse battery", "quota": 0 }),
        )
        .await;
    assert_eq!(data(&reply)["aliases"], json!(["sales"]));
    assert_eq!(data(&reply)["forwards"], json!(["me@example.net"]));
    state_is(&harness, "hosting_mailbox", &third, "active").await;
    assert_eq!(map(&site, "mailboxes"), placed);
    assert_eq!(postmaps(&site), failed + 1);

    let reply = harness
        .call(
            Who::A1,
            MAILBOX_EDIT,
            json!({ "id": second, "quota": 0, "aliases": [], "forwards": [] }),
        )
        .await;
    assert_eq!(data(&reply)["aliases"], json!([]));
    assert_eq!(data(&reply)["forwards"], json!([]));
}

#[tokio::test]
async fn a_suspended_mailbox_takes_no_login_when_postfix_does_not_read_its_maps() {
    let site = Site::new();
    let harness = mail(&site, composed(&site)).boot().await;
    let domain = domain_of_a1(&harness, "example.org").await;
    let held = mailbox(&harness, &domain, "box").await;
    state_is(&harness, "hosting_mailbox", &held, "active").await;
    assert!(!passwd_file(&site).contains("nologin=y"));

    site.break_check("postfix", true);
    account(&harness, "suspend").await;
    state_is(&harness, "hosting_mailbox", &held, "error").await;
    assert!(passwd_file(&site).ends_with("nologin=y\n"));
    assert!(map(&site, "senders").contains("box@example.org"));

    site.break_check("postfix", false);
    account(&harness, "resume").await;
    state_is(&harness, "hosting_mailbox", &held, "active").await;
    assert!(!passwd_file(&site).contains("nologin=y"));
}

#[tokio::test]
async fn a_mailbox_of_a_suspended_account_is_shut_whatever_its_own_row_says() {
    let site = Site::new();
    let harness = mail(&site, composed(&site)).boot().await;
    let domain = domain_of_a1(&harness, "example.org").await;
    let held = mailbox(&harness, &domain, "box").await;
    state_is(&harness, "hosting_mailbox", &held, "active").await;
    account(&harness, "suspend").await;
    eventually("the mailbox of the account is shut", async || {
        passwd_file(&site).contains("nologin=y")
    })
    .await;

    let forgotten = "UPDATE hosting_mailbox SET suspended = false RETURNING id";
    assert_eq!(rows(&harness, forgotten).await, [held]);
    let other = harness.fixtures().accounts.a2;
    let params = json!({ "name": "other.example", "account": other });
    let other = created(&harness, Who::Admin, DOMAIN_CREATE, params).await;
    let params = json!({ "domain": other, "local": "desk", "password": PASSWORD });
    let other = created(&harness, Who::A2, MAILBOX_CREATE, params).await;
    state_is(&harness, "hosting_mailbox", &other, "active").await;
    let senders = map(&site, "senders");
    assert!(senders.contains("desk@other.example"), "{senders}");
    assert!(!senders.contains("box@example.org"), "{senders}");
    assert!(passwd_file(&site).contains("nologin=y"));

    account(&harness, "resume").await;
    eventually("the mailbox is open again", async || {
        !passwd_file(&site).contains("nologin=y")
            && map(&site, "senders").contains("box@example.org")
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_policy_of_the_zone_is_left_alone_and_a_lost_record_is_published_again() {
    let site = Site::new();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let zone = created(
        &harness,
        Who::A1,
        "dns.zone.create",
        json!({ "name": "kept.example" }),
    )
    .await;
    for (name, value) in [("@", "v=spf1 -all"), ("_dmarc", "v=DMARC1; p=reject")] {
        let record = json!({ "zone": zone, "type": "TXT", "name": name, "value": value });
        created(&harness, Who::A1, "dns.record.create", record).await;
    }
    let reply = harness
        .call(Who::A1, DOMAIN_CREATE, json!({ "name": "kept.example" }))
        .await;
    assert_eq!(data(&reply)["needsRecords"], true);
    let domain = data(&reply)["id"].as_str().expect("an id").to_owned();
    let records = format!(
        "SELECT type || ' ' || name || ' ' || value FROM dns_record WHERE zone_id = '{zone}' ORDER BY type, name COLLATE \"C\""
    );
    let kept = [
        "MX @ kept.example",
        "TXT @ \"v=spf1 -all\"",
        "TXT _dmarc \"v=DMARC1; p=reject\"",
    ];
    assert_eq!(rows(&harness, &records).await, kept);

    let lost = format!("SELECT id FROM dns_record WHERE zone_id = '{zone}' AND type = 'MX'");
    let lost = rows(&harness, &lost).await;
    data(
        &harness
            .call(Who::A1, "dns.record.delete", json!({ "ids": lost }))
            .await,
    );
    for (added, same) in [(1, 0), (0, 1)] {
        let reply = harness
            .call(Who::A1, RECORD_PUBLISH, json!({ "ids": [domain] }))
            .await;
        assert_eq!(
            data(&reply),
            &json!({ "added": added, "same": same, "taken": 2, "full": 0, "elsewhere": 0 })
        );
        assert_eq!(rows(&harness, &records).await, kept);
    }
}

#[tokio::test]
async fn a_zone_at_its_limit_stops_neither_a_mail_domain_nor_the_other_zones() {
    let site = Site::new();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let a1 = harness.fixtures().accounts.a1;
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'dns.record.max', '2'::jsonb)",
            [a1.to_string().into()],
        ))
        .await
        .expect("the limit of two records");
    let mut domains = Vec::new();
    for name in ["full.example", "lost.example"] {
        let params = json!({ "name": name });
        created(&harness, Who::A1, "dns.zone.create", params.clone()).await;
        domains.push(created(&harness, Who::A1, DOMAIN_CREATE, params).await);
    }
    let records = "SELECT z.name || ' ' || r.type FROM dns_record r JOIN dns_zone z ON z.id = r.zone_id ORDER BY 1";
    let placed = [
        "full.example MX",
        "full.example TXT",
        "lost.example MX",
        "lost.example TXT",
    ];
    assert_eq!(rows(&harness, records).await, placed);

    let lost = "SELECT r.id FROM dns_record r JOIN dns_zone z ON z.id = r.zone_id WHERE z.name = 'lost.example' AND r.type = 'MX'";
    let lost = rows(&harness, lost).await;
    data(
        &harness
            .call(Who::A1, "dns.record.delete", json!({ "ids": lost }))
            .await,
    );
    let serial = "SELECT serial::text FROM dns_zone WHERE name = 'full.example'";
    let before = rows(&harness, serial).await;
    let reply = harness
        .call(Who::A1, RECORD_PUBLISH, json!({ "ids": domains }))
        .await;
    assert_eq!(
        data(&reply),
        &json!({ "added": 1, "same": 3, "taken": 0, "full": 2, "elsewhere": 0 })
    );
    assert_eq!(rows(&harness, records).await, placed);
    assert_eq!(rows(&harness, serial).await, before);
}

#[tokio::test]
async fn the_records_of_a_mail_domain_are_for_its_account_alone() {
    let site = Site::new();
    let harness = mail(&site, composed(&site)).boot().await;
    let domain = domain_of_a1(&harness, "example.org").await;

    let listed = harness
        .call(Who::A1, RECORD_LIST, json!({ "id": domain }))
        .await;
    let listed = data(&listed);
    assert_eq!(listed["note"], "hosting.mail.record.no_key");
    assert_eq!(listed["zone"], Value::Null);
    assert_eq!(listed["records"].as_array().map(Vec::len), Some(3));
    assert_eq!(listed["records"][2]["name"], "_dmarc.example.org");
    assert_eq!(listed["records"][2]["value"], "v=DMARC1; p=none");

    let published = harness
        .call(Who::A1, RECORD_PUBLISH, json!({ "ids": [domain] }))
        .await;
    assert_eq!(data(&published)["elsewhere"], 3);

    let checked = harness
        .call(Who::A1, DOMAIN_CHECK, json!({ "id": domain }))
        .await;
    let checked = data(&checked)["rows"].as_array().expect("rows");
    let records: Vec<&str> = checked
        .iter()
        .filter_map(|row| row["record"].as_str())
        .collect();
    assert_eq!(records, ["mx", "spf", "dkim", "dmarc", "ptr"]);
    assert_eq!(checked[2]["key"], "hosting.mail.check.dkim.no_key");

    for (function, params) in [
        (RECORD_LIST, json!({ "id": domain })),
        (DOMAIN_CHECK, json!({ "id": domain })),
        (RECORD_PUBLISH, json!({ "ids": [domain] })),
    ] {
        let reply = harness.call(Who::A2, function, params).await;
        let error = reply.error().expect("a domain of another account");
        assert_eq!(error.code, ErrorCode::NotFound, "{function}: {error:?}");
    }
}

fn unproven(reply: &Reply) -> bool {
    reply
        .error()
        .and_then(|error| error.fields.first())
        .and_then(|field| field.key.as_deref())
        == Some("hosting.mail.domain.error.unproven")
}

#[tokio::test]
async fn a_customer_cannot_add_a_mail_domain_outside_its_own_zones() {
    let site = Site::new();
    let harness = mail(&site, with_dns(&site)).boot().await;
    created(
        &harness,
        Who::A1,
        "dns.zone.create",
        json!({ "name": "own.example" }),
    )
    .await;
    created(
        &harness,
        Who::Reseller,
        "dns.zone.create",
        json!({ "name": "reseller.example" }),
    )
    .await;

    let loose = harness
        .call(Who::A1, DOMAIN_CREATE, json!({ "name": "loose.example" }))
        .await;
    assert!(unproven(&loose), "{:?}", loose.error());
    let near = harness
        .call(Who::A1, DOMAIN_CREATE, json!({ "name": "disown.example" }))
        .await;
    assert!(unproven(&near), "{:?}", near.error());
    assert!(
        rows(&harness, "SELECT name FROM hosting_mail_domain")
            .await
            .is_empty()
    );

    created(
        &harness,
        Who::A1,
        DOMAIN_CREATE,
        json!({ "name": "mail.own.example" }),
    )
    .await;
    created(
        &harness,
        Who::A1,
        DOMAIN_CREATE,
        json!({ "name": "own.example" }),
    )
    .await;
    created(
        &harness,
        Who::A1,
        DOMAIN_CREATE,
        json!({ "name": "mail.reseller.example" }),
    )
    .await;
    created(
        &harness,
        Who::Admin,
        "dns.zone.create",
        json!({ "name": "root.example" }),
    )
    .await;
    let rooted = harness
        .call(
            Who::A1,
            DOMAIN_CREATE,
            json!({ "name": "www.root.example" }),
        )
        .await;
    assert!(unproven(&rooted), "{:?}", rooted.error());
    harness.finish().await;

    let peer_site = Site::new();
    let peered = mail(&peer_site, composed(&peer_site)).boot().await;
    let refused = peered
        .call(Who::A1, DOMAIN_CREATE, json!({ "name": "own.example" }))
        .await;
    assert!(unproven(&refused), "{:?}", refused.error());
}

#[tokio::test]
async fn an_administrator_may_add_a_mail_domain_without_a_zone() {
    let site = Site::new();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let a1 = harness.fixtures().accounts.a1;
    let domain = created(
        &harness,
        Who::Admin,
        DOMAIN_CREATE,
        json!({ "name": "loose.example", "account": a1 }),
    )
    .await;
    state_is(&harness, "hosting_mail_domain", &domain, "active").await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT account_id FROM hosting_mail_domain WHERE id = '{domain}'")
        )
        .await,
        [a1.to_string()]
    );
}

#[tokio::test]
async fn a_customer_cannot_take_the_apex_of_an_ancestor_zone_as_a_mail_domain() {
    let site = Site::new();
    let harness = mail(&site, with_dns(&site)).boot().await;
    created(
        &harness,
        Who::Reseller,
        "dns.zone.create",
        json!({ "name": "reseller.example" }),
    )
    .await;

    let apex = harness
        .call(
            Who::A1,
            DOMAIN_CREATE,
            json!({ "name": "reseller.example" }),
        )
        .await;
    assert!(unproven(&apex), "{:?}", apex.error());
    created(
        &harness,
        Who::A1,
        DOMAIN_CREATE,
        json!({ "name": "shop.reseller.example" }),
    )
    .await;
}

#[tokio::test]
async fn a_reseller_adds_a_mail_domain_for_its_customer_inside_the_customers_zone() {
    let site = Site::new();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let a1 = harness.fixtures().accounts.a1;
    created(
        &harness,
        Who::A1,
        "dns.zone.create",
        json!({ "name": "own.example" }),
    )
    .await;

    let domain = created(
        &harness,
        Who::Reseller,
        DOMAIN_CREATE,
        json!({ "name": "mail.own.example", "account": a1 }),
    )
    .await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT account_id FROM hosting_mail_domain WHERE id = '{domain}'")
        )
        .await,
        [a1.to_string()]
    );
}

#[tokio::test]
async fn the_mail_server_stops_receiving_first_and_starts_with_what_was_written_meanwhile() {
    let site = Site::new();
    let harness = mail(&site, composed(&site)).boot().await;
    let domain = domain_of_a1(&harness, "example.org").await;
    state_is(&harness, "hosting_mail_domain", &domain, "active").await;
    let id = mailbox(&harness, &domain, "box").await;
    state_is(&harness, "hosting_mailbox", &id, "active").await;

    let part = "hosting.mail";
    let own = json!(
        "The panel sends its own mail through this server: notifications and password links do not go out"
    );
    let items = async || preview(&harness, part).await["items"].clone();
    let before = items().await;
    assert_eq!(
        before.as_array().expect("items")[..2],
        [
            "1 mailbox receives no mail and cannot be opened",
            "Mail that sites send through sendmail waits in the queue; sites that send to port 25 get an error",
        ]
    );
    assert_ne!(before[2], own);
    let channel = json!({
        "kind": "email",
        "name": "Administrators",
        "email": { "host": "127.0.0.1", "port": 25, "from": "panel@example.net", "to": "admin@example.net" },
    });
    data(
        &harness
            .call(Who::Admin, "notify.channel.set", channel)
            .await,
    );
    assert_eq!(items().await[2], own);

    assert_eq!(
        switch(&harness, "off", part).await,
        json!(["postfix", "dovecot"])
    );
    account(&harness, "suspend").await;
    eventually("the suspended mailbox is written", async || {
        passwd_file(&site).ends_with("nologin=y\n")
    })
    .await;
    state_is(&harness, "hosting_mailbox", &id, "active").await;
    switch(&harness, "on", part).await;
    let mut calls = site.calls();
    calls.retain(|call| call.contains(" --now "));
    assert_eq!(
        calls,
        [
            "systemctl disable --now postfix",
            "systemctl disable --now dovecot",
            "systemctl enable --now dovecot",
            "systemctl enable --now postfix",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_mail_domain_asked_for_by_value_is_found_whatever_its_name() {
    let site = Site::new();
    let harness = mail(&site, with_dns(&site)).boot().await;
    domain_of_a1(&harness, "first.example").await;
    let second = domain_of_a1(&harness, "second.example").await;
    let function = "hosting.mail.domain.options";
    let own = chosen(&harness, Who::A1, function, &[&second]).await;
    assert_eq!(own, [second.as_str()]);
    let foreign = chosen(&harness, Who::A2, function, &[&second]).await;
    assert!(foreign.is_empty(), "{foreign:?}");
    harness.finish().await;
}
