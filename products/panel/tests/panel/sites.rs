use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{ErrorCode, TaskState};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Who, tokio};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::support::{
    OLDER_PHP, PATIENCE, PHP, Site, composed, create, data, eventually, panel, rows, run_job,
    state_becomes, without_agent,
};

const NO_SOURCES: &str =
    "    location ~* \\.(php[0-9]*|phtml|pht|phps|phar)$ {\n        return 404;\n    }\n";
const TEMPLATE: &str = include_str!("../../crates/hosting-web/templates/panel/nginx-site.conf.j2");
const CREATE: &str = "hosting.site.create";
const POLL_JOB: &str = "notify.problems.poll";
pub(crate) const ROWS: &str = "SELECT domain || ' ' || state || ' ' || coalesce(error, '-') || ' ' || updated_at::text FROM hosting_site ORDER BY domain";
const OUTDATED: &str = "SELECT params_json->>'domain' || ' ' || severity || ' ' || coalesce(account_id, '-') || ' ' || (params_json->>'error') FROM notify_problem WHERE cleared_at IS NULL AND key = 'hosting.site.outdated' ORDER BY 1";
const LINKS: &str = "SELECT key || ' ' || severity || ' ' || coalesce(account_id, '-') || ' ' || (params_json->>'domain') || ' ' || (params_json->>'path') || ' ' || (params_json->>'user') FROM notify_problem WHERE cleared_at IS NULL AND source = 'hosting.site.link' ORDER BY 1";
const USER_TOOLS: [&str; 5] = ["useradd ", "userdel ", "usermod ", "groupadd ", "groupdel "];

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

fn read(path: &std::path::Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn link_check(site: &Site, user: &str) -> String {
    let home = site.home(user);
    format!("disable_symlinks if_not_owner from={};\n", home.display())
}

pub(crate) fn make_older(site: &Site, domain: &str) -> String {
    let current = read(&site.vhost(domain));
    let older = current.replace(NO_SOURCES, "");
    assert_ne!(older, current);
    let (head, tail) = older.split_once(" from=").expect("the check of the links");
    let (_, tail) = tail.split_once(';').expect("the end of the directive");
    let older = format!("{head} from=$document_root;{tail}");
    fs::write(site.vhost(domain), &older).expect("the block of an older version");
    older
}

pub(crate) async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute(Statement::from_string(DbBackend::Postgres, sql))
        .await
        .expect("the row is changed");
}

pub(crate) async fn outdated_becomes(harness: &Harness, expected: &[String]) {
    eventually("the problems of outdated blocks", async || {
        run_job(harness, POLL_JOB).await;
        rows(harness, OUTDATED).await == expected
    })
    .await;
}

async fn links_become(harness: &Harness, expected: &[String]) {
    eventually("the problems of links", async || {
        run_job(harness, POLL_JOB).await;
        rows(harness, LINKS).await == expected
    })
    .await;
}

async fn edited(harness: &Harness, id: &str, root: &str) {
    let params = json!({ "id": id, "root": root });
    let reply = harness.call(Who::A1, "hosting.site.edit", params).await;
    assert_eq!(data(&reply)["state"], json!("pending"));
    served(harness, id, "active").await;
}

fn silent_agent(socket: PathBuf) -> UnboundedReceiver<String> {
    let listener = UnixListener::bind(socket).expect("the socket of an agent");
    let (asked, requests) = unbounded_channel();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut request = String::new();
            if BufReader::new(stream).read_line(&mut request).await.is_ok() {
                let _ = asked.send(request);
            }
        }
    });
    requests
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
    assert!(vhost.contains(&link_check(&site, "alice")), "{vhost}");
    assert!(
        vhost.contains("        disable_symlinks off;\n        alias "),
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
    assert!(
        rows(&harness, "SELECT id FROM hosting_site")
            .await
            .is_empty()
    );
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
    let rendered = effects(&site).len();

    let edited = harness
        .call(
            Who::A1,
            "hosting.site.edit",
            json!({ "id": id, "root": "example.info", "php": null }),
        )
        .await;
    assert_eq!(data(&edited)["php"], Value::Null);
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
async fn a_start_brings_the_server_blocks_up_to_date_and_a_second_one_finds_nothing_to_do() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = user(&harness, Who::A1, "alice").await;
    let carol = user(&harness, Who::A2, "carol").await;
    let domains = ["a.example", "b.example", "suspended.example"];
    for (who, owner, domain, php) in [
        (Who::A2, &carol, domains[0], None),
        (Who::A2, &carol, domains[1], Some(PHP)),
        (Who::A1, &alice, domains[2], None),
    ] {
        let params = json!({ "user": owner, "domain": domain, "php": php });
        let id = site_of(&harness, who, params).await;
        served(&harness, &id, "active").await;
    }
    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
        .await;
    assert_eq!(data(&suspended)["changed"], json!(true));
    eventually("the suspended site is refused", async || {
        read(&site.vhost(domains[2])).contains("return 403;")
            && rows(&harness, "SELECT DISTINCT state FROM hosting_site").await == ["active"]
    })
    .await;
    let current = domains.map(|domain| read(&site.vhost(domain)));
    for domain in &domains[..2] {
        make_older(&site, domain);
    }
    let differ = || {
        let text = format!("{}# older\n", current[2]);
        fs::write(site.vhost(domains[2]), text).expect("the block of an older version");
    };
    differ();
    let stored = rows(&harness, ROWS).await;
    let mut database = harness.stop().await;

    for renewed in [3, 1] {
        let before = effects(&site).len();
        let harness = composed(&site).database(database).boot().await;
        eventually("nginx is reloaded for each changed block", async || {
            effects(&site)[before..] == ["nginx -t", "systemctl reload nginx"].repeat(renewed)
        })
        .await;
        assert_eq!(domains.map(|domain| read(&site.vhost(domain))), current);
        assert_eq!(rows(&harness, ROWS).await, stored);
        database = harness.stop().await;
        differ();
    }
    database.finish().await;
}

#[tokio::test]
async fn a_refused_block_stays_and_is_a_problem_until_the_site_has_the_current_one() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let domains = ["a.example", "b.example", "c.example"];
    let mut ids = Vec::new();
    for domain in domains {
        let id = site_of(
            &harness,
            Who::A1,
            json!({ "user": alice, "domain": domain }),
        )
        .await;
        served(&harness, &id, "active").await;
        ids.push(id);
    }
    let current = domains.map(|domain| read(&site.vhost(domain)));
    let older = domains.map(|domain| make_older(&site, domain));
    let stored = rows(&harness, ROWS).await;
    site.break_check("nginx", true);
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    let refused = |domain: &str| {
        format!("{domain} critical - nginx: [emerg] the configuration of the test is broken")
    };
    outdated_becomes(&harness, &domains.map(refused)).await;
    assert_eq!(domains.map(|domain| read(&site.vhost(domain))), older);
    assert_eq!(rows(&harness, ROWS).await, stored);
    site.break_check("nginx", false);
    edited(&harness, &ids[0], domains[0]).await;
    assert_eq!(read(&site.vhost(domains[0])), current[0]);
    let open = [refused(domains[1]), refused(domains[2])];
    outdated_becomes(&harness, &open).await;
    execute(
        &harness,
        "UPDATE hosting_site SET server_config = 'include /etc/passwd;' WHERE domain = 'b.example'",
    )
    .await;
    execute(
        &harness,
        "UPDATE hosting_site SET state = 'error', error = 'cut short' WHERE domain = 'c.example'",
    )
    .await;
    let stored = rows(&harness, ROWS).await;
    let database = harness.stop().await;

    let socket = site.path("agent.sock");
    let mut requests = silent_agent(socket.clone());
    let harness = without_agent(&site)
        .section("host", json!({ "socket": socket }))
        .database(database)
        .boot()
        .await;
    tokio::time::timeout(PATIENCE, async {
        while let Some(request) = requests.recv().await {
            if request.contains("host.fs.read") && request.contains(domains[0]) {
                break;
            }
        }
    })
    .await
    .expect("the agent is asked for the first block");
    run_job(&harness, POLL_JOB).await;
    assert_eq!(rows(&harness, OUTDATED).await, open);
    assert_eq!(rows(&harness, ROWS).await, stored);
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    served(&harness, &ids[2], "active").await;
    let refused = "b.example critical - hosting.site.config.error.directive";
    outdated_becomes(&harness, &[refused.to_owned()]).await;
    assert_eq!(read(&site.vhost(domains[1])), older[1]);
    assert_eq!(read(&site.vhost(domains[2])), current[2]);
    assert_eq!(rows(&harness, ROWS).await[..2], stored[..2]);
    harness.finish().await;
}

#[tokio::test]
async fn a_start_does_not_wait_for_the_blocks_and_names_a_template_without_the_rule() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let mut ids = Vec::new();
    for domain in ["a.example", "b.example"] {
        let id = site_of(
            &harness,
            Who::A1,
            json!({ "user": alice, "domain": domain }),
        )
        .await;
        served(&harness, &id, "active").await;
        make_older(&site, domain);
        ids.push(id);
    }
    let before = effects(&site).len();
    site.hold_nginx(true);
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    eventually("the first block is being checked", async || {
        effects(&site)[before..] == ["nginx -t"]
    })
    .await;
    let listed = harness.call(Who::A1, "hosting.site.list", json!({})).await;
    assert_eq!(data(&listed)["total"], json!(2));
    let socket = harness.agent_socket().expect("the agent of the test");
    let own = socket
        .with_file_name("templates")
        .join("panel/nginx-site.conf.j2");
    fs::create_dir_all(own.parent().expect("a directory")).expect("the templates of the operator");
    let text = TEMPLATE.replace(NO_SOURCES, "");
    assert_ne!(text, TEMPLATE);
    fs::write(&own, text).expect("the template of the operator");
    site.hold_nginx(false);
    let named = "b.example critical - the template panel/nginx-site.conf.j2 in /etc/keel/templates has no rule for the sources of PHP";
    outdated_becomes(&harness, &[named.to_owned()]).await;
    assert!(read(&site.vhost("a.example")).contains(NO_SOURCES));

    fs::remove_file(&own).expect("the template of the operator is removed");
    edited(&harness, &ids[1], "b.example").await;
    assert!(read(&site.vhost("b.example")).contains(NO_SOURCES));
    outdated_becomes(&harness, &[]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_link_nginx_does_not_follow_on_the_way_to_a_site_is_a_problem_until_it_is_gone() {
    let site = Site::new();
    let harness = panel(&site).await;
    let mut refused = Vec::new();
    let mut roots = Vec::new();
    for (who, name) in [(Who::A1, "alice"), (Who::A2, "carol")] {
        let owner = user(&harness, who, name).await;
        let domain = format!("{name}.example");
        let id = site_of(&harness, who, json!({ "user": owner, "domain": domain })).await;
        served(&harness, &id, "active").await;
        let root = site.home(name).join(&domain);
        symlink("/usr", &root).expect("a link to a directory of root");
        refused.push(format!(
            "hosting.site.link_foreign critical - {domain} {} hp_{name}",
            root.display()
        ));
        roots.push(root);
    }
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
    links_become(&harness, &refused[1..]).await;
    let resumed = harness
        .call(Who::Reseller, "keel.account.resume", account)
        .await;
    assert_eq!(data(&resumed)["changed"], json!(true));
    links_become(&harness, &refused).await;
    execute(
        &harness,
        "UPDATE hosting_user SET home = NULL WHERE name = 'hp_alice'",
    )
    .await;
    links_become(&harness, &refused[1..]).await;
    fs::remove_file(&roots[1]).expect("the link is removed");
    fs::create_dir(&roots[1]).expect("a directory of the user");
    links_become(&harness, &[]).await;
    harness.finish().await;
}
