use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{ErrorCode, TaskState};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Who, tokio};

use crate::remote::execute;
use crate::support::{
    OLDER_PHP, PATIENCE, PHP, Site, composed, create, data, eventually, panel, rows, run_job,
    state_becomes,
};

const NO_SOURCES: &str =
    "    location ~* \\.(php[0-9]*|phtml|pht|phps|phar)$ {\n        return 404;\n    }\n";
const CREATE: &str = "hosting.site.create";
const EDIT: &str = "hosting.site.edit";
const POLL_JOB: &str = "notify.problems.poll";
pub(crate) const OUTDATED: &str = "SELECT params_json->>'domain' || ' ' || severity || ' ' || coalesce(account_id, '-') || ' ' || (params_json->>'error') FROM notify_problem WHERE cleared_at IS NULL AND key = 'hosting.site.outdated' ORDER BY 1";
const LINKS: &str = "SELECT key || ' ' || severity || ' ' || coalesce(account_id, '-') || ' ' || (params_json->>'domain') || ' ' || (params_json->>'path') || ' ' || (params_json->>'user') FROM notify_problem WHERE cleared_at IS NULL AND source = 'hosting.site.link' ORDER BY 1";
const ROOT_REFUSED: &str = "hosting.site.error.root";
const UNPREPARED: &str = "hosting.site.error.unprepared";
const USER_TOOLS: [&str; 6] = [
    "useradd ",
    "userdel ",
    "usermod ",
    "groupadd ",
    "groupdel ",
    "keel ",
];

async fn user(harness: &Harness, who: Who, name: &str) -> String {
    let id = create(harness, who, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

async fn site_of(harness: &Harness, who: Who, params: Value) -> String {
    let reply = harness.call(who, CREATE, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn served(harness: &Harness, id: &str, state: &str) {
    let sql = format!("SELECT state FROM hosting_site WHERE id = '{id}'");

    eventually(&format!("the site {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

fn effects(site: &Site) -> Vec<String> {
    site.calls()
        .into_iter()
        .filter(|call| !USER_TOOLS.iter().any(|tool| call.starts_with(tool)))
        .collect()
}

fn worked(site: &Site) -> Vec<String> {
    let home = format!("{}/", site.home("alice").display());
    site.calls()
        .into_iter()
        .filter(|call| call.starts_with("keel agent-exec --uid "))
        .map(|call| {
            let (head, path) = call.rsplit_once(' ').expect("an operand");
            let op = head.rsplit(' ').next().expect("an operation");
            format!(
                "{op} {}",
                path.strip_prefix(&home).expect("a path in the home")
            )
        })
        .collect()
}

async fn marked(harness: &Harness, id: &str) -> Vec<String> {
    let sql = format!("SELECT state || ' ' || error FROM hosting_site WHERE id = '{id}'");
    rows(harness, &sql).await
}

async fn edited(harness: &Harness, params: Value) {
    let id = params["id"].as_str().expect("an id").to_owned();
    let reply = harness.call(Who::A1, EDIT, params).await;
    assert_eq!(data(&reply)["state"], json!("pending"));
    served(harness, &id, "active").await;
}

pub(crate) async fn problems_become(harness: &Harness, sql: &str, expected: &[String]) {
    eventually(&format!("the open problems {expected:?}"), async || {
        run_job(harness, POLL_JOB).await;
        rows(harness, sql).await == expected
    })
    .await;
}

fn leads_to_usr(site: &Site, user: &str, domain: &str) -> (PathBuf, String) {
    let root = site.home(user).join(domain);
    fs::remove_dir_all(&root).expect("the root goes");
    symlink("/usr", &root).expect("a link to a directory of root");
    let named = format!(
        "hosting.site.link_foreign critical - {domain} {} hp_{user}",
        root.display()
    );
    (root, named)
}

fn read(path: &std::path::Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[tokio::test]
async fn a_site_renders_its_server_block_and_pool_after_commit_and_reloads() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = user(&harness, Who::A1, "alice").await;

    let reply = harness
        .call(
            Who::A1,
            CREATE,
            json!({ "user": alice, "domain": "Example.COM", "aliases": ["WWW.example.com"], "php": PHP }),
        )
        .await;
    let created = data(&reply).clone();
    assert_eq!(created["domain"], json!("example.com"));
    assert_eq!(created["aliases"], json!(["www.example.com"]));
    assert_eq!(created["root"], json!("example.com"));
    assert_eq!(created["php"], json!(PHP));
    assert_eq!(created["state"], json!("pending"));
    assert_eq!(created["accountId"], json!(a1.to_string()));
    let id = created["id"].as_str().expect("an id").to_owned();

    served(&harness, &id, "active").await;
    let socket = format!("/run/php/keel-panel-{id}-{PHP}.sock");
    let vhost = read(&site.vhost("example.com"));
    assert!(
        vhost.contains("server_name example.com www.example.com;\n"),
        "{vhost}"
    );
    assert!(
        vhost.contains(&format!(
            "    disable_symlinks if_not_owner from={};\n",
            site.home("alice").display()
        )),
        "{vhost}"
    );
    let off: Vec<&str> = vhost.split("disable_symlinks off;").collect();
    assert_eq!(off.len(), 2, "{vhost}");
    assert!(
        off[0].ends_with("default_type text/plain;\n        "),
        "{vhost}"
    );
    assert!(
        off[1].starts_with("\n        alias /") && off[1].contains("/keel-panel-$1;"),
        "{vhost}"
    );
    assert!(
        vhost.contains(&format!(
            "root {}/example.com;\n",
            site.home("alice").display()
        )),
        "{vhost}"
    );
    assert!(
        vhost.contains(&format!("fastcgi_pass unix:{socket};\n")),
        "{vhost}"
    );
    assert!(!vhost.contains("return 403;"), "{vhost}");
    let handled = vhost
        .find("    location ~ \\.php$ {\n")
        .expect("the handler");
    let refused = vhost.find(NO_SOURCES).expect("the refusal");
    assert!(handled < refused, "{vhost}");
    let pool = read(&site.pool("example.com"));
    assert!(pool.starts_with("[keel-panel-example.com]\n"), "{pool}");
    assert!(pool.contains("user = hp_alice\n"), "{pool}");
    assert!(pool.contains(&format!("listen = {socket}\n")), "{pool}");
    assert_eq!(
        effects(&site),
        [
            format!("php-fpm{PHP} -t"),
            format!("systemctl reload php{PHP}-fpm"),
            "nginx -t".to_owned(),
            "systemctl reload nginx".to_owned(),
        ]
    );

    let taken = harness
        .call(
            Who::A1,
            CREATE,
            json!({ "user": alice, "domain": "shop.example.com", "aliases": ["www.EXAMPLE.com"] }),
        )
        .await;
    let error = taken.error().expect("the alias is served already");
    assert_eq!(error.fields[0].path, "aliases", "{error:?}");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.site.error.exists")
    );
    let foreign = harness
        .call(
            Who::A2,
            CREATE,
            json!({ "user": alice, "domain": "theirs.example.com" }),
        )
        .await;
    let error = foreign.error().expect("the user of another account");
    assert_eq!(error.fields[0].path, "user", "{error:?}");
    let theirs = harness.call(Who::A2, "hosting.site.list", json!({})).await;
    assert_eq!(data(&theirs)["total"], json!(0));
    harness.finish().await;
}

#[tokio::test]
async fn a_failing_nginx_check_leaves_the_previous_config_and_marks_the_site() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let id = site_of(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "example.org" }),
    )
    .await;
    served(&harness, &id, "active").await;
    let before = read(&site.vhost("example.org"));
    assert!(before.contains("try_files $uri $uri/ =404;"), "{before}");
    assert!(before.contains(NO_SOURCES), "{before}");
    assert!(!site.pool("example.org").exists());

    site.break_check("nginx", true);
    let edited = harness
        .call(
            Who::A1,
            "hosting.site.edit",
            json!({ "id": id, "aliases": ["www.example.org"], "root": "example.org/public" }),
        )
        .await;
    assert_eq!(data(&edited)["state"], json!("pending"));
    served(&harness, &id, "error").await;
    assert_eq!(read(&site.vhost("example.org")), before);
    let got = harness
        .call(Who::A1, "hosting.site.get", json!({ "id": id }))
        .await;
    let marked = data(&got)["error"]
        .as_str()
        .expect("the error of the check");
    assert!(
        marked.contains("[emerg] the configuration of the test is broken"),
        "{marked}"
    );
    assert_eq!(
        effects(&site),
        ["nginx -t", "systemctl reload nginx", "nginx -t"]
    );

    site.break_check("nginx", false);
    harness
        .call(
            Who::A1,
            "hosting.site.edit",
            json!({ "id": id, "aliases": ["www.example.org"], "root": "example.org/public" }),
        )
        .await;
    served(&harness, &id, "active").await;
    let after = read(&site.vhost("example.org"));
    assert!(
        after.contains("server_name example.org www.example.org;\n"),
        "{after}"
    );
    assert!(after.contains("/example.org/public;\n"), "{after}");
    let got = harness
        .call(Who::A1, "hosting.site.get", json!({ "id": id }))
        .await;
    assert_eq!(data(&got)["error"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn deleting_a_site_removes_its_files_and_reloads() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let id = site_of(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "example.net", "php": PHP }),
    )
    .await;
    served(&harness, &id, "active").await;
    assert!(site.vhost("example.net").is_file());
    assert!(site.pool("example.net").is_file());

    let busy = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [alice] }))
        .await;
    let error = busy.error().expect("the user still serves a site");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.site.error.user_busy"),
        "{error:?}"
    );
    let rendered = effects(&site).len();

    let deleted = harness
        .call(Who::A1, "hosting.site.delete", json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    eventually("the files of the site are removed", async || {
        !site.vhost("example.net").exists() && !site.pool("example.net").exists()
    })
    .await;
    eventually("php-fpm is reloaded without the pool", async || {
        effects(&site).len() == rendered + 4
    })
    .await;
    assert_eq!(
        effects(&site)[rendered..],
        [
            "nginx -t".to_owned(),
            "systemctl reload nginx".to_owned(),
            format!("php-fpm{PHP} -t"),
            format!("systemctl reload php{PHP}-fpm"),
        ]
    );
    eventually("the row of the site goes last", async || {
        rows(&harness, "SELECT id FROM hosting_site")
            .await
            .is_empty()
    })
    .await;
    let removed = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [alice] }))
        .await;
    assert_eq!(data(&removed)["deleted"], json!(1));
    harness.finish().await;
}

#[tokio::test]
async fn suspending_the_account_refuses_its_sites_and_deleting_it_removes_them() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = user(&harness, Who::A1, "alice").await;
    let carol = user(&harness, Who::A2, "carol").await;
    let mine = site_of(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "a.example" }),
    )
    .await;
    let theirs = site_of(
        &harness,
        Who::A2,
        json!({ "user": carol, "domain": "c.example" }),
    )
    .await;
    served(&harness, &mine, "active").await;
    served(&harness, &theirs, "active").await;

    for (verb, refused) in [("suspend", true), ("resume", false)] {
        let reply = harness
            .call(
                Who::Reseller,
                &format!("keel.account.{verb}"),
                json!({ "id": a1 }),
            )
            .await;
        assert_eq!(data(&reply)["changed"], json!(true), "{verb}");
        eventually(&format!("the site after {verb}"), async || {
            fs::read_to_string(site.vhost("a.example"))
                .is_ok_and(|text| text.contains("return 403;") == refused)
        })
        .await;
        let vhost = read(&site.vhost("a.example"));
        assert!(
            vhost.contains(
                "    location ~ \"^/\\.well-known/acme-challenge/([-_A-Za-z0-9]+)$\" {\n"
            ),
            "{vhost}"
        );
        assert_eq!(
            vhost.contains("    location / {\n        return 403;\n    }\n"),
            refused,
            "{vhost}"
        );
        assert!(
            !vhost.lines().any(|line| line == "    return 403;"),
            "{vhost}"
        );
        served(&harness, &mine, "active").await;
        assert!(!read(&site.vhost("c.example")).contains("return 403;"));
    }

    let queued = harness
        .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
        .await;
    let task: Id = data(&queued)["task"]["id"]
        .as_str()
        .expect("the task id")
        .parse()
        .expect("a ulid");
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let state = tokio::time::timeout(PATIENCE, drain.wait(task))
        .await
        .expect("the job ends in time")
        .expect("the state is read");
    let detail = harness
        .call(Who::Reseller, "task.get", json!({ "id": task }))
        .await;
    assert_eq!(state, TaskState::Done, "{}", data(&detail));
    assert!(
        data(&detail)["logTail"]
            .to_string()
            .contains(&format!("removed 1 site(s) of account {a1}"))
    );
    eventually("the site of the deleted account is removed", async || {
        !site.vhost("a.example").exists()
    })
    .await;
    assert!(site.vhost("c.example").is_file());
    assert_eq!(
        rows(&harness, "SELECT domain FROM hosting_site").await,
        ["c.example"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_sites_limit_is_enforced() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'hosting.site.max', '1'::jsonb)",
            [a1.to_string().into()],
        ))
        .await
        .expect("the limit of one site");
    let alice = user(&harness, Who::A1, "alice").await;
    let carol = user(&harness, Who::A2, "carol").await;

    site_of(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "one.example" }),
    )
    .await;
    let refused = harness
        .call(
            Who::A1,
            CREATE,
            json!({ "user": alice, "domain": "two.example" }),
        )
        .await;
    let error = refused.error().expect("the second site is over the limit");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(error.params["limit"], json!("hosting.site.max"));
    assert_eq!(error.params["max"], json!(1));
    site_of(
        &harness,
        Who::A2,
        json!({ "user": carol, "domain": "two.example" }),
    )
    .await;
    assert_eq!(
        rows(&harness, "SELECT domain FROM hosting_site ORDER BY domain").await,
        ["one.example", "two.example"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_name_that_is_not_a_host_name_never_reaches_a_template() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;

    for (params, field) in [
        (
            json!({ "user": alice, "domain": "example.com;include /etc/passwd" }),
            "domain",
        ),
        (
            json!({ "user": alice, "domain": "example.com", "aliases": ["a b.example"] }),
            "aliases[0]",
        ),
        (
            json!({ "user": alice, "domain": "example.com", "root": "../../etc" }),
            "root",
        ),
        (
            json!({ "user": alice, "domain": "example.com", "php": "8.4;id" }),
            "php",
        ),
    ] {
        let refused = harness.call(Who::A1, CREATE, params).await;
        let error = refused.error().expect("the params are refused");
        assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
        assert_eq!(error.fields[0].path, field, "{error:?}");
    }
    assert!(
        rows(&harness, "SELECT id FROM hosting_site")
            .await
            .is_empty()
    );
    assert!(effects(&site).is_empty(), "{:?}", effects(&site));
    assert_eq!(
        fs::read_dir(site.path("vhosts"))
            .expect("the vhosts root")
            .count(),
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn switching_php_off_removes_the_pool_after_the_server_block() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let id = site_of(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "example.info", "php": PHP }),
    )
    .await;
    served(&harness, &id, "active").await;

    let named = harness
        .call(
            Who::A1,
            EDIT,
            json!({ "id": id, "aliases": ["www.example.info"] }),
        )
        .await;
    assert_eq!(data(&named)["php"], json!(PHP));
    served(&harness, &id, "active").await;
    let rendered = effects(&site).len();

    let edited = harness
        .call(
            Who::A1,
            "hosting.site.edit",
            json!({ "id": id, "root": "example.info", "php": null }),
        )
        .await;
    assert_eq!(data(&edited)["php"], Value::Null);
    assert_eq!(data(&edited)["aliases"], json!(["www.example.info"]));
    eventually("the pool is removed", async || {
        !site.pool("example.info").exists() && effects(&site).len() == rendered + 4
    })
    .await;
    served(&harness, &id, "active").await;
    let vhost = read(&site.vhost("example.info"));
    assert!(!vhost.contains("fastcgi_pass"), "{vhost}");
    assert_eq!(
        effects(&site)[rendered..],
        [
            "nginx -t".to_owned(),
            "systemctl reload nginx".to_owned(),
            format!("php-fpm{PHP} -t"),
            format!("systemctl reload php{PHP}-fpm"),
        ]
    );

    let cleared = harness
        .call(Who::A1, EDIT, json!({ "id": id, "aliases": [] }))
        .await;
    assert_eq!(data(&cleared)["aliases"], json!([]));
    assert_eq!(data(&cleared)["php"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn a_failed_php_switch_leaves_no_pool_behind() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let domains = ["example.biz", "example.name"];
    let mut ids = Vec::new();
    for domain in domains {
        let id = site_of(
            &harness,
            Who::A1,
            json!({ "user": alice, "domain": domain, "php": OLDER_PHP }),
        )
        .await;
        served(&harness, &id, "active").await;
        assert!(site.pool_of(OLDER_PHP, domain).is_file());
        ids.push(id);
    }

    site.break_check("nginx", true);
    for (id, domain) in ids.iter().zip(domains) {
        harness
            .call(
                Who::A1,
                "hosting.site.edit",
                json!({ "id": id, "root": domain, "php": PHP }),
            )
            .await;
        served(&harness, id, "error").await;
        assert!(site.pool_of(OLDER_PHP, domain).is_file());
        assert!(!site.pool_of(PHP, domain).exists());
    }
    site.break_check("nginx", false);

    harness
        .call(
            Who::A1,
            "hosting.site.edit",
            json!({ "id": ids[0], "root": domains[0], "php": PHP }),
        )
        .await;
    served(&harness, &ids[0], "active").await;
    assert!(site.pool_of(PHP, domains[0]).is_file());
    assert!(!site.pool_of(OLDER_PHP, domains[0]).exists());
    let vhost = read(&site.vhost(domains[0]));
    assert!(
        vhost.contains(&format!("keel-panel-{}-{PHP}.sock", ids[0])),
        "{vhost}"
    );
    let rendered = effects(&site).len();

    let deleted = harness
        .call(Who::A1, "hosting.site.delete", json!({ "ids": ids }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(2));
    eventually("both versions of php-fpm are reloaded", async || {
        effects(&site).len() == rendered + 6
    })
    .await;
    assert_eq!(
        effects(&site)[rendered..],
        [
            "nginx -t".to_owned(),
            "systemctl reload nginx".to_owned(),
            format!("php-fpm{OLDER_PHP} -t"),
            format!("systemctl reload php{OLDER_PHP}-fpm"),
            format!("php-fpm{PHP} -t"),
            format!("systemctl reload php{PHP}-fpm"),
        ]
    );
    for domain in domains {
        assert!(!site.vhost(domain).exists());
        for version in [PHP, OLDER_PHP] {
            assert!(
                !site.pool_of(version, domain).exists(),
                "{version} {domain}"
            );
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_new_site_gets_every_level_of_its_root_and_the_page_as_its_user() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    fs::create_dir(site.home("alice").join("apps")).expect("a level that is there");
    let id = site_of(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "new.example", "root": "apps/shop/public" }),
    )
    .await;
    served(&harness, &id, "active").await;

    let root = site.home("alice").join("apps/shop/public");
    for dir in [root.as_path(), root.parent().expect("a parent")] {
        let mode = fs::metadata(dir)
            .expect("a made level")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755, "{}", dir.display());
    }
    let page = read(&root.join("index.html"));
    assert!(page.contains("<h1>new.example</h1>"), "{page}");
    assert_eq!(
        worked(&site),
        [
            "mkdir apps",
            "mkdir apps/shop",
            "mkdir apps/shop/public",
            "list apps/shop/public",
            "write apps/shop/public/index.html",
        ]
    );
    let first_block = site
        .calls()
        .iter()
        .position(|call| call == "nginx -t")
        .expect("the server block is checked");
    let last_file = site
        .calls()
        .iter()
        .rposition(|call| call.starts_with("keel "))
        .expect("the page is written");
    assert!(last_file < first_block, "{:#?}", site.calls());
    assert_eq!(
        fs::read_dir(site.path("transfer"))
            .expect("the transfer directory")
            .count(),
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_directory_that_is_there_gets_no_page_whether_the_site_is_new_or_moved() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let home = site.home("alice");
    for dir in ["old", "other"] {
        fs::create_dir(home.join(dir)).expect("a directory of the customer");
    }
    fs::write(home.join("old/mine.txt"), "mine").expect("a file of the customer");
    let id = site_of(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "old.example", "root": "old" }),
    )
    .await;
    served(&harness, &id, "active").await;
    edited(&harness, json!({ "id": id, "root": "other" })).await;
    assert_eq!(read(&home.join("old/mine.txt")), "mine");
    assert_eq!(fs::read_dir(home.join("old")).expect("old").count(), 1);
    assert_eq!(fs::read_dir(home.join("other")).expect("other").count(), 0);

    edited(&harness, json!({ "id": id, "root": "third" })).await;
    assert!(home.join("third/index.html").is_file());
    assert_eq!(
        worked(&site),
        [
            "mkdir old",
            "list old",
            "mkdir other",
            "list other",
            "mkdir third",
            "list third",
            "write third/index.html",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn something_in_the_way_of_the_root_marks_the_served_site_until_a_retry_finds_it_gone() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let home = site.home("alice");
    let beside = site.path("beside");
    fs::create_dir(&beside).expect("a directory outside the home");

    for (domain, root, obstacle) in [
        ("a.example", "file", "file"),
        ("b.example", "file/public", "file"),
        ("c.example", "link", "link"),
        ("d.example", "link/public", "link"),
    ] {
        if obstacle == "file" {
            fs::write(home.join("file"), "mine").expect("a file in the way");
        } else {
            symlink(&beside, home.join("link")).expect("a link out of the home");
        }
        let id = site_of(
            &harness,
            Who::A1,
            json!({ "user": alice, "domain": domain, "root": root }),
        )
        .await;
        served(&harness, &id, "error").await;
        assert_eq!(
            marked(&harness, &id).await,
            [format!("error {ROOT_REFUSED}")],
            "{domain}"
        );
        assert!(site.vhost(domain).is_file(), "{domain}");
        assert_eq!(fs::read_dir(&beside).expect("beside").count(), 0);
        if obstacle == "file" {
            assert_eq!(read(&home.join("file")), "mine");
        }

        fs::remove_file(home.join(obstacle)).expect("the obstacle is removed");
        edited(&harness, json!({ "id": id, "root": root })).await;
        assert!(home.join(root).join("index.html").is_file(), "{domain}");
        fs::remove_dir_all(home.join(obstacle)).expect("the root of this case");
    }
    harness.finish().await;
}

#[tokio::test]
async fn no_other_change_of_a_site_touches_the_files_of_the_customer() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = user(&harness, Who::A1, "alice").await;
    let id = site_of(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "kept.example", "root": "kept" }),
    )
    .await;
    served(&harness, &id, "active").await;
    fs::remove_dir_all(site.home("alice").join("kept")).expect("the customer clears the root");
    let before = worked(&site);

    edited(
        &harness,
        json!({ "id": id, "root": "kept", "aliases": ["www.kept.example"] }),
    )
    .await;
    edited(
        &harness,
        json!({ "id": id, "root": "kept", "aliases": ["www.kept.example"], "php": PHP }),
    )
    .await;
    let config = harness
        .call(
            Who::Admin,
            "hosting.site.config.set",
            json!({ "id": id, "server": "client_max_body_size 64m;" }),
        )
        .await;
    data(&config);
    served(&harness, &id, "active").await;
    harness
        .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
        .await;
    eventually("the site refuses", async || {
        fs::read_to_string(site.vhost("kept.example"))
            .is_ok_and(|text| text.contains("return 403;"))
    })
    .await;
    served(&harness, &id, "active").await;
    assert_eq!(worked(&site), before);
    assert!(!site.home("alice").join("kept").exists());

    let moved = harness
        .call(Who::Admin, EDIT, json!({ "id": id, "root": "moved" }))
        .await;
    data(&moved);
    eventually("the root of a suspended account is made", async || {
        site.home("alice").join("moved/index.html").is_file()
    })
    .await;
    served(&harness, &id, "active").await;
    harness.finish().await;
}

#[tokio::test]
async fn only_a_prepared_root_clears_its_error_while_the_server_block_keeps_following_the_site() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = user(&harness, Who::A1, "alice").await;
    let obstacle = site.home("alice").join("shop");
    fs::write(&obstacle, "mine").expect("a file in the way");
    let id = site_of(
        &harness,
        Who::A1,
        json!({ "user": alice, "domain": "shop.example", "root": "shop" }),
    )
    .await;
    served(&harness, &id, "error").await;
    let lacking = [format!("error {ROOT_REFUSED}")];
    let block = async |what: &str, line: &str| {
        eventually(what, async || {
            fs::read_to_string(site.vhost("shop.example")).is_ok_and(|text| text.contains(line))
        })
        .await;
        served(&harness, &id, "error").await;
        assert_eq!(marked(&harness, &id).await, lacking, "{what}");
    };

    let key = rcgen::KeyPair::generate().expect("a key");
    let certificate = rcgen::CertificateParams::new(vec!["shop.example".to_owned()])
        .expect("certificate parameters")
        .self_signed(&key)
        .expect("a certificate");
    let uploaded = harness
        .call(
            Who::A1,
            "hosting.certificate.upload",
            json!({ "site": id, "certificate": certificate.pem(), "key": key.serialize_pem() }),
        )
        .await;
    data(&uploaded);
    block("the certificate is served", "listen 443 ssl;").await;
    eventually("the certificate is active", async || {
        rows(&harness, "SELECT state FROM hosting_certificate").await == ["active"]
    })
    .await;
    let config = harness
        .call(
            Who::Admin,
            "hosting.site.config.set",
            json!({ "id": id, "server": "client_max_body_size 64m;" }),
        )
        .await;
    data(&config);
    block("the override is served", "client_max_body_size 64m;").await;
    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
        .await;
    data(&suspended);
    block("the suspended site refuses", "return 403;").await;
    assert_eq!(read(&obstacle), "mine");

    fs::remove_file(&obstacle).expect("the obstacle is removed");
    let resumed = harness
        .call(Who::Reseller, "keel.account.resume", json!({ "id": a1 }))
        .await;
    data(&resumed);
    served(&harness, &id, "active").await;
    assert!(obstacle.join("index.html").is_file());
    assert!(!read(&site.vhost("shop.example")).contains("return 403;"));
    harness.finish().await;
}

#[tokio::test]
async fn a_full_disk_marks_a_site_without_its_root_but_not_one_without_its_page() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let params = json!({ "user": alice, "domain": "full.example", "root": "full" });
    site.fill("mkdir", true);
    let id = site_of(&harness, Who::A1, params).await;
    served(&harness, &id, "error").await;
    assert_eq!(marked(&harness, &id).await, [format!("error {UNPREPARED}")]);
    assert!(site.vhost("full.example").is_file());

    site.fill("mkdir", false);
    site.fill("write", true);
    edited(&harness, json!({ "id": id, "root": "full" })).await;
    let root = site.home("alice").join("full");
    assert_eq!(fs::read_dir(root).expect("the made root").count(), 0);
    assert_eq!(
        fs::read_dir(site.path("transfer"))
            .expect("the transfer directory")
            .count(),
        0
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_start_brings_the_server_blocks_of_the_sites_up_to_date_and_touches_nothing_else() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let lost = site.home("alice").join("lost");
    fs::write(&lost, "mine").expect("a file in the way");
    for (domain, root, state) in [
        ("a.example", "kept", "active"),
        ("b.example", "lost", "error"),
    ] {
        let params = json!({ "user": alice, "domain": domain, "root": root, "php": PHP });
        let id = site_of(&harness, Who::A1, params).await;
        served(&harness, &id, state).await;
    }
    fs::remove_dir_all(site.home("alice").join("kept")).expect("the customer clears the root");
    let states = "SELECT domain || ' ' || state FROM hosting_site ORDER BY domain";
    let current = ["a.example", "b.example"].map(|domain| read(&site.vhost(domain)));
    let home = format!("from={};", site.home("alice").display());
    let older = current
        .clone()
        .map(|text| text.replace(&home, "from=$document_root;"));
    for (domain, text) in ["a.example", "b.example"].iter().zip(&older) {
        assert!(!text.contains(&home), "{text}");
        fs::write(site.vhost(domain), text).expect("the block of an older version");
    }
    site.break_check("nginx", true);
    let before = effects(&site).len();
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    eventually("both blocks are tried", async || {
        effects(&site)[before..] == ["nginx -t", "nginx -t"]
    })
    .await;
    eventually("the site in error keeps its state", async || {
        rows(&harness, states).await == ["a.example active", "b.example error"]
    })
    .await;
    let database = harness.stop().await;
    assert_eq!(read(&site.vhost("a.example")), older[0]);

    site.break_check("nginx", false);
    fs::remove_file(&lost).expect("the obstacle is removed");
    let files = worked(&site).len();
    let before = effects(&site).len();
    let harness = composed(&site).database(database).boot().await;
    eventually("both blocks are current", async || {
        ["a.example", "b.example"].map(|domain| read(&site.vhost(domain))) == current
    })
    .await;
    eventually("nginx is reloaded for each", async || {
        effects(&site)[before..]
            == [
                "nginx -t",
                "systemctl reload nginx",
                "nginx -t",
                "systemctl reload nginx",
            ]
    })
    .await;
    assert_eq!(
        rows(&harness, states).await[0],
        "a.example active",
        "an active row stays as it is"
    );
    assert!(!site.home("alice").join("kept").exists());
    assert!(
        worked(&site)[files..]
            .iter()
            .all(|call| !call.contains("kept")),
        "{:?}",
        worked(&site)
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_start_prepares_the_root_of_a_pending_site_and_keeps_a_suspended_one_refused() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = user(&harness, Who::A1, "alice").await;
    let carol = user(&harness, Who::A2, "carol").await;
    for (who, owner, domain) in [
        (Who::A1, &alice, "a.example"),
        (Who::A2, &carol, "c.example"),
    ] {
        let id = site_of(&harness, who, json!({ "user": owner, "domain": domain })).await;
        served(&harness, &id, "active").await;
    }
    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
        .await;
    assert_eq!(data(&suspended)["changed"], json!(true));
    let states = "SELECT domain || ' ' || state FROM hosting_site ORDER BY domain";
    eventually("the suspended site is refused", async || {
        read(&site.vhost("a.example")).contains("return 403;")
            && rows(&harness, states).await == ["a.example active", "c.example active"]
    })
    .await;
    let root = site.home("carol").join("c.example");
    fs::remove_dir_all(&root).expect("the root was never made");
    fs::remove_file(site.vhost("c.example")).expect("the block was never written");
    harness
        .db()
        .execute(Statement::from_string(
            DbBackend::Postgres,
            "UPDATE hosting_site SET state = 'pending' WHERE domain = 'c.example'",
        ))
        .await
        .expect("a write cut short");
    let refused = read(&site.vhost("a.example"));
    let older = refused.replace(
        &format!("from={};", site.home("alice").display()),
        "from=$document_root;",
    );
    assert_ne!(older, refused);
    fs::write(site.vhost("a.example"), older).expect("the block of an older version");
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    eventually("both sites are current", async || {
        rows(&harness, states).await == ["a.example active", "c.example active"]
            && read(&site.vhost("a.example")) == refused
    })
    .await;
    assert!(refused.contains("return 403;"), "{refused}");
    assert!(root.join("index.html").is_file());
    assert!(site.vhost("c.example").is_file());
    harness.finish().await;
}

#[tokio::test]
async fn a_block_a_start_could_not_renew_is_a_problem_until_it_is_renewed_or_its_site_is_gone() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let home = format!("from={};", site.home("alice").display());
    let domains = [
        "a.example",
        "b.example",
        "c.example",
        "d.example",
        "e.example",
    ];
    let mut ids = Vec::new();
    for domain in domains {
        let id = site_of(
            &harness,
            Who::A1,
            json!({ "user": alice, "domain": domain }),
        )
        .await;
        served(&harness, &id, "active").await;
        let text = read(&site.vhost(domain));
        let older = match domain {
            "d.example" => format!("{text}# older\n"),
            "e.example" => text.replace(NO_SOURCES, ""),
            _ => text.replace(&home, "from=$document_root;"),
        };
        assert_ne!(older, text);
        fs::write(site.vhost(domain), older).expect("the block of an older version");
        ids.push(id);
    }
    let (_, link) = leads_to_usr(&site, "alice", domains[0]);
    site.break_check("nginx", true);
    let before = effects(&site).len();
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    let tries = |count: usize| {
        let calls = effects(&site);
        calls[before..]
            .iter()
            .filter(|call| *call == "nginx -t")
            .count()
            >= count
    };
    eventually("every block is tried", async || tries(domains.len())).await;
    let problem = |domain: &str| {
        format!("{domain} critical - nginx: [emerg] the configuration of the test is broken")
    };
    let open = ["a.example", "b.example", "c.example", "e.example"].map(problem);
    problems_become(&harness, OUTDATED, &open).await;
    assert!(rows(&harness, LINKS).await.is_empty());

    site.break_check("nginx", false);
    edited(
        &harness,
        json!({ "id": ids[0], "root": "a.example", "aliases": ["www.a.example"] }),
    )
    .await;
    let deleted = harness
        .call(Who::A1, "hosting.site.delete", json!({ "ids": [ids[1]] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    run_job(&harness, POLL_JOB).await;
    assert_eq!(
        rows(&harness, OUTDATED).await,
        ["c.example", "e.example"].map(problem)
    );
    problems_become(&harness, LINKS, &[link]).await;
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    problems_become(&harness, OUTDATED, &[]).await;
    assert!(read(&site.vhost("c.example")).contains(&home));
    assert!(read(&site.vhost("e.example")).contains(NO_SOURCES));
    harness.finish().await;
}

#[tokio::test]
async fn a_link_nginx_does_not_follow_is_a_problem_and_a_look_that_fails_leaves_it_open() {
    let site = Site::new();
    let harness = panel(&site).await;
    let mut links = Vec::new();
    for (who, name) in [(Who::A1, "alice"), (Who::A2, "carol")] {
        let owner = user(&harness, who, name).await;
        let domain = format!("{name}.example");
        let id = site_of(&harness, who, json!({ "user": owner, "domain": domain })).await;
        served(&harness, &id, "active").await;
        links.push(leads_to_usr(&site, name, &domain));
    }
    let [(_, alice), (root, carol)] = <[_; 2]>::try_from(links).expect("two links");
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", account.clone())
        .await;
    assert_eq!(data(&suspended)["changed"], json!(true));
    eventually("the suspended site is refused", async || {
        read(&site.vhost("alice.example")).contains("return 403;")
            && rows(&harness, "SELECT DISTINCT state FROM hosting_site").await == ["active"]
    })
    .await;
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    problems_become(&harness, LINKS, std::slice::from_ref(&carol)).await;
    let resumed = harness
        .call(Who::Reseller, "keel.account.resume", account)
        .await;
    assert_eq!(data(&resumed)["changed"], json!(true));
    problems_become(&harness, LINKS, &[alice.clone(), carol]).await;
    execute(
        &harness,
        "UPDATE hosting_user SET home = 'lost' WHERE name = 'hp_alice'",
    )
    .await;
    fs::remove_file(&root).expect("the link is removed");
    fs::create_dir(&root).expect("a directory of the user");
    let alone = [alice];
    problems_become(&harness, LINKS, &alone).await;
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    let behind = "alice.example critical - hosting.site.error.home".to_owned();
    problems_become(&harness, OUTDATED, &[behind]).await;
    run_job(&harness, POLL_JOB).await;
    assert_eq!(rows(&harness, LINKS).await, alone);
    execute(
        &harness,
        "UPDATE hosting_user SET home = NULL WHERE name = 'hp_alice'",
    )
    .await;
    problems_become(&harness, LINKS, &[]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_link_in_a_home_closed_to_the_panel_is_named_by_the_agent_and_stays_named_while_it_fails()
{
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let params = json!({ "user": alice, "domain": "a.example" });
    let id = site_of(&harness, Who::A1, params).await;
    served(&harness, &id, "active").await;
    let (_, link) = leads_to_usr(&site, "alice", "a.example");
    let home = site.home("alice");
    let told = site.path("told-way");
    fs::write(
        &told,
        r#"{"way":"refused","path":"a.example","target":"foreign"}"#,
    )
    .expect("the answer of the look");
    fs::set_permissions(&home, fs::Permissions::from_mode(0o000)).expect("the home is closed");
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    let links = [link];
    problems_become(&harness, LINKS, &links).await;
    let looked = format!("/keel agent-home --home {} way a.example", home.display());
    let calls = site.calls();
    let look = calls.iter().find(|call| call.ends_with(&looked));
    assert!(
        look.is_some_and(|call| call.starts_with("keel agent-exec --uid 1000")),
        "{calls:?}"
    );
    fs::remove_file(&told).expect("the look fails");
    run_job(&harness, POLL_JOB).await;
    assert_eq!(rows(&harness, LINKS).await, links);
    fs::write(&told, r#"{"way":"hidden"}"#).expect("the answer of the look");
    problems_become(&harness, LINKS, &[]).await;
    fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).expect("the home opens");
    harness.finish().await;
}

#[tokio::test]
async fn a_root_deeper_than_the_limit_is_refused_but_a_site_that_has_one_goes_on() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let deep = vec!["d"; 17].join("/");
    let params = json!({ "user": alice, "domain": "a.example", "root": deep });
    let refused = harness.call(Who::A1, CREATE, params).await;
    let error = refused.error().expect("a refused root");
    assert_eq!(error.code, ErrorCode::Validation);
    assert_eq!(error.fields[0].path, "root");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.site.error.root_deep")
    );

    let params = json!({ "user": alice, "domain": "a.example" });
    let id = site_of(&harness, Who::A1, params).await;
    served(&harness, &id, "active").await;
    harness
        .db()
        .execute(Statement::from_string(
            DbBackend::Postgres,
            format!("UPDATE hosting_site SET root = '{deep}' WHERE id = '{id}'"),
        ))
        .await
        .expect("a site of an older version");
    edited(
        &harness,
        json!({ "id": id, "root": deep, "aliases": ["www.a.example"] }),
    )
    .await;
    served(&harness, &id, "active").await;
    let vhost = read(&site.vhost("a.example"));
    assert!(
        vhost.contains(&format!("{}/{deep};", site.home("alice").display())),
        "{vhost}"
    );
    harness.finish().await;
}
