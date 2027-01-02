use std::fs;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel::types::{TaskState, Via};
use keel_hosting_web::api::Sites;
use keel_testkit::{Harness, Who, tokio};

use crate::certificates::{upload, uploaded, with_certificates};
use crate::publish::account_deleted;
use crate::remote::execute;
use crate::support::{
    OLDER_PHP, PHP, Site, create, data, eventually, rows, run_job, state_becomes,
};

const SITE_CREATE: &str = "hosting.site.create";
const SITE_DELETE: &str = "hosting.site.delete";
const USER_DELETE: &str = "hosting.user.delete";
const BUSY: &str = "hosting.site.error.user_busy";
const REMOVING: &str = "hosting.site.error.removing";
const SITES: &str = "SELECT domain FROM hosting_site";
const STOP_HERE: &str = "CREATE FUNCTION stop_here() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'the panel stops here'; END $$";
const MARK: &str = "BEFORE UPDATE OF taken_down ON hosting_site";
const DROP: &str = "BEFORE DELETE ON hosting_site";
const PAIR: &str = "BEFORE DELETE ON hosting_certificate";

enum Stop {
    Agent,
    Check(String),
    Reload(String),
    Write(&'static str),
}

impl Stop {
    async fn begin(&self, harness: &Harness, site: &Site) {
        match self {
            Self::Agent => {
                let socket = harness.agent_socket().expect("the socket of the agent");
                fs::remove_file(&socket).expect("the agent is out of reach");
                fs::create_dir(&socket).expect("the agent cannot bind its socket again");
            }
            Self::Check(tool) => site.break_check(tool, true),
            Self::Reload(unit) => site.stop(unit),
            Self::Write(when) => {
                let trigger = format!(
                    "{STOP_HERE}; CREATE TRIGGER stop_here {when} FOR EACH ROW EXECUTE FUNCTION stop_here()"
                );
                written(harness, &trigger).await;
            }
        }
    }

    async fn end(&self, harness: &Harness, site: &Site) {
        match self {
            Self::Agent => {}
            Self::Check(tool) => site.break_check(tool, false),
            Self::Reload(unit) => fs::remove_file(site.path(&format!("stopped-{unit}")))
                .expect("the service runs again"),
            Self::Write(_) => written(harness, "DROP FUNCTION stop_here() CASCADE").await,
        }
    }
}

async fn written(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

async fn hosted(harness: &Harness, user: &str, domain: &str) -> String {
    let made = harness
        .call(
            Who::A1,
            SITE_CREATE,
            json!({ "user": user, "domain": domain, "php": PHP }),
        )
        .await;
    data(&made)["id"].as_str().expect("a site id").to_owned()
}

fn names(root: &Path) -> Vec<String> {
    fs::read_dir(root)
        .expect("a root of the agent")
        .map(|entry| {
            let entry = entry.expect("an entry");
            entry.file_name().to_string_lossy().into_owned()
        })
        .collect()
}

pub(crate) fn names_only_files_that_are_there(site: &Site) -> bool {
    names(&site.path("vhosts")).iter().all(|name| {
        let block = fs::read_to_string(site.path("vhosts").join(name)).expect("a server block");
        block
            .lines()
            .filter_map(|line| line.trim().strip_prefix("ssl_certificate"))
            .all(|rest| {
                let (_, path) = rest.split_once(' ').expect("the path of a file");
                Path::new(path.trim_end_matches(';')).is_file()
            })
    })
}

#[tokio::test]
async fn a_deleted_site_leaves_its_certificate_last_and_goes_on_after_a_stop_at_every_step() {
    let site = Site::new();
    site.check_pairs();
    let mut harness = with_certificates(&site).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let fpm = format!("php{PHP}-fpm");
    let stops = [
        Stop::Agent,
        Stop::Check("nginx".to_owned()),
        Stop::Reload("nginx".to_owned()),
        Stop::Check(format!("php-fpm{PHP}")),
        Stop::Reload(fpm),
        Stop::Write(MARK),
        Stop::Write(PAIR),
        Stop::Write(DROP),
    ];
    for (step, stop) in stops.iter().enumerate() {
        let domain = format!("step{step}.example");
        let id = hosted(&harness, &user, &domain).await;
        uploaded(&harness, &site, &id, &domain).await;
        assert!(site.pool(&domain).is_file(), "{domain}");

        stop.begin(&harness, &site).await;
        let deleted = harness
            .call(Who::A1, SITE_DELETE, json!({ "ids": [id] }))
            .await;
        assert_eq!(data(&deleted)["deleted"], json!(1), "{domain}");
        eventually(&format!("{domain} waits with an error"), async || {
            rows(
                &harness,
                "SELECT state FROM hosting_site WHERE error IS NOT NULL",
            )
            .await
                == ["removing"]
        })
        .await;
        assert!(names_only_files_that_are_there(&site), "{domain}");
        assert_eq!(names(&site.path("certs")).len(), 2, "{domain}");
        let busy = harness
            .call(Who::A1, USER_DELETE, json!({ "ids": [user] }))
            .await;
        let error = busy.error().expect("the site is still on the server");
        assert_eq!(error.fields[0].key.as_deref(), Some(BUSY), "{domain}");

        stop.end(&harness, &site).await;
        let database = harness.stop().await;
        harness = with_certificates(&site).database(database).boot().await;
        eventually(&format!("{domain} is gone"), async || {
            rows(&harness, SITES).await.is_empty() && names(&site.path("certs")).is_empty()
        })
        .await;
        assert!(!site.vhost(&domain).exists(), "{domain}");
        assert!(!site.pool(&domain).exists(), "{domain}");
    }
    let deleted = harness
        .call(Who::A1, USER_DELETE, json!({ "ids": [user] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    harness.finish().await;
}

#[tokio::test]
async fn a_site_suspended_while_the_agent_is_away_is_refused_once_the_agent_is_back() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    hosted(&harness, &user, "shop.example").await;
    let state = "SELECT state FROM hosting_site";
    eventually("the site is served", async || {
        rows(&harness, state).await == ["active"]
    })
    .await;

    let socket = harness.agent_socket().expect("the socket of the agent");
    let away = socket.with_extension("away");
    fs::rename(&socket, &away).expect("the agent is out of reach");
    let suspended = harness
        .call(
            Who::Reseller,
            "keel.account.suspend",
            json!({ "id": harness.fixtures().accounts.a1 }),
        )
        .await;
    data(&suspended);
    eventually("the refusal waits for the agent", async || {
        rows(&harness, state).await == ["error"]
    })
    .await;

    fs::rename(&away, &socket).expect("the agent is back");
    harness
        .registry()
        .services()
        .get::<dyn Sites>()
        .expect("the sites")
        .refresh(&Id::generate());
    eventually("the suspended site is refused", async || {
        fs::read_to_string(site.vhost("shop.example"))
            .is_ok_and(|block| block.contains("return 403;"))
            && rows(&harness, state).await == ["active"]
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_certificate_that_is_not_installed_leaves_the_server_block_with_the_one_before() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let domain = "shop.example";
    let id = hosted(&harness, &user, domain).await;
    let before = uploaded(&harness, &site, &id, domain).await;
    execute(
        &harness,
        &format!("UPDATE hosting_site SET php_applied = '{OLDER_PHP}'"),
    )
    .await;
    fs::create_dir_all(site.pool_of(OLDER_PHP, domain).join("held"))
        .expect("an old pool that cannot be removed");

    data(&upload(&harness, &id, domain).await);
    eventually("the new pair is taken back", async || {
        rows(&harness, "SELECT state FROM hosting_certificate").await == ["error"]
            && names(&site.path("certs")).len() == 2
    })
    .await;
    let block = fs::read_to_string(site.vhost(domain)).expect("the server block");
    assert!(block.contains(&format!("{before}.crt;")), "{block}");
    assert!(names_only_files_that_are_there(&site), "{block}");
    assert_eq!(
        rows(&harness, "SELECT installed FROM hosting_certificate").await,
        [before]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_certificate_that_cannot_be_withdrawn_does_not_keep_the_others() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let domains = ["a.example", "b.example", "c.example"];
    for domain in domains {
        let id = hosted(&harness, &user, domain).await;
        uploaded(&harness, &site, &id, domain).await;
    }
    execute(
        &harness,
        "UPDATE hosting_site SET server_config = 'keel_test_refused on;' WHERE domain = 'a.example'",
    )
    .await;

    let ids = rows(&harness, "SELECT id FROM hosting_certificate").await;
    let deleted = harness
        .call(Who::A1, "hosting.certificate.delete", json!({ "ids": ids }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(3));
    eventually("only the refused pair stays", async || {
        names(&site.path("certs")).len() == 2
    })
    .await;
    for (domain, secure) in domains.into_iter().zip([true, false, false]) {
        let block = fs::read_to_string(site.vhost(domain)).expect("the server block");
        assert_eq!(block.contains("listen 443 ssl;"), secure, "{block}");
    }
    assert!(names_only_files_that_are_there(&site));
    harness.finish().await;
}

#[tokio::test]
async fn a_site_being_deleted_gets_no_certificate_and_no_ftp_account() {
    let site = Site::new();
    let harness = with_certificates(&site).boot().await;
    let directory =
        json!({ "key": "hosting.certificate.directory", "value": "https://127.0.0.1:9/directory" });
    data(&harness.call(Who::Admin, "settings.set", directory).await);
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let domain = "shop.example";
    let id = hosted(&harness, &user, domain).await;
    uploaded(&harness, &site, &id, domain).await;
    let block = fs::read_to_string(site.vhost(domain)).expect("the server block");

    site.break_check("nginx", true);
    let deleted = harness
        .call(Who::A1, SITE_DELETE, json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    let waiting = "SELECT state FROM hosting_site WHERE error IS NOT NULL";
    eventually("the site waits with an error", async || {
        rows(&harness, waiting).await == ["removing"]
    })
    .await;
    execute(
        &harness,
        "UPDATE hosting_certificate SET kind = 'acme', state = 'error', error = 'an earlier reason', installed = NULL, not_after = NULL, reissue_at = created_at",
    )
    .await;
    let row = "SELECT to_jsonb(c)::text FROM hosting_certificate c";
    let before = rows(&harness, row).await;

    let asked = harness
        .call(
            Who::A1,
            "hosting.certificate.request",
            json!({ "site": id }),
        )
        .await;
    let sent = upload(&harness, &id, domain).await;
    let login = harness
        .call(
            Who::A1,
            "hosting.ftp.create",
            json!({ "site": id, "name": "late", "password": "correct horse battery" }),
        )
        .await;
    for refused in [&asked, &sent, &login] {
        let error = refused.error().expect("the site is going");
        assert_eq!(error.key, REMOVING);
    }
    fs::write(site.vhost(domain), block).expect("the block is there again");
    for job in ["hosting.certificate.reissue", "hosting.certificate.renew"] {
        run_job(&harness, job).await;
    }
    assert_eq!(rows(&harness, row).await, before);
    let orders = "SELECT id FROM task_job WHERE function = 'hosting.certificate.issue'";
    assert!(rows(&harness, orders).await.is_empty());
    assert!(
        rows(&harness, "SELECT id FROM hosting_ftp_user")
            .await
            .is_empty()
    );

    let mut module = harness.principal(Who::A1).clone();
    module.via = Via::Internal;
    let certificate = rows(&harness, "SELECT id FROM hosting_certificate").await;
    let order = harness
        .call_as_principal(
            &module,
            "hosting.certificate.issue",
            json!({ "id": certificate[0] }),
        )
        .await;
    assert_eq!(order.error().expect("the site is going").key, REMOVING);
    assert_eq!(
        rows(&harness, "SELECT error FROM hosting_certificate").await,
        [REMOVING]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_account_whose_site_the_agent_does_not_take_down_is_deleted_by_a_repeat() {
    let site = Site::new();
    site.check_pairs();
    let harness = with_certificates(&site).boot().await;
    let user = create(&harness, Who::A1, "shop").await;
    state_becomes(&harness, &user, "active").await;
    let domain = "shop.example";
    let id = hosted(&harness, &user, domain).await;
    uploaded(&harness, &site, &id, domain).await;
    assert!(site.pool(domain).is_file());

    site.break_check("nginx", true);
    assert_eq!(account_deleted(&harness).await, TaskState::Failed);
    assert_eq!(
        rows(
            &harness,
            "SELECT state || ' ' || taken_down || ' ' || (error IS NOT NULL) FROM hosting_site",
        )
        .await,
        ["removing false true"]
    );
    assert_eq!(names(&site.path("certs")).len(), 2);
    let kept = "SELECT domain FROM hosting_certificate";
    assert_eq!(rows(&harness, kept).await, [domain]);

    site.break_check("nginx", false);
    assert_eq!(account_deleted(&harness).await, TaskState::Done);
    for table in ["hosting_site", "hosting_certificate", "hosting_user"] {
        let left = rows(&harness, &format!("SELECT id FROM {table}")).await;
        assert!(left.is_empty(), "{table}: {left:?}");
    }
    assert!(!site.vhost(domain).exists());
    assert!(!site.pool(domain).exists());
    eventually("the files of the certificate go", async || {
        names(&site.path("certs")).is_empty()
    })
    .await;
    harness.finish().await;
}
