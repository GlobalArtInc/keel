use std::fs;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel_hosting_web::api::Sites;
use keel_testkit::{Harness, Who, tokio};

use crate::certificates::{uploaded, with_certificates};
use crate::remote::execute;
use crate::support::{OLDER_PHP, PHP, Site, create, data, eventually, rows, state_becomes};

const SITE_CREATE: &str = "hosting.site.create";
const SITE_DELETE: &str = "hosting.site.delete";
const USER_DELETE: &str = "hosting.user.delete";
const BUSY: &str = "hosting.site.error.user_busy";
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

    let key = rcgen::KeyPair::generate().expect("a key");
    let certificate = rcgen::CertificateParams::new(vec![domain.to_owned()])
        .expect("certificate parameters")
        .self_signed(&key)
        .expect("a certificate");
    let replaced = harness
        .call(
            Who::A1,
            "hosting.certificate.upload",
            json!({ "site": id, "certificate": certificate.pem(), "key": key.serialize_pem() }),
        )
        .await;
    data(&replaced);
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
