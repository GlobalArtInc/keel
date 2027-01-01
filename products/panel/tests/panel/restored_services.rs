use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::Duration;

use keel::prelude::*;
use keel_testkit::{Harness, Who, tokio};

use crate::mail::{domain_of_a1, mail, mail_again};
use crate::remote::execute;
use crate::restored::{forget_as_the_restore_does, lose};
use crate::stops::switch;
use crate::support::{
    Site, composed, composed_bare, create, data, eventually, rows, state_becomes,
};

const PASSWORD: &str = "correct horse battery";
const LOGINS: &str = "SELECT login || ' ' || state || ' ' || coalesce(error, '-') FROM hosting_ftp_user ORDER BY login";
const MAIL: &str = "SELECT state || ' ' || updated_at::text FROM (SELECT state, updated_at FROM hosting_mail_domain UNION ALL SELECT state, updated_at FROM hosting_mailbox) AS mail ORDER BY 1";
const SERVICES: [&str; 4] = ["postfix ", "postmap ", "doveconf ", "systemctl reload "];
const SETTLE: Duration = Duration::from_millis(500);

async fn made(harness: &Harness, who: Who, function: &str, params: Value) -> String {
    let reply = harness.call(who, function, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn hosted(harness: &Harness, who: Who, name: &str) -> (String, String) {
    let user = create(harness, who, name).await;
    state_becomes(harness, &user, "active").await;
    let site = json!({ "user": user, "domain": format!("{name}.example.org"), "root": "public" });
    let site = made(harness, who, "hosting.site.create", site).await;
    (user, site)
}

async fn login(harness: &Harness, who: Who, site: &str, name: &str) -> String {
    let params = json!({ "site": site, "name": name, "password": PASSWORD });
    let id = made(harness, who, "hosting.ftp.create", params).await;
    served(harness, &format!("hp_{name}")).await;
    id
}

async fn served(harness: &Harness, login: &str) {
    eventually(&format!("the login {login} is active"), async || {
        rows(harness, LOGINS)
            .await
            .contains(&format!("{login} active -"))
    })
    .await;
}

fn user_file(site: &Site, login: &str) -> PathBuf {
    site.path("ftp-users").join(login)
}

fn passwd(site: &Site) -> PathBuf {
    site.path("ftp").join("keel-panel-passwd")
}

fn listed(site: &Site) -> Vec<String> {
    fs::read_to_string(passwd(site))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split(':').next())
        .map(str::to_owned)
        .collect()
}

fn mail_files(site: &Site) -> [PathBuf; 5] {
    [
        site.path("mail/keel-panel-domains"),
        site.path("mail/keel-panel-mailboxes"),
        site.path("mail/keel-panel-aliases"),
        site.path("mail/keel-panel-senders"),
        site.path("dovecot/keel-panel-passwd"),
    ]
}

fn read(files: &[PathBuf]) -> Vec<Option<String>> {
    files
        .iter()
        .map(|file| fs::read_to_string(file).ok())
        .collect()
}

fn written(files: &[PathBuf]) -> Vec<u64> {
    files
        .iter()
        .map(|file| fs::metadata(file).expect("a written file").ino())
        .collect()
}

fn clear(files: &[PathBuf]) {
    for file in files {
        fs::remove_file(file).expect("a file of the previous server goes");
    }
}

fn count(site: &Site, tools: &[&str]) -> usize {
    site.calls()
        .iter()
        .filter(|call| tools.iter().any(|tool| call.starts_with(tool)))
        .count()
}

fn asked(site: &Site, package: &str) -> usize {
    site.calls()
        .iter()
        .filter(|call| {
            call.strip_suffix(package)
                .is_some_and(|rest| rest == " " || rest.starts_with("dpkg-query "))
        })
        .count()
}

async fn asked_again(site: &Site, package: &str, before: usize) {
    eventually(&format!("the panel asks for {package}"), async || {
        asked(site, package) > before
    })
    .await;
    tokio::time::sleep(SETTLE).await;
}

#[tokio::test]
async fn the_logins_of_a_user_that_is_not_there_wait_and_the_others_sign_in() {
    let site = Site::new();
    site.install_vsftpd();
    let harness = composed(&site).boot().await;
    let (alice, web) = hosted(&harness, Who::A1, "alice").await;
    let (_, theirs) = hosted(&harness, Who::A2, "carol").await;
    login(&harness, Who::A1, &web, "upload").await;
    let kept = login(&harness, Who::A2, &theirs, "carol").await;
    login(&harness, Who::A2, &theirs, "outside").await;
    forget_as_the_restore_does(&harness).await;
    execute(
        &harness,
        "UPDATE hosting_ftp_user SET directory = '../../etc' WHERE login = 'hp_outside'",
    )
    .await;
    let database = harness.stop().await;
    lose(&site, "alice");
    let files = ["hp_upload", "hp_carol", "hp_outside"].map(|login| user_file(&site, login));
    let before = read(&files);
    clear(&files);
    clear(&[passwd(&site)]);

    let harness = composed(&site).database(database).boot().await;
    eventually(
        "the login of the user that is there is listed",
        async || listed(&site) == ["hp_carol"],
    )
    .await;
    let edit = json!({ "id": kept, "directory": "uploads" });
    data(&harness.call(Who::A2, "hosting.ftp.edit", edit).await);
    eventually("the edited login has its directory", async || {
        fs::read_to_string(user_file(&site, "hp_carol"))
            .is_ok_and(|text| text.ends_with("/public/uploads\n"))
    })
    .await;
    served(&harness, "hp_carol").await;
    assert_eq!(listed(&site), ["hp_carol"]);
    assert!(!files[0].exists() && !files[2].exists());
    let missing = format!("SELECT coalesce(error, '-') FROM hosting_user WHERE id = '{alice}'");
    eventually("the missing user is found out", async || {
        rows(&harness, &missing).await == ["hosting.user.error.missing"]
    })
    .await;
    eventually("the skipped logins say why", async || {
        rows(&harness, LOGINS).await
            == [
                "hp_carol active -",
                "hp_outside error hosting.ftp.error.directory",
                "hp_upload error hosting.site.error.user_gone",
            ]
    })
    .await;

    let retry = json!({ "id": alice });
    data(&harness.call(Who::A1, "hosting.user.repair", retry).await);
    eventually("the login of the new user is listed", async || {
        listed(&site) == ["hp_carol", "hp_upload"]
    })
    .await;
    assert_eq!(read(&files)[0], before[0]);
    served(&harness, "hp_upload").await;
    harness.finish().await;
}

#[tokio::test]
async fn the_logins_come_back_once_vsftpd_is_there_and_answers_and_a_suspended_one_stays_out() {
    let site = Site::new();
    site.install_vsftpd();
    let harness = composed(&site).boot().await;
    let (_, web) = hosted(&harness, Who::A1, "alice").await;
    let (_, theirs) = hosted(&harness, Who::A2, "carol").await;
    login(&harness, Who::A1, &web, "upload").await;
    login(&harness, Who::A2, &theirs, "carol").await;
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let suspend = harness.call(Who::Reseller, "keel.account.suspend", account.clone());
    data(&suspend.await);
    eventually("the suspended login leaves the list", async || {
        listed(&site) == ["hp_carol"]
    })
    .await;
    served(&harness, "hp_upload").await;
    let files = [
        user_file(&site, "hp_carol"),
        passwd(&site),
        user_file(&site, "hp_upload"),
    ];
    let (before, states) = (read(&files), rows(&harness, LOGINS).await);

    let database = harness.stop().await;
    clear(&files);
    site.lack("vsftpd", true);
    let seen = asked(&site, "vsftpd");
    let harness = composed(&site).database(database).boot().await;
    asked_again(&site, "vsftpd", seen).await;
    let seen = asked(&site, "vsftpd");
    site.silence("dpkg-query", true);
    site.lack("vsftpd", false);
    asked_again(&site, "vsftpd", seen).await;
    assert_eq!(read(&files), vec![None; 3]);
    assert_eq!(rows(&harness, LOGINS).await, states);
    site.silence("dpkg-query", false);
    eventually("the files of the live login are back", async || {
        read(&files[..2]) == before[..2]
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    assert!(!files[2].exists());
    assert_eq!(rows(&harness, LOGINS).await, states);

    data(
        &harness
            .call(Who::Reseller, "keel.account.resume", account)
            .await,
    );
    eventually("the resumed login is listed", async || {
        listed(&site) == ["hp_carol", "hp_upload"] && files[2].exists()
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_login_gone_from_the_rows_leaves_the_list_at_a_start_and_no_list_is_made_for_none() {
    let site = Site::new();
    site.install_vsftpd();
    let harness = composed(&site).boot().await;
    let (_, web) = hosted(&harness, Who::A1, "alice").await;
    login(&harness, Who::A1, &web, "upload").await;
    assert_eq!(listed(&site), ["hp_upload"]);
    execute(&harness, "DELETE FROM hosting_ftp_user").await;
    let database = harness.stop().await;
    let harness = composed(&site).database(database).boot().await;
    eventually("the list is empty", async || {
        read(&[passwd(&site)]) == [Some(String::new())]
    })
    .await;

    let database = harness.stop().await;
    clear(&[passwd(&site)]);
    let harness = composed(&site).database(database).boot().await;
    tokio::time::sleep(SETTLE).await;
    assert!(!passwd(&site).exists());
    harness.finish().await;
}

#[tokio::test]
async fn the_file_of_a_deleted_login_whose_name_is_reserved_is_left_and_not_tried_again() {
    const LOGIN: &str = "01J9ZZZZZZZZZZZZZZZZZZZZZZ";
    let site = Site::new();
    site.install_vsftpd();
    let harness = composed(&site).boot().await;
    let (_, web) = hosted(&harness, Who::A1, "alice").await;
    let account = harness.fixtures().accounts.a1;
    let database = harness.stop().await;
    let harness = composed_bare(&site).database(database).boot().await;
    tokio::time::sleep(SETTLE).await;
    execute(
        &harness,
        &format!(
            "INSERT INTO hosting_ftp_user (id, account_id, site_id, domain, login, password_hash, directory, suspended, state, created_at, updated_at) VALUES ('{LOGIN}', '{account}', '{web}', 'alice.example.org', 'games', 'x', '', false, 'active', now(), now())"
        ),
    )
    .await;
    let file = user_file(&site, "games");
    fs::write(&file, "").expect("the file of an older policy");
    let seen = asked(&site, "vsftpd");
    let delete = json!({ "ids": [LOGIN] });
    data(&harness.call(Who::A1, "hosting.ftp.delete", delete).await);
    eventually("the list without the login is written", async || {
        read(&[passwd(&site)]) == [Some(String::new())]
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    assert!(file.exists());
    assert_eq!(asked(&site, "vsftpd"), seen);
    harness.finish().await;
}

#[tokio::test]
async fn a_login_in_service_stays_while_its_user_is_not_compared_and_nothing_is_written() {
    let site = Site::new();
    site.install_vsftpd();
    let harness = composed(&site).boot().await;
    let (_, web) = hosted(&harness, Who::A1, "alice").await;
    login(&harness, Who::A1, &web, "upload").await;
    let deploy = login(&harness, Who::A1, &web, "deploy").await;
    let files = [
        user_file(&site, "hp_deploy"),
        user_file(&site, "hp_upload"),
        passwd(&site),
    ];
    let state = async |harness: &Harness| {
        (
            written(&files),
            count(&site, &["vsftpd "]),
            rows(
                harness,
                "SELECT state || ' ' || updated_at::text FROM hosting_ftp_user ORDER BY login",
            )
            .await,
        )
    };
    let before = state(&harness).await;

    let database = harness.stop().await;
    let seen = asked(&site, "vsftpd");
    let harness = composed(&site).database(database).boot().await;
    asked_again(&site, "vsftpd", seen).await;
    assert_eq!(state(&harness).await, before);

    forget_as_the_restore_does(&harness).await;
    site.silence("getent", true);
    let database = harness.stop().await;
    let seen = asked(&site, "vsftpd");
    let harness = composed(&site).database(database).boot().await;
    asked_again(&site, "vsftpd", seen).await;
    assert_eq!(state(&harness).await, before);
    assert_eq!(listed(&site), ["hp_deploy", "hp_upload"]);

    let edit = json!({ "id": deploy, "directory": "releases" });
    data(&harness.call(Who::A1, "hosting.ftp.edit", edit).await);
    eventually(
        "the changed login leaves the list and the other stays",
        async || listed(&site) == ["hp_upload"],
    )
    .await;
    eventually("the changed login says why", async || {
        rows(&harness, LOGINS).await
            == [
                "hp_deploy error hosting.site.error.user_pending",
                "hp_upload active -",
            ]
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn no_login_is_ever_listed_without_its_own_file() {
    let site = Site::new();
    site.install_vsftpd();
    let harness = composed(&site).boot().await;
    let (_, web) = hosted(&harness, Who::A1, "alice").await;
    let deploy = login(&harness, Who::A1, &web, "deploy").await;
    let upload = login(&harness, Who::A1, &web, "upload").await;
    let file = user_file(&site, "hp_upload");
    fs::remove_file(&file).expect("the file of the login goes");
    let edit = json!({ "id": deploy, "directory": "releases" });
    data(&harness.call(Who::A1, "hosting.ftp.edit", edit).await);
    eventually(
        "the missing file is written with the edited one",
        async || {
            file.exists()
                && fs::read_to_string(user_file(&site, "hp_deploy"))
                    .is_ok_and(|text| text.ends_with("/public/releases\n"))
        },
    )
    .await;
    served(&harness, "hp_deploy").await;
    assert_eq!(listed(&site), ["hp_deploy", "hp_upload"]);

    site.break_check("vsftpd", true);
    let checks = count(&site, &["vsftpd "]);
    let delete = json!({ "ids": [upload] });
    data(&harness.call(Who::A1, "hosting.ftp.delete", delete).await);
    eventually("the shorter list is refused", async || {
        count(&site, &["vsftpd "]) > checks
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(listed(&site), ["hp_deploy", "hp_upload"]);
    assert!(file.exists());
    site.break_check("vsftpd", false);
    eventually("the deleted login goes with its file", async || {
        listed(&site) == ["hp_deploy"] && !file.exists()
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn maps_that_were_written_but_not_built_are_built_at_the_next_start() {
    let site = Site::new();
    let harness = mail(&site, composed(&site)).boot().await;
    let domain = domain_of_a1(&harness, "example.org").await;
    let mut ids = Vec::new();
    for local in ["gone", "kept"] {
        let mailbox = json!({ "domain": domain, "local": local, "password": PASSWORD });
        ids.push(made(&harness, Who::A1, "hosting.mail.mailbox.create", mailbox).await);
    }
    let states = "SELECT state FROM hosting_mailbox";
    eventually("the mailboxes are active", async || {
        rows(&harness, states).await == ["active", "active"]
    })
    .await;
    let mark = site.path("mail/keel-panel-maps.pending");
    assert!(!mark.exists());

    site.break_check("postmap", true);
    let built = count(&site, &["postmap "]);
    let delete = json!({ "ids": [ids[0]] });
    data(
        &harness
            .call(Who::A1, "hosting.mail.mailbox.delete", delete)
            .await,
    );
    eventually("the maps are refused", async || {
        count(&site, &["postmap "]) == built + 1
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    let [_, mailboxes, ..] = mail_files(&site);
    let text = fs::read_to_string(&mailboxes).expect("the map of the mailboxes");
    assert!(!text.contains("gone@example.org") && mark.exists());
    assert_eq!(rows(&harness, states).await, ["active"]);

    let database = harness.stop().await;
    site.break_check("postmap", false);
    let harness = mail_again(&site, composed(&site))
        .database(database)
        .boot()
        .await;
    eventually("the maps are built", async || {
        count(&site, &["postmap "]) == built + 2 && !mark.exists()
    })
    .await;
    tokio::time::sleep(SETTLE).await;

    let touched = || {
        fs::metadata(site.path("mail"))
            .and_then(|root| root.modified())
            .expect("the root of the maps")
    };
    let (before, line) = (touched(), read(&mail_files(&site)[4..]));
    let edit = json!({ "id": ids[1], "password": "another horse battery", "quota": 0 });
    data(
        &harness
            .call(Who::A1, "hosting.mail.mailbox.edit", edit)
            .await,
    );
    eventually("the new password is written", async || {
        read(&mail_files(&site)[4..]) != line
    })
    .await;
    assert_eq!(touched(), before);
    harness.finish().await;
}

#[tokio::test]
async fn the_files_of_the_mail_come_back_once_the_server_has_it_and_answers() {
    let site = Site::new();
    let harness = mail(&site, composed(&site)).boot().await;
    let domain = domain_of_a1(&harness, "example.org").await;
    let mailbox = json!({
        "domain": domain,
        "local": "box",
        "password": PASSWORD,
        "aliases": ["info"],
        "forwards": ["me@example.net"],
    });
    made(&harness, Who::A1, "hosting.mail.mailbox.create", mailbox).await;
    eventually("the mailbox is active", async || {
        rows(&harness, "SELECT state FROM hosting_mailbox").await == ["active"]
    })
    .await;
    let files = mail_files(&site);
    let (before, states) = (read(&files), rows(&harness, MAIL).await);
    assert!(
        before
            .iter()
            .flatten()
            .all(|text| text.contains("example.org"))
    );
    let absent = vec![None; 5];

    let postmaps = count(&site, &["postmap "]);
    let database = harness.stop().await;
    clear(&files);
    site.lack("dovecot-core", true);
    let (seen, quiet) = (asked(&site, "dovecot-core"), count(&site, &SERVICES));
    let again = || mail_again(&site, composed(&site));
    let harness = again().database(database).boot().await;
    asked_again(&site, "dovecot-core", seen).await;
    let seen = asked(&site, "postfix");
    site.silence("dpkg-query", true);
    site.lack("dovecot-core", false);
    asked_again(&site, "postfix", seen).await;
    assert_eq!(read(&files), absent);
    assert_eq!(count(&site, &SERVICES), quiet);
    site.silence("dpkg-query", false);
    eventually("the files of the mail are back", async || {
        read(&files) == before
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(rows(&harness, MAIL).await, states);
    assert_eq!(count(&site, &["postmap "]), postmaps + 1);

    let database = harness.stop().await;
    let seen = asked(&site, "dovecot-core");
    let (inodes, quiet) = (written(&files), count(&site, &SERVICES));
    let harness = again().database(database).boot().await;
    asked_again(&site, "dovecot-core", seen).await;
    assert_eq!(written(&files), inodes);
    assert_eq!(count(&site, &SERVICES), quiet);

    let database = harness.stop().await;
    fs::remove_file(site.path("mail/keel-panel-aliases.db")).expect("a built map goes");
    let harness = again().database(database).boot().await;
    eventually("the maps are built again", async || {
        count(&site, &["postmap "]) == postmaps + 2
    })
    .await;
    assert_eq!(written(&files), inodes);
    assert_eq!(rows(&harness, MAIL).await, states);

    switch(&harness, "off", "hosting.mail").await;
    let database = harness.stop().await;
    clear(&files);
    let seen = asked(&site, "postfix");
    let harness = again().database(database).boot().await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(read(&files), absent);
    assert_eq!(asked(&site, "postfix"), seen);
    switch(&harness, "on", "hosting.mail").await;
    eventually("the files are back when the mail is on again", async || {
        read(&files) == before
    })
    .await;

    for table in ["hosting_mailbox", "hosting_mail_domain"] {
        execute(&harness, &format!("DELETE FROM {table}")).await;
    }
    let database = harness.stop().await;
    let harness = again().database(database).boot().await;
    eventually("nothing is left of the deleted domain", async || {
        read(&files) == vec![Some(String::new()); 5]
    })
    .await;
    let database = harness.stop().await;
    clear(&files);
    let harness = again().database(database).boot().await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(read(&files), absent);
    harness.finish().await;
}
