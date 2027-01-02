use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Duration, Utc};
use keel::sdk::serde_json;
use keel::types::{ErrorCode, Scope, Via};
use keel::{ExitCode, Runtime};
use keel_host::api::{HostExecutor, Origin};
use keel_kernel::dispatcher::{RAW_PREFIX, raw_route};
use keel_system::cron::api::{Outcome, Scheduler};
use keel_testkit::{Builder, Harness, PRINCIPAL_HEADER, Reply, Who, tokio};
use tar::{Archive, EntryType};

use crate::mail::{domain_of_a1, mail};
use crate::remote::execute;
use crate::stops::switch;
use crate::support::{
    FIRST_UID, Site, composed, composed_bare, composed_data, create, data, eventually, rows,
    run_job, seed_user, state_becomes,
};

pub(crate) const DOMAIN: &str = "shop.example.org";
const ADDRESS: &str = "info@shop.example.org";
pub(crate) const DATABASE: &str = "hp_shop_wp";
const CLIENTS: &str = "INSERT INTO hosting_database_server (id, name, kind, via, host, port, login, password_enc, tls, state, cluster, socket, created_at, updated_at) VALUES ('01K5ZCM3RJ5X0V0H2Q9W8E7R6T', 'Clients', 'postgresql', 'network', '127.0.0.1', 1, 'keel', 'sealed', 'off', 'connected', '17/clients', '/run/keel-panel-pg', now(), now()) RETURNING id";
const PASSWORD: &str = "correct horse battery";
const CREATE: &str = "hosting.backup.create";
pub(crate) const SCHEDULED_JOB: &str = "hosting.backup.scheduled";
pub(crate) const DOWNLOAD_ROUTE: &str = "/api/v1/x/hosting_backup/download";
const PAGE_ROUTE: &str = "/api/v1/x/hosting/backup.download";

pub(crate) async fn panel(site: &Site, at: Option<DateTime<Utc>>) -> Harness {
    panel_of(site, composed(site), at).await
}

pub(crate) async fn panel_of(site: &Site, base: Builder, at: Option<DateTime<Utc>>) -> Harness {
    let builder = mail(site, base).section(
        "hosting_backup",
        json!({ "archives_dir": site.path("backups").display().to_string() }),
    );
    match at {
        Some(at) => builder.clock(at),
        None => builder,
    }
    .boot()
    .await
}

pub(crate) async fn created(harness: &Harness, function: &str, params: Value) -> String {
    let reply = harness.call(Who::A1, function, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

pub(crate) async fn state_is(harness: &Harness, table: &str, id: &str, state: &str) {
    let sql = format!("SELECT state FROM {table} WHERE id = '{id}'");
    eventually(&format!("{table} {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

pub(crate) async fn hosted(harness: &Harness, site: &Site) -> (String, PathBuf) {
    let user = create(harness, Who::A1, "shop").await;
    state_becomes(harness, &user, "active").await;
    let id = created(
        harness,
        "hosting.site.create",
        json!({ "user": user, "domain": DOMAIN, "root": "public" }),
    )
    .await;
    state_is(harness, "hosting_site", &id, "active").await;
    let root = site.home("shop").join("public");
    fs::create_dir_all(root.join("css")).expect("the document root");
    fs::write(root.join("index.php"), "<?php echo 'shop';").expect("an index");
    fs::write(root.join("css/site.css"), "body { color: navy }").expect("a stylesheet");
    symlink("index.php", root.join("home.php")).expect("a link");
    (id, root)
}

pub(crate) async fn finished(harness: &Harness, reply: &Reply) -> Value {
    let task = data(reply)["task"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("a task was expected, got {:?}", reply.data()))
        .to_owned();
    let sql = format!(
        "SELECT state || ' ' || coalesce(result_json::text, error_json::text, '') FROM task_job WHERE id = '{task}'"
    );
    let mut seen = String::new();
    eventually(&format!("the task {task} ends"), async || {
        seen = rows(harness, &sql).await.join("");
        seen.starts_with("done ") || seen.starts_with("failed ")
    })
    .await;
    let result = seen
        .strip_prefix("done ")
        .unwrap_or_else(|| panic!("the task {task} failed: {seen}"));
    serde_json::from_str(result).expect("the task result")
}

pub(crate) async fn backed_up(harness: &Harness, site: &str) -> Value {
    let reply = harness
        .call(Who::A1, "hosting.backup.create", json!({ "site": site }))
        .await;
    finished(harness, &reply).await
}

fn entries(archive: &Path) -> BTreeMap<String, (EntryType, Vec<u8>)> {
    let file = fs::File::open(archive).expect("the archive");
    let mut archive = Archive::new(zstd::Decoder::new(file).expect("a zstd stream"));
    archive
        .entries()
        .expect("the entries")
        .map(|entry| {
            let mut entry = entry.expect("an entry");
            let path = entry.path().expect("a path").display().to_string();
            let kind = entry.header().entry_type();
            let mut content = Vec::new();
            if kind == EntryType::Symlink {
                content = entry
                    .link_name_bytes()
                    .map(|link| link.into_owned())
                    .unwrap_or_default();
            } else {
                entry.read_to_end(&mut content).expect("the content");
            }
            (path.trim_end_matches('/').to_owned(), (kind, content))
        })
        .collect()
}

async fn panel_archive(harness: &Harness, site: &Site) -> BTreeMap<String, (EntryType, Vec<u8>)> {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let mut config = harness.database().config();
    config.listen = "127.0.0.1:0".parse().expect("an address");
    config.socket = dir.path().join("run").join("core.sock");
    config.data_dir = dir.path().join("lib");
    let etc = dir.path().join("etc");
    fs::create_dir_all(&etc).expect("the config directory");
    let config_path = etc.join("config.yaml");
    let text = json!({
        "listen": config.listen.to_string(),
        "socket": config.socket.display().to_string(),
        "data_dir": config.data_dir.display().to_string(),
        "database": config.database.expose(),
        "log": { "level": "warn", "format": "text" },
        "host": { "socket": harness.agent_socket().expect("the agent socket").display().to_string() },
        "hosting_database": { "dumps_dir": site.path("dumps").display().to_string() },
        "hosting_mail": {
            "maildirs_dir": site.path("maildirs").display().to_string(),
            "dumps_dir": site.path("dumps").display().to_string(),
        },
    });
    fs::write(&config_path, text.to_string()).expect("the config file is written");
    config.file = config_path.clone();

    let runtime = Runtime::new()
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::stats::MODULE)
        .module(&keel_system::backup::MODULE)
        .product(&keel_panel::MANIFEST);
    runtime
        .enable_product(&config, "panel")
        .await
        .expect("the product is enabled");
    let archive = dir.path().join("panel.tar.zst");
    let args = [
        "keel".to_owned(),
        "--config".to_owned(),
        config_path.display().to_string(),
        "backup".to_owned(),
        "--out".to_owned(),
        archive.display().to_string(),
    ];
    let code = tokio::task::spawn_blocking(move || runtime.run_from(args))
        .await
        .expect("the command finishes");
    assert_eq!(code, ExitCode::SUCCESS);
    entries(&archive)
}

pub(crate) fn archive(site: &Site, id: &str) -> PathBuf {
    site.path("backups")
        .join(format!("keel-panel-{id}.tar.zst"))
}

pub(crate) fn leftovers(site: &Site, root: &str) -> Vec<String> {
    fs::read_dir(site.path(root))
        .expect("the root")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

async fn nudge(harness: &Harness, job: &str) {
    let scheduler = harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the cron module provides the scheduler");
    let waiting = Arc::clone(&scheduler);
    eventually("the cron leader takes the lock", async || {
        waiting.is_leader()
    })
    .await;
    if let Ok(started) = scheduler.run_now(job).await {
        assert_eq!(
            scheduler.wait(started.run).await.expect("the run ends"),
            Outcome::Ok,
            "{job}"
        );
    }
}

#[tokio::test]
async fn a_site_backup_contains_files_databases_and_mail_and_restores() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let database = created(
        &harness,
        "hosting.database.create",
        json!({ "name": DATABASE }),
    )
    .await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let domain = domain_of_a1(&harness, DOMAIN).await;
    state_is(&harness, "hosting_mail_domain", &domain, "active").await;
    let mailbox = created(
        &harness,
        "hosting.mail.mailbox.create",
        json!({ "domain": domain, "local": "info", "password": PASSWORD }),
    )
    .await;
    state_is(&harness, "hosting_mailbox", &mailbox, "active").await;
    let maildir = site.path("maildirs").join(format!("keel-panel-{mailbox}"));
    fs::create_dir_all(maildir.join("Maildir/cur")).expect("a maildir");
    fs::write(
        maildir.join("Maildir/cur/1.eml"),
        "Subject: order 1\n\npaid\n",
    )
    .expect("a message");

    let backup = backed_up(&harness, &site_id).await;
    let id = backup["id"].as_str().expect("the backup id").to_owned();
    assert_eq!(backup["state"], "active", "{backup}");
    assert_eq!(backup["domain"], DOMAIN);
    assert_eq!(backup["databases"], json!([DATABASE]));
    assert_eq!(backup["mailboxes"], json!([ADDRESS]));
    assert_eq!(backup["scheduled"], false);
    assert!(backup.get("file").is_none(), "{backup}");
    let packed = entries(&archive(&site, &id));
    let content = |path: &str| {
        packed
            .get(path)
            .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_else(|| panic!("{path} is not in {:?}", packed.keys()))
    };
    assert_eq!(content("files/index.php"), "<?php echo 'shop';");
    assert_eq!(content("files/css/site.css"), "body { color: navy }");
    assert_eq!(packed["files/home.php"].0, EntryType::Symlink);
    assert_eq!(content("files/home.php"), "index.php");
    assert_eq!(
        content(&format!("databases/{DATABASE}.sql")),
        format!("-- dump of {DATABASE}\n")
    );
    assert_eq!(
        content(&format!("mail/{ADDRESS}/Maildir/cur/1.eml")),
        "Subject: order 1\n\npaid\n"
    );
    let manifest: Value = serde_json::from_str(&content("manifest.json")).expect("a manifest");
    assert_eq!(manifest["domain"], DOMAIN);
    assert_eq!(
        backup["bytes"],
        json!(
            fs::metadata(archive(&site, &id))
                .expect("the archive")
                .len()
        )
    );
    assert!(
        site.calls()
            .iter()
            .any(|call| call.starts_with("mariadb-dump ") && call.ends_with(DATABASE)),
        "{:?}",
        site.calls()
    );
    assert!(
        leftovers(&site, "dumps").is_empty(),
        "{:?}",
        leftovers(&site, "dumps")
    );

    let http = harness.http().await;
    for route in [DOWNLOAD_ROUTE, PAGE_ROUTE] {
        let route = format!("{route}?id={id}");
        let answer = http.get(Who::A1, &route).await;
        assert_eq!(answer.status, 200, "{route} {}", answer.body);
        let disposition = answer.header("content-disposition").unwrap_or_default();
        assert!(
            disposition.contains(&format!("{DOMAIN}-")) && disposition.contains(".tar.zst"),
            "{disposition}"
        );
        let unrelated = http.get(Who::Unrelated, &route).await;
        assert_eq!(unrelated.status, 404, "{route} {}", unrelated.body);
        assert_ne!(
            unrelated.json()["error"]["key"],
            "keel.error.route_not_found"
        );
    }
    let refused = harness
        .call(
            Who::Unrelated,
            "hosting.backup.restore",
            json!({ "id": id }),
        )
        .await;
    assert!(refused.error().is_some(), "{:?}", refused.data());

    fs::write(root.join("index.php"), "<?php echo 'defaced';").expect("a changed index");
    fs::remove_dir_all(root.join("css")).expect("the stylesheets are gone");
    fs::remove_file(root.join("home.php")).expect("the link is gone");
    fs::create_dir(root.join("home.php")).expect("a directory in its place");
    fs::write(root.join("home.php/own.txt"), "kept").expect("a file in it");
    fs::remove_file(maildir.join("Maildir/cur/1.eml")).expect("the message is gone");
    let before = site.calls().len();
    fs::write(
        site.path("mariadb-uses-another"),
        "keel-row\tprocedure\t70\nkeel-row\tevent\t65\nkeel-end\n",
    )
    .expect("what uses another database");
    let reply = harness
        .call(Who::A1, "hosting.backup.restore", json!({ "id": id }))
        .await;
    let restored = finished(&harness, &reply).await;
    let task = json!({ "id": data(&reply)["task"]["id"] });
    let task = harness.call(Who::Admin, "task.get", task).await;
    let log = data(&task)["logTail"].to_string();
    let named = "these use another database and will not run until somebody with rights on both creates them again: procedure p, event e";
    assert!(log.contains(named), "{log}");
    let aside = fs::read_dir(&root)
        .expect("the document root")
        .map(|entry| entry.expect("an entry").file_name())
        .filter_map(|name| name.into_string().ok())
        .find(|name| name.starts_with("home.php.before-restore-"))
        .expect("the directory moved aside");
    assert!(log.contains(&format!("public/{aside}")), "{log}");
    let own = fs::read_to_string(root.join(aside).join("own.txt"));
    assert_eq!(own.expect("what was in it"), "kept");
    assert_eq!(restored["files"], 5, "{restored}");
    assert_eq!(restored["databases"], json!([DATABASE]));
    assert_eq!(restored["mailboxes"], json!([ADDRESS]));
    assert_eq!(
        fs::read_to_string(root.join("index.php")).expect("the index"),
        "<?php echo 'shop';"
    );
    assert_eq!(
        fs::read_to_string(root.join("css/site.css")).expect("the stylesheet"),
        "body { color: navy }"
    );
    assert_eq!(
        fs::read_link(root.join("home.php")).expect("the link"),
        Path::new("index.php")
    );
    assert_eq!(
        fs::read_to_string(maildir.join("Maildir/cur/1.eml")).expect("the message"),
        "Subject: order 1\n\npaid\n"
    );
    let calls = site.calls()[before..].to_vec();
    let import = calls
        .iter()
        .position(|call| {
            call == &format!(
                "mariadb --batch --sandbox --skip-column-names --binary-mode --skip-force --default-character-set=utf8mb4 --comments --local-infile=0 --host=localhost --protocol=socket --user=keel.definer.{DATABASE} {DATABASE}"
            )
        })
        .unwrap_or_else(|| panic!("no import in {calls:?}"));
    assert_eq!(calls[import + 1], format!("-- dump of {DATABASE}"));
    assert!(
        leftovers(&site, "dumps").is_empty(),
        "{:?}",
        leftovers(&site, "dumps")
    );
    harness.finish().await;
}

#[tokio::test]
async fn every_raw_function_answers_the_same_under_the_address_the_page_makes_from_its_name() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let http = harness.http().await;
    let raw: Vec<_> = harness
        .registry()
        .functions()
        .filter(|function| {
            matches!(
                function.def().kind(),
                Kind::Download | Kind::Upload | Kind::Stream
            )
        })
        .collect();
    assert!(
        raw.iter()
            .any(|function| function.name() == "hosting.backup.download")
    );
    for function in raw {
        let (word, rest) = function.name().split_once('.').expect("a dotted name");
        let page = format!("{RAW_PREFIX}/{word}/{rest}");
        let guest = http.get(Who::Guest, &page).await;
        assert_eq!(guest.status, 401, "{page} {}", guest.body);
        let mut answers = Vec::new();
        for route in [raw_route(function), page] {
            let headers = [
                (PRINCIPAL_HEADER, Who::Admin.login()),
                ("content-type", "application/json"),
                ("x-keel-request-id", "req-address"),
            ];
            let answer = http.request("POST", &route, &headers, Some("{}")).await;
            assert!(
                !answer.body.contains("keel.error.route_not_found"),
                "{route} {}",
                answer.body
            );
            answers.push((answer.status, answer.body));
        }
        assert_eq!(answers[0], answers[1], "{}", function.name());
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn the_agent_takes_an_archive_back_from_the_transfer_root_and_says_whose_it_is() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let backup = backed_up(&harness, &site_id).await;
    let id = backup["id"].as_str().expect("the backup id").to_owned();
    let local = archive(&site, &id);
    let name = local
        .file_name()
        .expect("a name")
        .to_string_lossy()
        .into_owned();

    let executor = harness
        .registry()
        .services()
        .get::<dyn HostExecutor>()
        .expect("the host module provides the executor");
    let host = executor.on(Origin::installation("panel", "an-archive-from-outside"));
    let vouched: Value = host
        .op("hosting.backup.vouch", &json!({ "archive": name }))
        .await
        .expect("the agent vouches for its archive");
    assert_eq!(vouched["bytes"], backup["bytes"]);

    let returned = site.path("transfer").join(&name);
    fs::rename(&local, &returned).expect("the archive leaves the server and comes back");
    let sealed = local.with_file_name(format!(".{name}.sha256"));
    fs::remove_file(sealed).expect("the digest beside it is gone");
    fs::write(root.join("index.php"), "defaced").expect("a changed index");
    let index = || fs::read_to_string(root.join("index.php")).expect("the index");
    let mut asked = json!({
        "archive": name,
        "domain": DOMAIN,
        "home": "keel-panel-shop",
        "root": "public",
        "outside": { "digest": vouched["tag"], "tag": vouched["tag"] },
    });
    let refused = host
        .long_op::<_, Value>("hosting.backup.unpack", &asked)
        .await
        .expect_err("an archive of another digest is refused");
    assert_eq!(refused.key(), "host.error.policy");
    assert_eq!(index(), "defaced");

    asked["outside"]["digest"] = vouched["digest"].clone();
    for (tag, foreign) in [("tag", Value::Null), ("digest", json!(true))] {
        asked["outside"]["tag"] = vouched[tag].clone();
        fs::write(root.join("index.php"), "defaced").expect("a changed index");
        let unpacked: Value = host
            .long_op("hosting.backup.unpack", &asked)
            .await
            .expect("the agent unpacks the archive it is given the digest of");
        assert_eq!(unpacked["files"], 5, "{unpacked}");
        assert_eq!(unpacked["foreign"], foreign, "{unpacked}");
        assert_eq!(index(), "<?php echo 'shop';");
    }
    assert!(leftovers(&site, "backups").is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_read_only_token_cannot_back_up_a_site() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (id, _) = hosted(&harness, &site).await;
    let mut reader = harness.principal(Who::A1).clone();
    reader.scope = Scope::ReadOnly;

    let reply = harness
        .call_as_principal(&reader, CREATE, json!({ "site": id }))
        .await;
    assert_eq!(reply.status(), 403, "{reply:?}");
    let error = reply.error().expect("a refusal");
    assert_eq!(
        (error.code, error.key.as_str()),
        (ErrorCode::Forbidden, "keel.error.token_read_only")
    );
    assert_eq!(error.params["function"], json!(CREATE));
    let started = format!(
        "SELECT (SELECT count(*) FROM hosting_backup) || ' ' || (SELECT count(*) FROM task_job WHERE function = '{CREATE}')"
    );
    assert_eq!(rows(&harness, &started).await, ["0 0"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_over_the_page_of_a_new_site_replaces_it_only_with_an_index_of_the_archive() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let index = root.join("index.html");
    let page = fs::read_to_string(&index).expect("the page of the new site");
    assert!(page.contains(DOMAIN), "{page}");

    for own in [None, Some("<p>shop</p>")] {
        match own {
            None => fs::remove_file(&index).expect("the customer removes the page"),
            Some(text) => fs::write(&index, text).expect("an index of the customer"),
        }
        let backup = backed_up(&harness, &site_id).await;
        fs::remove_dir_all(&root).expect("the root goes");
        fs::create_dir(&root).expect("the root of a new site");
        fs::write(&index, &page).expect("the page alone");
        let reply = harness
            .call(
                Who::A1,
                "hosting.backup.restore",
                json!({ "id": backup["id"] }),
            )
            .await;
        finished(&harness, &reply).await;
        assert_eq!(
            fs::read_to_string(&index).expect("the index"),
            own.unwrap_or(&page)
        );
        assert_eq!(
            fs::read_to_string(root.join("index.php")).expect("the restored index"),
            "<?php echo 'shop';"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_brings_back_the_files_of_a_published_site_and_not_the_address_it_had() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let mut module = harness.principal(Who::A1).clone();
    module.via = Via::Internal;
    let published = harness
        .call_as_principal(
            &module,
            "hosting.site.publish",
            json!({
                "account": harness.fixtures().accounts.a1,
                "domain": DOMAIN,
                "target": "http://127.0.0.1:3000",
                "origin": "containers:shop",
            }),
        )
        .await;
    let id = data(&published)["id"].as_str().expect("an id").to_owned();
    state_is(&harness, "hosting_site", &id, "active").await;
    let note = site.home("shop").join(DOMAIN).join("note.txt");
    fs::write(&note, "kept").expect("a file of the customer");
    let backup = backed_up(&harness, &id).await;

    fs::remove_file(&note).expect("the customer removes the file");
    let moved = harness
        .call_as_principal(
            &module,
            "hosting.site.retarget",
            json!({ "id": id, "origin": "containers:shop", "target": "http://127.0.0.1:4000" }),
        )
        .await;
    data(&moved);
    state_is(&harness, "hosting_site", &id, "active").await;
    let restored = harness
        .call(
            Who::A1,
            "hosting.backup.restore",
            json!({ "id": backup["id"] }),
        )
        .await;
    finished(&harness, &restored).await;
    assert_eq!(
        fs::read_to_string(&note).expect("the restored file"),
        "kept"
    );
    assert_eq!(
        rows(&harness, "SELECT target FROM hosting_site").await,
        ["http://127.0.0.1:4000"]
    );
    let vhost = fs::read_to_string(site.vhost(DOMAIN)).expect("the server block");
    assert!(
        vhost.contains("proxy_pass http://127.0.0.1:4000;"),
        "{vhost}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_backup_deleted_while_the_host_dumps_ends_without_an_archive() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let database = created(
        &harness,
        "hosting.database.create",
        json!({ "name": DATABASE }),
    )
    .await;
    state_is(&harness, "hosting_database", &database, "active").await;

    site.hold("mariadb-dump");
    let reply = harness
        .call(Who::A1, "hosting.backup.create", json!({ "site": site_id }))
        .await;
    eventually("the host dumps the database", async || {
        site.held("mariadb-dump")
    })
    .await;
    let pending = "SELECT id FROM hosting_backup WHERE state = 'pending'";
    let ids = rows(&harness, pending).await;
    assert_eq!(ids.len(), 1, "{ids:?}");
    let (deleted, ()) = tokio::join!(
        harness.call(Who::A1, "hosting.backup.delete", json!({ "ids": ids })),
        async {
            eventually("the row goes while the host works", async || {
                rows(&harness, pending).await.is_empty()
            })
            .await;
            site.release("mariadb-dump");
        }
    );
    assert_eq!(data(&deleted)["deleted"], 1);

    let task = data(&reply)["task"]["id"].as_str().expect("a task");
    let ended = format!("SELECT coalesce(error_json::text, '') FROM task_job WHERE id = '{task}'");
    eventually("the task says that its backup was deleted", async || {
        rows(&harness, &ended)
            .await
            .iter()
            .any(|error| error.contains("hosting.backup.error.dropped"))
    })
    .await;
    for root in ["backups", "dumps"] {
        assert!(leftovers(&site, root).is_empty(), "{root}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_passes_over_a_database_deleted_while_the_host_imports_another() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let later = "hp_shop_zz";
    for name in [DATABASE, later] {
        let database = created(&harness, "hosting.database.create", json!({ "name": name })).await;
        state_is(&harness, "hosting_database", &database, "active").await;
    }
    let backup = backed_up(&harness, &site_id).await;
    assert_eq!(backup["databases"], json!([DATABASE, later]));

    site.hold("mariadb");
    let reply = harness
        .call(
            Who::A1,
            "hosting.backup.restore",
            json!({ "id": backup["id"] }),
        )
        .await;
    eventually("the host imports the first database", async || {
        site.held("mariadb")
    })
    .await;
    execute(
        &harness,
        &format!("DELETE FROM hosting_database WHERE name = '{later}'"),
    )
    .await;
    site.release("mariadb");
    let restored = finished(&harness, &reply).await;
    assert_eq!(restored["databases"], json!([DATABASE]), "{restored}");
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_names_the_databases_of_the_backup_the_user_has_no_working_one_of() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, _) = hosted(&harness, &site).await;
    for name in [DATABASE, "hp_shop_failed", "hp_shop_gone"] {
        let database = created(&harness, "hosting.database.create", json!({ "name": name })).await;
        state_is(&harness, "hosting_database", &database, "active").await;
    }
    let backup = backed_up(&harness, &site_id).await;
    let pick = json!({ "id": backup["id"] });
    let asked = async || {
        let reply = harness
            .call(Who::A1, "hosting.backup.preview", pick.clone())
            .await;
        data(&reply).clone()
    };
    let whole = asked().await;
    assert_eq!(whole.get("banner"), None, "{whole}");
    for change in [
        "UPDATE hosting_database SET state = 'error' WHERE name = 'hp_shop_failed'",
        "DELETE FROM hosting_database WHERE name = 'hp_shop_gone'",
    ] {
        execute(&harness, change).await;
    }
    let awaited = "INSERT INTO hosting_backup_rebuild (id, account_id, user_id, site_id, name, state, created_at, updated_at) SELECT id, account_id, user_id, id, domain, 'failed', now(), now() FROM hosting_site";
    execute(&harness, awaited).await;

    let warned = asked().await;
    assert_eq!(warned["banner_status"], "warning", "{warned}");
    let banner = warned["banner"].as_str().expect("a banner");
    let words: Vec<&str> = banner
        .split(|symbol: char| !symbol.is_ascii_alphanumeric() && symbol != '_')
        .collect();

    let reply = harness
        .call(Who::A1, "hosting.backup.restore", pick.clone())
        .await;
    let restored = finished(&harness, &reply).await;
    assert_eq!(restored["databases"], json!([DATABASE]), "{restored}");
    let returned = "SELECT state || ' ' || databases::text FROM hosting_backup_rebuild";
    assert_eq!(
        rows(&harness, returned).await,
        [format!("partial [\"{DATABASE}\"]")]
    );
    let task = json!({ "id": data(&reply)["task"]["id"] });
    let task = harness.call(Who::A1, "task.get", task).await;
    let log = data(&task)["logTail"].to_string();
    for (name, is_named) in [
        (DATABASE, false),
        ("hp_shop_failed", true),
        ("hp_shop_gone", true),
    ] {
        let line = format!("skipped the database {name}: ");
        assert_eq!(log.contains(&line), is_named, "{name}: {log}");
        assert_eq!(words.contains(&name), is_named, "{name}: {banner}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_names_the_mailboxes_of_the_backup_the_panel_has_no_more() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let domain = domain_of_a1(&harness, DOMAIN).await;
    state_is(&harness, "hosting_mail_domain", &domain, "active").await;
    for local in ["info", "orders"] {
        let asked = json!({ "domain": domain, "local": local, "password": PASSWORD });
        let mailbox = created(&harness, "hosting.mail.mailbox.create", asked).await;
        state_is(&harness, "hosting_mailbox", &mailbox, "active").await;
        let maildir = site.path("maildirs").join(format!("keel-panel-{mailbox}"));
        fs::create_dir_all(maildir.join("Maildir/cur")).expect("a maildir");
    }
    let orders = format!("orders@{DOMAIN}");
    let backup = backed_up(&harness, &site_id).await;
    assert_eq!(backup["mailboxes"], json!([ADDRESS, orders]), "{backup}");
    let pick = json!({ "id": backup["id"] });
    let gone = format!("DELETE FROM hosting_mailbox WHERE address = '{orders}'");
    execute(&harness, &gone).await;

    let preview = harness
        .call(Who::A1, "hosting.backup.preview", pick.clone())
        .await;
    let banner = data(&preview)["banner"].as_str().expect("a banner");
    assert!(
        banner.contains(&orders) && !banner.contains(ADDRESS),
        "{banner}"
    );

    let reply = harness
        .call(Who::A1, "hosting.backup.restore", pick.clone())
        .await;
    let restored = finished(&harness, &reply).await;
    assert_eq!(restored["mailboxes"], json!([ADDRESS]), "{restored}");
    let task = json!({ "id": data(&reply)["task"]["id"] });
    let task = harness.call(Who::A1, "task.get", task).await;
    let log = data(&task)["logTail"].to_string();
    for (address, is_named) in [(ADDRESS, false), (orders.as_str(), true)] {
        let line = format!("skipped the mailbox {address}: ");
        assert_eq!(log.contains(&line), is_named, "{address}: {log}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_leaves_the_document_root_of_a_site_of_another_account_in_place() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let blog = root.join("blog");
    symlink("elsewhere", &blog).expect("a link");
    let backup = backed_up(&harness, &site_id).await;
    fs::remove_file(&blog).expect("the link goes");
    let user = rows(&harness, "SELECT id FROM hosting_user")
        .await
        .remove(0);
    let asked = json!({ "user": user, "domain": "blog.example.org", "root": "public/blog" });
    let other = created(&harness, "hosting.site.create", asked).await;
    state_is(&harness, "hosting_site", &other, "active").await;
    let team = create(&harness, Who::A2, "team").await;
    state_becomes(&harness, &team, "active").await;

    let a2 = harness.fixtures().accounts.a2;
    let of_another_account =
        format!("UPDATE hosting_site SET account_id = '{a2}' WHERE id = '{other}'");
    let in_a_home_below = format!(
        "WITH moved AS (UPDATE hosting_user SET home = (SELECT home FROM hosting_user WHERE id = '{user}') || '/public' WHERE id = '{team}') UPDATE hosting_site SET user_id = '{team}', root = 'blog' WHERE id = '{other}'"
    );
    for change in [of_another_account, in_a_home_below] {
        execute(&harness, &change).await;
        let pick = json!({ "id": backup["id"] });
        let reply = harness.call(Who::A1, "hosting.backup.restore", pick).await;
        let task = data(&reply)["task"]["id"].as_str().expect("a task");
        let ended = format!(
            "SELECT state || ' ' || coalesce(error_json::text, '') FROM task_job WHERE id = '{task}'"
        );
        eventually("the restore stops and names the directory", async || {
            let seen = rows(&harness, &ended).await.join("");
            seen.starts_with("failed ") && seen.contains("public/blog: ")
        })
        .await;
        assert!(blog.join("index.html").is_file(), "{change}");
        let names = fs::read_dir(&root).expect("the root");
        let aside = names
            .map(|entry| entry.expect("an entry").file_name())
            .filter(|name| name.to_string_lossy().contains(".before-restore-"))
            .count();
        assert_eq!(aside, 0, "{change}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_backup_cut_by_a_restart_becomes_an_error_that_can_be_deleted() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let cut = backed_up(&harness, &site_id).await;
    let kept = backed_up(&harness, &site_id).await;
    execute(
        &harness,
        &format!(
            "UPDATE hosting_backup SET state = 'pending' WHERE id = '{}'",
            cut["id"].as_str().expect("an id")
        ),
    )
    .await;
    let run = Id::generate();
    let own = [
        format!("keel-panel-{run}-0.sql"),
        format!("keel-panel-{run}-pg1.dump"),
    ];
    let foreign = format!("keel-panel-{run}.sql");
    for name in own.iter().chain([&foreign]) {
        fs::write(site.path("dumps").join(name), "-- half").expect("a dump left behind");
    }
    let upload = format!("keel-panel-upload-{run}");
    for name in [&format!("keel-panel-{run}.tar.zst"), &upload] {
        fs::write(site.path("transfer").join(name), "half").expect("a file left behind");
    }
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    eventually("only the files of cut backups are removed", async || {
        leftovers(&site, "dumps") == [foreign.clone()]
            && leftovers(&site, "transfer") == [upload.clone()]
    })
    .await;
    let stored = "SELECT state || ' ' || coalesce(error, '-') FROM hosting_backup ORDER BY 1 DESC";
    assert_eq!(
        rows(&harness, stored).await,
        ["error hosting.backup.error.interrupted", "active -"]
    );
    let deleted = harness
        .call(
            Who::A1,
            "hosting.backup.delete",
            json!({ "ids": [cut["id"]] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], 1);
    assert_eq!(
        rows(&harness, "SELECT id FROM hosting_backup").await,
        [kept["id"].as_str().expect("an id")]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_outcome_the_database_refused_once_is_written_by_a_second_attempt() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, _) = hosted(&harness, &site).await;
    for sql in [
        "CREATE SEQUENCE refused_once",
        "CREATE FUNCTION refuse_once() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF nextval('refused_once') = 1 THEN RAISE EXCEPTION 'not now'; END IF; RETURN NEW; END $$",
        "CREATE TRIGGER refuse_once BEFORE UPDATE ON hosting_backup FOR EACH ROW EXECUTE FUNCTION refuse_once()",
    ] {
        execute(&harness, sql).await;
    }
    let backup = backed_up(&harness, &site_id).await;
    assert_eq!(backup["state"], "active", "{backup}");
    let id = backup["id"].as_str().expect("an id");
    assert!(archive(&site, id).exists());
    assert_eq!(
        rows(&harness, "SELECT last_value::text FROM refused_once").await,
        ["2"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_hourly_job_settles_a_backup_whose_task_is_over_and_not_one_being_made() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let database = created(
        &harness,
        "hosting.database.create",
        json!({ "name": DATABASE }),
    )
    .await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let left = backed_up(&harness, &site_id).await;
    execute(
        &harness,
        &format!(
            "UPDATE hosting_backup SET state = 'pending' WHERE id = '{}'",
            left["id"].as_str().expect("an id")
        ),
    )
    .await;

    site.hold("mariadb-dump");
    let reply = harness
        .call(Who::A1, CREATE, json!({ "site": site_id }))
        .await;
    eventually("the host dumps the database", async || {
        site.held("mariadb-dump")
    })
    .await;
    run_job(&harness, SCHEDULED_JOB).await;
    let cut = "error hosting.backup.error.interrupted";
    let stored = "SELECT state || ' ' || coalesce(error, '-') FROM hosting_backup ORDER BY id";
    assert_eq!(rows(&harness, stored).await, [cut, "pending -"]);
    site.release("mariadb-dump");
    finished(&harness, &reply).await;
    assert_eq!(rows(&harness, stored).await, [cut, "active -"]);
    harness.finish().await;
}

#[tokio::test]
async fn retention_keeps_the_newest_archives() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let schedule = harness
        .call(
            Who::A1,
            "hosting.backup.schedule.create",
            json!({ "site": site_id, "schedule": "0 3 * * *", "keep": 2 }),
        )
        .await;
    assert_eq!(data(&schedule)["keep"], 2);

    let mut taken = Vec::new();
    for _ in 0..3 {
        let backup = backed_up(&harness, &site_id).await;
        taken.push(backup["id"].as_str().expect("an id").to_owned());
        harness.clock().advance(Duration::minutes(1));
    }
    let kept = rows(
        &harness,
        "SELECT id FROM hosting_backup ORDER BY created_at, id",
    )
    .await;
    assert_eq!(kept, taken[1..]);
    assert!(!archive(&site, &taken[0]).exists());
    data(
        &harness
            .call(
                Who::A1,
                "hosting.backup.schedule.edit",
                json!({ "id": data(&schedule)["id"], "schedule": "0 3 * * *", "keep": 1 }),
            )
            .await,
    );
    run_job(&harness, SCHEDULED_JOB).await;
    for id in &taken[1..] {
        assert!(archive(&site, id).exists(), "{id}");
    }
    let listed = harness
        .call(Who::A1, "hosting.backup.list", json!({}))
        .await;
    assert_eq!(data(&listed)["total"], 2, "{:?}", listed.data());

    let deleted = harness
        .call(
            Who::A1,
            "hosting.backup.delete",
            json!({ "ids": [taken[2]] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], 1);
    eventually("the deleted archive leaves the backups root", async || {
        !archive(&site, &taken[2]).exists()
    })
    .await;

    let removed = harness
        .call(Who::A1, "hosting.site.delete", json!({ "ids": [site_id] }))
        .await;
    data(&removed);
    eventually(
        "the archives of a deleted site leave the backups root with their digests",
        async || leftovers(&site, "backups").is_empty(),
    )
    .await;
    assert!(
        rows(
            &harness,
            "SELECT id FROM hosting_backup UNION ALL SELECT id FROM hosting_backup_schedule"
        )
        .await
        .is_empty()
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_site_without_its_directory_makes_no_backup_and_keeps_the_one_it_has() {
    let site = Site::new();
    let harness = panel(&site, None).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let schedule = json!({ "site": site_id, "schedule": "0 3 * * *", "keep": 1 });
    created(&harness, "hosting.backup.schedule.create", schedule).await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let kept = backed_up(&harness, &site_id).await;
    let kept = kept["id"].as_str().expect("the backup id").to_owned();
    let held = fs::read(archive(&site, &kept)).expect("the archive");

    fs::remove_dir_all(&root).expect("the directory of the site is lost");
    harness.clock().advance(Duration::minutes(1));
    let reply = harness
        .call(Who::A1, CREATE, json!({ "site": site_id }))
        .await;
    data(&reply);
    let states =
        "SELECT state || ' ' || coalesce(error, '-') FROM hosting_backup ORDER BY created_at, id";
    eventually("the backup of nothing is refused", async || {
        rows(&harness, states).await == ["active -", "error hosting.backup.error.no_root"]
    })
    .await;
    assert_eq!(
        fs::read(archive(&site, &kept)).expect("the archive stays"),
        held
    );
    assert_eq!(leftovers(&site, "backups").len(), 2);
    eventually("the dump of the refused backup goes", async || {
        leftovers(&site, "dumps").is_empty()
    })
    .await;
    for who in [Who::Admin, Who::A1] {
        let listed = harness.call(who, "hosting.backup.list", json!({})).await;
        let reasons: Vec<&Value> = data(&listed)["data"]
            .as_array()
            .expect("the backups")
            .iter()
            .map(|row| &row["reason"])
            .collect();
        assert!(
            reasons.contains(&&json!(
                "The directory of the site is not on the server, so no backup was made. Restore the site from an earlier backup or create the directory"
            )),
            "{who:?}: {reasons:?}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_due_schedule_is_backed_up_by_the_cron_job_and_moves_to_its_next_run() {
    let site = Site::new();
    let start: DateTime<Utc> = "2026-09-26T02:30:00Z".parse().expect("an instant");
    let harness = panel(&site, Some(start)).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let refused = harness
        .call(
            Who::A1,
            "hosting.backup.schedule.create",
            json!({ "site": site_id, "schedule": "every night" }),
        )
        .await;
    let error = refused.error().expect("an unparsable schedule is refused");
    assert!(
        error.fields.iter().any(|field| field.path == "schedule"
            && field.key.as_deref() == Some("hosting.backup.schedule.error.expression")),
        "{error:?}"
    );
    let schedule = created(
        &harness,
        "hosting.backup.schedule.create",
        json!({ "site": site_id, "schedule": "0 3 * * *" }),
    )
    .await;
    let next = format!(
        "SELECT to_char(next_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS') || ' ' || keep FROM hosting_backup_schedule WHERE id = '{schedule}'"
    );
    assert_eq!(rows(&harness, &next).await, ["2026-09-26T03:00:00 7"]);

    nudge(&harness, SCHEDULED_JOB).await;
    assert!(
        rows(&harness, "SELECT id FROM hosting_backup")
            .await
            .is_empty()
    );

    harness
        .clock()
        .set("2026-09-26T03:00:00Z".parse().expect("an instant"));
    nudge(&harness, SCHEDULED_JOB).await;
    eventually("the scheduled backup is taken", async || {
        rows(&harness, "SELECT state FROM hosting_backup WHERE scheduled").await == ["active"]
    })
    .await;
    assert_eq!(rows(&harness, &next).await, ["2026-09-27T03:00:00 7"]);
    harness.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_backup_taken_without_the_service_started_carries_the_database_dumps_and_the_maildirs()
 {
    let site = Site::new();
    let harness = mail(&site, composed(&site))
        .section(
            "hosting_database",
            json!({ "dumps_dir": site.path("dumps").display().to_string() }),
        )
        .boot()
        .await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let database = created(
        &harness,
        "hosting.database.create",
        json!({ "name": DATABASE }),
    )
    .await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let domain = domain_of_a1(&harness, DOMAIN).await;
    state_is(&harness, "hosting_mail_domain", &domain, "active").await;
    let mailbox = created(
        &harness,
        "hosting.mail.mailbox.create",
        json!({ "domain": domain, "local": "info", "password": PASSWORD }),
    )
    .await;
    state_is(&harness, "hosting_mailbox", &mailbox, "active").await;

    let packed = panel_archive(&harness, &site).await;
    let content = |path: &str| {
        packed
            .get(path)
            .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_else(|| panic!("{path} is not in {:?}", packed.keys()))
    };
    assert_eq!(
        content(&format!("sources/hosting_database.dumps/{DATABASE}.sql")),
        format!("-- dump of {DATABASE}\n")
    );
    assert_eq!(
        content("sources/hosting_mail.maildirs/maildirs.tar"),
        "the maildirs of the test\n"
    );
    harness.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_backup_taken_while_the_databases_are_off_names_them_and_carries_the_rest() {
    let site = Site::new();
    let harness = mail(&site, composed_data(&site)).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    switch(&harness, "off", "hosting.database").await;

    let packed = panel_archive(&harness, &site).await;
    let (_, list) = packed
        .get("sources/hosting_database.undumped/databases.json")
        .unwrap_or_else(|| panic!("no list of databases in {:?}", packed.keys()));
    let list: Value = serde_json::from_slice(list).expect("a list of databases");
    assert_eq!(
        list,
        json!({ "reason": "turned_off", "databases": [{ "id": database, "name": DATABASE }] })
    );
    assert!(!packed.contains_key(&format!("sources/hosting_database.dumps/{DATABASE}.sql")));
    assert!(packed.contains_key("db/hosting_database.copy"));
    let calls = site.calls();
    let dumped = |call: &String| call.starts_with("mariadb-dump");
    assert!(!calls.iter().any(dumped), "{calls:?}");
    harness.finish().await;
}

#[tokio::test]
async fn under_bare_names_a_bare_home_and_an_old_prefixed_home_are_packed_and_restored() {
    let site = Site::new();
    let harness = mail(&site, composed_bare(&site))
        .section(
            "hosting_backup",
            json!({ "archives_dir": site.path("backups").display().to_string() }),
        )
        .boot()
        .await;
    let a1 = harness.fixtures().accounts.a1;
    for (name, uid, home, domain) in [
        ("shop", FIRST_UID, "shop", "bare.example.org"),
        ("hp_old", FIRST_UID + 1, "keel-panel-old", "old.example.org"),
    ] {
        let user = seed_user(&harness, &site, a1, name, uid, home).await;
        let id = created(
            &harness,
            "hosting.site.create",
            json!({ "user": user, "domain": domain, "root": "public" }),
        )
        .await;
        state_is(&harness, "hosting_site", &id, "active").await;
        let root = site.bare_home(home).join("public");
        fs::create_dir_all(&root).expect("the document root");
        fs::write(root.join("index.php"), name).expect("an index");

        let backup = backed_up(&harness, &id).await;
        assert_eq!(backup["state"], "active", "{name}: {backup}");
        let backup = backup["id"].as_str().expect("the backup id").to_owned();
        let packed = entries(&archive(&site, &backup));
        assert_eq!(packed["files/index.php"].1, name.as_bytes(), "{name}");
        fs::write(root.join("index.php"), "defaced").expect("a changed index");
        let reply = harness
            .call(Who::A1, "hosting.backup.restore", json!({ "id": backup }))
            .await;
        let restored = finished(&harness, &reply).await;
        assert_eq!(restored["files"], 2, "{name}: {restored}");
        assert_eq!(
            fs::read_to_string(root.join("index.php")).expect("the index"),
            name
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn while_the_databases_are_off_only_sites_without_databases_here_are_backed_up() {
    let site = Site::new();
    let start: DateTime<Utc> = "2026-09-26T02:30:00Z".parse().expect("an instant");
    let harness = panel_of(&site, composed_data(&site), Some(start)).await;
    let (held, _) = hosted(&harness, &site).await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let taken = backed_up(&harness, &held).await;
    let user = create(&harness, Who::A1, "plain").await;
    state_becomes(&harness, &user, "active").await;
    let free = json!({ "user": user, "domain": "plain.example.org" });
    let free = created(&harness, "hosting.site.create", free).await;
    state_is(&harness, "hosting_site", &free, "active").await;
    for id in [&held, &free] {
        let nightly = json!({ "site": id, "schedule": "0 3 * * *" });
        created(&harness, "hosting.backup.schedule.create", nightly).await;
    }

    switch(&harness, "off", "hosting.database").await;
    harness
        .clock()
        .set("2026-09-26T03:00:00Z".parse().expect("an instant"));
    nudge(&harness, SCHEDULED_JOB).await;
    let scheduled = "SELECT site_id || ' ' || state FROM hosting_backup WHERE scheduled";
    eventually("the site without databases is backed up", async || {
        rows(&harness, scheduled).await == [format!("{free} active")]
    })
    .await;
    let off = "hosting.backup.error.databases_off";
    let manual = harness
        .call(Who::A1, "hosting.backup.create", json!({ "site": held }))
        .await;
    let error = manual.error().expect("a backup without its databases");
    assert_eq!(error.key, off);
    assert_eq!(error.params["databases"], json!(DATABASE));
    let clients = rows(&harness, CLIENTS).await.concat();
    let shop = format!(
        "INSERT INTO hosting_database (id, account_id, user_id, server_id, name, owner_role, state, created_at, updated_at) SELECT 'shop', account_id, id, '{clients}', 'shop', 'shop_owner', 'active', now(), now() FROM hosting_user WHERE id = '{user}' RETURNING id"
    );
    rows(&harness, &shop).await;
    let manual = harness
        .call(Who::A1, "hosting.backup.create", json!({ "site": free }))
        .await;
    let error = manual.error().expect("a backup without its PostgreSQL");
    assert_eq!(error.key, off);
    assert_eq!(error.params["databases"], "shop");
    let restore = harness
        .call(
            Who::A1,
            "hosting.backup.restore",
            json!({ "id": taken["id"] }),
        )
        .await;
    let task = data(&restore)["task"]["id"].as_str().expect("a task");
    let ended = format!(
        "SELECT state || ' ' || coalesce(error_json::text, '') FROM task_job WHERE id = '{task}'"
    );
    eventually("the restore is refused", async || {
        let seen = rows(&harness, &ended).await.join("");
        seen.starts_with("failed ") && seen.contains(off)
    })
    .await;

    switch(&harness, "on", "hosting.database").await;
    assert_eq!(backed_up(&harness, &held).await["state"], "active");
    harness.finish().await;
}
