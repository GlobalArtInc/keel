use std::fs;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::chrono::{Datelike, Days};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{ErrorCode, FieldError, Scope, TaskState, Via};
use keel_host::api::{HostExecutor, Origin};
use keel_system::tasks::api::Drain;
use keel_testkit::{Builder, Harness, Reply, Who, tokio};

use crate::bridge::with_dns;
use crate::support::{
    PATIENCE, Site, composed, create, data, eventually, panel, rows, run_job, state_becomes,
};

const PUBLISH: &str = "hosting.site.publish";
const RETARGET: &str = "hosting.site.retarget";
const UNPUBLISH: &str = "hosting.site.unpublish";
const ADMITTED: &str = "hosting.site.admitted";
const EDIT: &str = "hosting.site.edit";
const LIST: &str = "hosting.site.list";
const DOMAIN: &str = "app.example.net";
const ALIAS: &str = "www.app.example.net";
const ORIGIN: &str = "containers:web";
const TARGET: &str = "http://127.0.0.1:3000";
const TARGET_REFUSED: &str = "hosting.site.error.target";
const REMOVING: &str = "hosting.site.error.removing";
const NOWHERE: &str = "https://127.0.0.1:1/directory";
const POLL_JOB: &str = "notify.problems.poll";
const STUCK: &str = "SELECT params_json->>'domain' FROM notify_problem WHERE cleared_at IS NULL AND key = 'hosting.site.stuck'";
const RECORDS: &str = "SELECT z.name || ' ' || r.name || ' ' || r.type || ' ' || r.value FROM dns_record r JOIN dns_zone z ON z.id = r.zone_id ORDER BY 1";
const NO_ZONE: &str = "hosting.site.error.no_zone";
const ZONE_OF_ACCOUNT: &str = "hosting.site.error.zone_of_account";
const RECORD_TAKEN: &str = "hosting.site.error.record_taken";
const DELEGATED: &str = "hosting.site.error.delegated";
const REFUSE_ONCE: &str = "
CREATE SEQUENCE attempts;
CREATE FUNCTION refuse_once() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.domain = 'app.example.net' AND NEW.state = 'active' THEN
        IF nextval('attempts') = 1 THEN
            RAISE EXCEPTION 'the first write is lost';
        END IF;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER refuse_once BEFORE UPDATE ON hosting_site FOR EACH ROW EXECUTE FUNCTION refuse_once();
";

async fn module(harness: &Harness, func: &str, params: Value) -> Reply {
    module_for(harness, Who::A1, func, params).await
}

async fn module_for(harness: &Harness, who: Who, func: &str, params: Value) -> Reply {
    let mut principal = harness.principal(who).clone();
    principal.via = Via::Internal;
    harness.call_as_principal(&principal, func, params).await
}

fn with_certificates(site: &Site, builder: Builder) -> Builder {
    builder.section(
        "hosting_certificate",
        json!({
            "certs_dir": site.path("certs").display().to_string(),
            "challenges_dir": site.path("acme").display().to_string(),
        }),
    )
}

async fn certified(harness: &Harness, site: &Site, id: &str) -> String {
    let expiry = harness.clock().now() + Days::new(90);
    let mut params = rcgen::CertificateParams::new(vec![DOMAIN.to_owned(), ALIAS.to_owned()])
        .expect("certificate parameters");
    params.not_after = rcgen::date_time_ymd(
        expiry.year(),
        u8::try_from(expiry.month()).expect("a month"),
        u8::try_from(expiry.day()).expect("a day"),
    );
    let key = rcgen::KeyPair::generate().expect("a key");
    let certificate = params.self_signed(&key).expect("a certificate");
    data(
        &harness
            .call(
                Who::A1,
                "hosting.certificate.upload",
                json!({ "site": id, "certificate": certificate.pem(), "key": key.serialize_pem() }),
            )
            .await,
    );
    eventually("the server block serves the pair", async || {
        served(site).contains("listen 443 ssl;")
    })
    .await;
    stands(harness, id, "active").await;
    rows(harness, "SELECT installed FROM hosting_certificate")
        .await
        .remove(0)
}

fn files(root: &Path) -> usize {
    fs::read_dir(root).map_or(0, |entries| entries.count())
}

fn checks(site: &Site) -> usize {
    called(site, "nginx -t")
}

fn called(site: &Site, command: &str) -> usize {
    site.calls().iter().filter(|call| *call == command).count()
}

async fn count(harness: &Harness, table: &str) -> String {
    rows(harness, &format!("SELECT count(*)::text FROM {table}"))
        .await
        .remove(0)
}

async fn stuck(harness: &Harness) {
    eventually("the site stays with the error of its removal", async || {
        rows(
            harness,
            "SELECT state FROM hosting_site WHERE error IS NOT NULL AND target IS NOT NULL",
        )
        .await
            == ["removing"]
    })
    .await;
}

async fn gone(harness: &Harness, site: &Site) {
    eventually("the site and its server block go", async || {
        count(harness, "hosting_site").await == "0" && !site.vhost(DOMAIN).exists()
    })
    .await;
}

pub(crate) async fn account_deleted(harness: &Harness) -> TaskState {
    let queued = harness
        .call(
            Who::Reseller,
            "keel.account.delete",
            json!({ "id": harness.fixtures().accounts.a1 }),
        )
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
    tokio::time::timeout(PATIENCE, drain.wait(task))
        .await
        .expect("the job ends in time")
        .expect("the state is read")
}

async fn hosted(harness: &Harness, who: Who, name: &str) -> String {
    let id = create(harness, who, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

fn application(harness: &Harness) -> Value {
    json!({
        "account": harness.fixtures().accounts.a1,
        "domain": DOMAIN,
        "aliases": [ALIAS],
        "target": TARGET,
        "origin": ORIGIN,
    })
}

fn with(mut params: Value, field: &str, value: Value) -> Value {
    params[field] = value;
    params
}

fn plain(harness: &Harness, domain: &str) -> Value {
    with(
        with(application(harness), "domain", json!(domain)),
        "aliases",
        json!([]),
    )
}

async fn another(harness: &Harness, domain: &str) -> String {
    let reply = module(harness, PUBLISH, plain(harness, domain)).await;
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    stands(harness, &id, "active").await;
    id
}

async fn stands(harness: &Harness, id: &str, state: &str) {
    let sql = format!("SELECT state FROM hosting_site WHERE id = '{id}'");
    eventually(&format!("the site {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

async fn published(harness: &Harness) -> String {
    hosted(harness, Who::A1, "alice").await;
    let reply = module(harness, PUBLISH, application(harness)).await;
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    stands(harness, &id, "active").await;
    id
}

fn served(site: &Site) -> String {
    fs::read_to_string(site.vhost(DOMAIN)).expect("the server block")
}

fn only_field(reply: &Reply) -> FieldError {
    let error = reply.error().expect("the call is refused");
    assert_eq!(error.fields.len(), 1, "{error:?}");
    error.fields[0].clone()
}

const TO_HTTPS: &str = r#"    if ($scheme = https) {
        set $keel_to_https off;
    }
    if ($http_x_forwarded_proto ~* "^https") {
        set $keel_to_https off;
    }
    if ($uri ~ "^/\.well-known/acme-challenge/[-_A-Za-z0-9]+$") {
        set $keel_to_https off;
    }
    if ($keel_to_https = on) {
        return 301 https://$host$request_uri;
    }
"#;

const OWN_COOKIE: &str = r#"    if ($keel_cookie ~ "^(?:(.*?); *__Host-(?:Http-)?keel_(?:session|mail_known|mail)=[^;]*(.*)|__Host-(?:Http-)?keel_(?:session|mail_known|mail)=[^;]*(?:; *)?(.*))$") {
        set $keel_cookie "$1$2$3";
    }
"#;

const COOKIES_LEFT: &str = r#"    if ($keel_cookie ~ "(?:^|; *)__Host-(?:Http-)?keel_(?:session|mail_known|mail)=") {
        set $keel_cookie "";
    }
"#;

fn block(site: &Site, tls: &str, acme: &str, port: u16) -> String {
    let home = site.home("alice").display().to_string();
    let (set, to_https) = if tls.is_empty() {
        ("", "")
    } else {
        ("    set $keel_to_https on;\n", TO_HTTPS)
    };
    let own = OWN_COOKIE.repeat(4);
    format!(
        r#"server {{
    listen 80;
    listen [::]:80;
{tls}    server_name {DOMAIN} {ALIAS};
{set}    disable_symlinks if_not_owner from={home};
    set $keel_cookie $http_cookie;
{own}{COOKIES_LEFT}    client_max_body_size 100m;
    set $keel_upgrade "";
    set $keel_connection close;
    if ($http_upgrade ~* "^websocket$") {{
        set $keel_upgrade websocket;
        set $keel_connection upgrade;
    }}
{to_https}
    location ~ "^/\.well-known/acme-challenge/([-_A-Za-z0-9]+)$" {{
        default_type text/plain;
        disable_symlinks off;
        alias {acme}/keel-panel-$1;
    }}

    location / {{
        proxy_pass http://127.0.0.1:{port};
        proxy_http_version 1.1;
        proxy_read_timeout 300s;
        proxy_set_header Host $host;
        proxy_set_header Cookie $keel_cookie;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-Port $server_port;
        proxy_set_header X-Forwarded-Prefix "";
        proxy_set_header X-Forwarded-Server "";
        proxy_set_header X-Forwarded-Ssl "";
        proxy_set_header X-Forwarded-Scheme "";
        proxy_set_header X-Forwarded-Protocol "";
        proxy_set_header X-Url-Scheme "";
        proxy_set_header Front-End-Https "";
        proxy_set_header X-Client-IP "";
        proxy_set_header True-Client-IP "";
        proxy_set_header CF-Connecting-IP "";
        proxy_set_header X-Cluster-Client-IP "";
        proxy_set_header Fastly-Client-IP "";
        proxy_set_header X-Original-URL "";
        proxy_set_header X-Rewrite-URL "";
        proxy_set_header Proxy "";
        proxy_set_header Forwarded "";
        proxy_set_header Upgrade $keel_upgrade;
        proxy_set_header Connection $keel_connection;
    }}
}}
"#
    )
}

#[tokio::test]
async fn neither_a_person_nor_a_token_publishes_moves_or_withdraws_a_site() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = published(&harness).await;
    let mut token = harness.principal(Who::A1).clone();
    token.scope = Scope::Functions(vec![
        PUBLISH.to_owned(),
        RETARGET.to_owned(),
        UNPUBLISH.to_owned(),
    ]);
    let mut socket = harness.principal(Who::Owner).clone();
    socket.via = Via::Socket;
    let another = with(
        with(application(&harness), "domain", json!("other.example")),
        "aliases",
        json!([]),
    );
    for (func, params) in [
        (PUBLISH, another),
        (
            RETARGET,
            json!({ "id": id, "origin": ORIGIN, "target": "http://127.0.0.1:4000" }),
        ),
        (UNPUBLISH, json!({ "id": id, "origin": ORIGIN })),
        (ADMITTED, json!({ "targets": [TARGET] })),
    ] {
        for principal in [
            harness.principal(Who::A1),
            harness.principal(Who::Owner),
            &token,
            &socket,
        ] {
            let refused = harness
                .call_as_principal(principal, func, params.clone())
                .await;
            let error = refused.error().expect("only a module may call it");
            assert_eq!(error.code, ErrorCode::Forbidden, "{func}: {error:?}");
            assert_eq!(error.key, "keel.error.internal_only", "{func}");
        }
    }
    assert_eq!(
        rows(&harness, "SELECT domain || ' ' || target FROM hosting_site").await,
        [format!("{DOMAIN} {TARGET}")]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_published_site_forwards_follows_its_application_and_keeps_its_address_through_an_edit() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = published(&harness).await;
    let acme = "/var/lib/keel-panel-acme";
    assert_eq!(served(&site), block(&site, "", acme, 3000));
    assert!(!served(&site).contains("return 404;"));

    let again = module(&harness, PUBLISH, application(&harness)).await;
    assert_eq!(data(&again)["id"], json!(id));
    for (field, value) in [
        ("target", json!("http://127.0.0.1:4000")),
        ("origin", json!("containers:other")),
        ("aliases", json!([])),
    ] {
        let taken = module(&harness, PUBLISH, with(application(&harness), field, value)).await;
        assert_eq!(
            only_field(&taken).key.as_deref(),
            Some("hosting.site.error.exists"),
            "{field}"
        );
    }

    let listed = harness.call(Who::A1, LIST, json!({})).await;
    let row = &data(&listed)["data"][0];
    assert_eq!(row["target"], json!(TARGET));
    assert_eq!(row["php"], json!(null));
    assert!(row.get("origin").is_none(), "{row}");

    for (field, value) in [
        ("target", json!("http://127.0.0.1:5000")),
        ("php", json!("8.4")),
    ] {
        let refused = harness
            .call(Who::A1, EDIT, with(json!({ "id": id }), field, value))
            .await;
        assert_eq!(only_field(&refused).path, field);
    }
    let edited = harness
        .call(
            Who::A1,
            EDIT,
            json!({ "id": id, "target": TARGET, "aliases": ["new.example.net"] }),
        )
        .await;
    assert_eq!(data(&edited)["target"], json!(TARGET));
    stands(&harness, &id, "active").await;
    assert_eq!(
        served(&site),
        block(&site, "", acme, 3000).replace(ALIAS, "new.example.net")
    );

    let foreign = module(
        &harness,
        RETARGET,
        json!({ "id": id, "origin": "containers:other", "target": "http://127.0.0.1:4000" }),
    )
    .await;
    assert_eq!(
        foreign.error().expect("another application").code,
        ErrorCode::NotFound
    );
    let moved = module(
        &harness,
        RETARGET,
        json!({ "id": id, "origin": ORIGIN, "target": "http://127.0.0.1:4000" }),
    )
    .await;
    assert_eq!(data(&moved)["target"], json!("http://127.0.0.1:4000"));
    stands(&harness, &id, "active").await;
    assert_eq!(
        served(&site),
        block(&site, "", acme, 4000).replace(ALIAS, "new.example.net")
    );

    let withdrawn = module(&harness, UNPUBLISH, json!({ "id": id, "origin": ORIGIN })).await;
    assert_eq!(*data(&withdrawn), json!({ "state": "removing" }));
    gone(&harness, &site).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_site_is_published_only_to_a_near_address_for_a_user_of_the_account_and_inside_the_limit()
{
    let site = Site::new();
    let harness = panel(&site).await;
    let alone = module(&harness, PUBLISH, application(&harness)).await;
    assert_eq!(
        only_field(&alone).key.as_deref(),
        Some("hosting.site.error.publisher")
    );
    let carol = hosted(&harness, Who::A2, "carol").await;
    let foreign = module(
        &harness,
        PUBLISH,
        with(application(&harness), "user", json!(carol)),
    )
    .await;
    assert_eq!(
        only_field(&foreign).key.as_deref(),
        Some("hosting.site.error.user")
    );
    let elsewhere = module(
        &harness,
        PUBLISH,
        with(
            application(&harness),
            "account",
            json!(harness.fixtures().accounts.a2),
        ),
    )
    .await;
    assert!(elsewhere.error().is_some(), "{:?}", elsewhere.data());

    let id = published(&harness).await;
    for target in [
        "http://8.8.8.8:3000",
        "http://169.254.169.254:8080",
        "http://localhost:3000",
        "https://127.0.0.1:3000",
        "http://127.0.0.1:1500",
        "http://127.0.0.1:5432",
    ] {
        for (func, params) in [
            (
                PUBLISH,
                with(application(&harness), "target", json!(target)),
            ),
            (
                RETARGET,
                json!({ "id": id, "origin": ORIGIN, "target": target }),
            ),
        ] {
            let field = only_field(&module(&harness, func, params).await);
            assert_eq!(field.path, "target", "{target}");
            assert_eq!(field.key.as_deref(), Some(TARGET_REFUSED), "{target}");
        }
    }

    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'hosting.site.max', '1'::jsonb)",
            [harness.fixtures().accounts.a1.to_string().into()],
        ))
        .await
        .expect("the limit of one site");
    let again = module(&harness, PUBLISH, application(&harness)).await;
    assert_eq!(data(&again)["id"], json!(id));
    let over = module(
        &harness,
        PUBLISH,
        with(
            with(application(&harness), "domain", json!("two.example")),
            "aliases",
            json!([]),
        ),
    )
    .await;
    assert_eq!(
        over.error().expect("the second site").code,
        ErrorCode::LimitExceeded
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_module_asks_which_addresses_a_site_may_forward_to_before_it_publishes() {
    let site = Site::new();
    let harness = panel(&site).await;
    let asked = json!({ "targets": [
        TARGET,
        "http://127.0.0.1:3306",
        "http://0.0.0.0:3000",
        "http://127.0.0.1:80",
        "http://127.0.0.1:8080",
    ] });
    let reply = module(&harness, ADMITTED, asked).await;
    assert_eq!(
        data(&reply)["targets"],
        json!([TARGET, "http://127.0.0.1:8080"])
    );
    let many = module(&harness, ADMITTED, json!({ "targets": vec![TARGET; 101] })).await;
    assert_eq!(only_field(&many).path, "targets");
    harness.finish().await;
}

#[tokio::test]
async fn an_ordinary_site_never_becomes_a_forwarding_one() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = hosted(&harness, Who::A1, "alice").await;
    let reply = harness
        .call(
            Who::A1,
            "hosting.site.create",
            json!({ "user": alice, "domain": DOMAIN, "target": TARGET, "origin": ORIGIN }),
        )
        .await;
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    stands(&harness, &id, "active").await;
    let edited = harness
        .call(Who::A1, EDIT, json!({ "id": id, "target": TARGET }))
        .await;
    assert_eq!(
        only_field(&edited).key.as_deref(),
        Some("hosting.site.error.target_fixed")
    );
    let moved = module(
        &harness,
        RETARGET,
        json!({ "id": id, "origin": ORIGIN, "target": TARGET }),
    )
    .await;
    assert_eq!(
        moved.error().expect("an ordinary site").code,
        ErrorCode::NotFound
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT count(*)::text FROM hosting_site WHERE target IS NULL AND origin IS NULL"
        )
        .await,
        ["1"]
    );
    assert!(!served(&site).contains("proxy_pass"));
    harness.finish().await;
}

#[tokio::test]
async fn the_agent_and_the_renderer_refuse_an_address_that_was_never_checked() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = published(&harness).await;
    let before = served(&site);

    let executor = harness
        .registry()
        .services()
        .get::<dyn HostExecutor>()
        .expect("the host module provides the executor");
    let host = executor.on(Origin::installation("panel", "a-panel-taken-over"));
    for (address, port) in [("8.8.8.8", 3000), ("127.0.0.1", 5432), ("127.0.0.1", 1500)] {
        let refused = host
            .template("panel/nginx-site.conf.j2")
            .vars(&json!({
                "domain": DOMAIN,
                "aliases": [],
                "home": site.home("alice").display().to_string(),
                "root": site.home("alice").display().to_string(),
                "socket": null,
                "suspended": false,
                "target": { "address": address, "port": port, "own_body": false },
                "acme": null,
                "tls": null,
                "custom": [],
            }))
            .dest("vhosts", &format!("keel-panel-{DOMAIN}.conf"))
            .mode("0644")
            .validate("nginx.test")
            .reload("nginx")
            .apply()
            .await
            .expect_err("the agent refuses the address");
        assert_eq!(
            refused.key(),
            "host.error.render_failed",
            "{address}:{port}"
        );
        assert_eq!(served(&site), before);
    }

    harness
        .db()
        .execute(Statement::from_string(
            DbBackend::Postgres,
            "UPDATE hosting_site SET target = 'http://127.0.0.1:5432'",
        ))
        .await
        .expect("a row written past the panel");
    let edited = harness
        .call(Who::A1, EDIT, json!({ "id": id, "aliases": [] }))
        .await;
    data(&edited);
    stands(&harness, &id, "error").await;
    assert_eq!(
        rows(&harness, "SELECT error FROM hosting_site").await,
        [TARGET_REFUSED]
    );
    assert_eq!(served(&site), before);
    harness.finish().await;
}

#[tokio::test]
async fn a_published_site_takes_a_certificate_and_own_lines_and_is_refused_while_suspended() {
    let site = Site::new();
    let acme = site.path("acme").display().to_string();
    let harness = with_certificates(&site, composed(&site)).boot().await;
    let id = published(&harness).await;
    let stem = certified(&harness, &site, &id).await;
    let certs = site.path("certs").display().to_string();
    let tls = format!(
        "    listen 443 ssl;\n    listen [::]:443 ssl;\n    ssl_certificate {certs}/{stem}.crt;\n    ssl_certificate_key {certs}/{stem}.key;\n"
    );
    assert_eq!(served(&site), block(&site, &tls, &acme, 3000));

    let set = "hosting.site.config.set";
    let forwarded = harness
        .call(
            Who::Admin,
            set,
            json!({ "id": id, "server": "location /x {\n    proxy_pass http://127.0.0.1:5432;\n}\n" }),
        )
        .await;
    assert_eq!(only_field(&forwarded).path, "server");
    let line = "client_max_body_size 64m;";
    data(
        &harness
            .call(Who::Admin, set, json!({ "id": id, "server": line }))
            .await,
    );
    eventually("the own line is served", async || {
        served(&site).contains(line)
    })
    .await;
    let own = block(&site, &tls, &acme, 3000)
        .replace("    client_max_body_size 100m;\n", "")
        .replace(TO_HTTPS, &format!("    {line}\n{TO_HTTPS}"));
    assert_eq!(served(&site), own);

    for (verb, refused) in [("suspend", true), ("resume", false)] {
        let changed = harness
            .call(
                Who::Reseller,
                &format!("keel.account.{verb}"),
                json!({ "id": harness.fixtures().accounts.a1 }),
            )
            .await;
        data(&changed);
        eventually(&format!("the site after {verb}"), async || {
            served(&site).contains("return 403;") == refused
        })
        .await;
        let vhost = served(&site);
        assert_eq!(vhost.contains("proxy_pass"), !refused, "{vhost}");
        assert!(vhost.contains("acme-challenge"), "{vhost}");
        assert!(!vhost.contains("    root "), "{vhost}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_withdrawn_site_goes_only_after_its_block_forwards_nowhere_and_takes_all_it_had() {
    let site = Site::new();
    let harness = with_certificates(&site, composed(&site))
        .section(
            "hosting_backup",
            json!({ "archives_dir": site.path("backups").display().to_string() }),
        )
        .boot()
        .await;
    let id = published(&harness).await;
    certified(&harness, &site, &id).await;
    let ftp = harness
        .call(
            Who::A1,
            "hosting.ftp.create",
            json!({ "site": id, "name": "upload", "password": "correct horse battery" }),
        )
        .await;
    data(&ftp);
    let backup = harness
        .call(Who::A1, "hosting.backup.create", json!({ "site": id }))
        .await;
    data(&backup);
    eventually("the backup is taken", async || {
        rows(&harness, "SELECT state FROM hosting_backup").await == ["active"]
    })
    .await;
    let before = served(&site);

    site.break_check("nginx", true);
    let withdraw = json!({ "id": id, "origin": ORIGIN });
    for _ in 0..2 {
        let withdrawn = module(&harness, UNPUBLISH, withdraw.clone()).await;
        assert_eq!(*data(&withdrawn), json!({ "state": "removing" }));
        stuck(&harness).await;
    }
    eventually("the refused block is put back", async || {
        served(&site) == before
    })
    .await;
    assert_eq!(files(&site.path("certs")), 2);
    assert_eq!(count(&harness, "hosting_certificate").await, "1");
    for (func, params) in [
        (PUBLISH, application(&harness)),
        (
            RETARGET,
            json!({ "id": id, "origin": ORIGIN, "target": TARGET }),
        ),
    ] {
        let refused = module(&harness, func, params).await;
        assert_eq!(
            refused.error().expect("the site is going").key,
            REMOVING,
            "{func}"
        );
    }
    let edited = harness
        .call(Who::A1, EDIT, json!({ "id": id, "aliases": [] }))
        .await;
    assert_eq!(edited.error().expect("the site is going").key, REMOVING);
    run_job(&harness, POLL_JOB).await;
    assert_eq!(rows(&harness, STUCK).await, [DOMAIN]);

    site.break_check("nginx", false);
    let again = module(&harness, UNPUBLISH, withdraw).await;
    assert!(
        again
            .error()
            .is_none_or(|error| error.code == ErrorCode::NotFound),
        "{:?}",
        again.error()
    );
    gone(&harness, &site).await;
    run_job(&harness, POLL_JOB).await;
    assert!(rows(&harness, STUCK).await.is_empty());
    for table in ["hosting_certificate", "hosting_ftp_user", "hosting_backup"] {
        assert_eq!(count(&harness, table).await, "0", "{table}");
    }
    eventually(
        "the files of the certificate and the backup go",
        async || files(&site.path("certs")) == 0 && files(&site.path("backups")) == 0,
    )
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_site_deleted_while_the_agent_is_away_goes_after_the_next_start() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = published(&harness).await;
    let before = served(&site);
    let socket = harness.agent_socket().expect("the socket of the agent");
    fs::remove_file(&socket).expect("the agent is out of reach");
    fs::create_dir(&socket).expect("the agent cannot bind its socket again");
    let deleted = harness
        .call(Who::A1, "hosting.site.delete", json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    stuck(&harness).await;
    assert_eq!(served(&site), before);

    let database = harness.stop().await;
    let harness = composed(&site).database(database).boot().await;
    gone(&harness, &site).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_published_site_goes_though_its_hosting_user_is_in_error() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = published(&harness).await;
    let taken = "UPDATE hosting_user SET state = 'error', error = 'hosting.user.error.taken', on_host = false RETURNING id";
    assert_eq!(rows(&harness, taken).await.len(), 1);
    let deleted = harness
        .call(Who::A1, "hosting.site.delete", json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    gone(&harness, &site).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_account_is_deleted_only_after_its_sites_forward_nowhere() {
    let site = Site::new();
    let harness = with_certificates(&site, composed(&site)).boot().await;
    let id = published(&harness).await;
    certified(&harness, &site, &id).await;
    let before = served(&site);

    site.break_check("nginx", true);
    assert_eq!(account_deleted(&harness).await, TaskState::Failed);
    stuck(&harness).await;
    eventually("the refused block is put back", async || {
        served(&site) == before
    })
    .await;
    assert_eq!(files(&site.path("certs")), 2);

    site.break_check("nginx", false);
    assert_eq!(account_deleted(&harness).await, TaskState::Done);
    gone(&harness, &site).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_site_moved_while_its_block_is_checked_is_not_active_before_it_has_the_new_address() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = published(&harness).await;
    site.hold("nginx");
    let edited = harness
        .call(Who::A1, EDIT, json!({ "id": id, "aliases": [] }))
        .await;
    data(&edited);
    eventually("the block of the old address is checked", async || {
        site.held("nginx")
    })
    .await;
    let seen = checks(&site);
    let moved = module(
        &harness,
        RETARGET,
        json!({ "id": id, "origin": ORIGIN, "target": "http://127.0.0.1:4000" }),
    )
    .await;
    data(&moved);
    site.pass_nginx_once();
    eventually("the next block is checked", async || checks(&site) > seen).await;
    let state = rows(&harness, "SELECT state FROM hosting_site").await;
    site.release("nginx");
    assert_eq!(state, ["pending"]);
    stands(&harness, &id, "active").await;
    assert!(served(&site).contains("proxy_pass http://127.0.0.1:4000;"));
    harness.finish().await;
}

#[tokio::test]
async fn a_repeat_makes_what_is_asked_for_the_first_time_and_redraws_a_site_in_error() {
    let site = Site::new();
    let harness = with_certificates(&site, with_dns(&site)).boot().await;
    data(
        &harness
            .call(
                Who::Admin,
                "settings.set",
                json!({ "key": "hosting.certificate.directory", "value": NOWHERE }),
            )
            .await,
    );
    let id = published(&harness).await;
    for table in ["dns_zone", "hosting_certificate"] {
        assert_eq!(count(&harness, table).await, "0", "{table}");
    }
    let asked = with(
        with(application(&harness), "dnsZone", json!(true)),
        "letsEncrypt",
        json!(true),
    );
    for _ in 0..2 {
        let again = module(&harness, PUBLISH, asked.clone()).await;
        assert_eq!(data(&again)["id"], json!(id));
    }
    assert_eq!(rows(&harness, "SELECT name FROM dns_zone").await, [DOMAIN]);
    assert_eq!(
        rows(&harness, "SELECT site_id FROM hosting_certificate").await,
        [id.as_str()]
    );
    let first = with(
        with(asked, "domain", json!("two.example")),
        "aliases",
        json!([]),
    );
    let second = module(&harness, PUBLISH, first).await;
    let second = data(&second)["id"].as_str().expect("an id").to_owned();
    assert_eq!(
        rows(
            &harness,
            &format!(
                "SELECT z.name FROM dns_zone z, hosting_certificate c WHERE z.name = 'two.example' AND c.site_id = '{second}'"
            )
        )
        .await,
        ["two.example"]
    );
    stands(&harness, &second, "active").await;
    stands(&harness, &id, "active").await;
    eventually("both orders end without an answer", async || {
        rows(&harness, "SELECT DISTINCT state FROM hosting_certificate").await == ["error"]
    })
    .await;

    site.break_check("nginx", true);
    let edited = harness
        .call(Who::A1, EDIT, json!({ "id": id, "aliases": [ALIAS] }))
        .await;
    data(&edited);
    stands(&harness, &id, "error").await;
    site.break_check("nginx", false);
    let redrawn = module(&harness, PUBLISH, application(&harness)).await;
    assert_eq!(data(&redrawn)["state"], json!("pending"));
    stands(&harness, &id, "active").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_suspended_site_is_moved_without_forwarding_until_it_is_resumed() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = published(&harness).await;
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let switch = async |verb: &str| {
        let reply = harness
            .call(
                Who::Reseller,
                &format!("keel.account.{verb}"),
                account.clone(),
            )
            .await;
        data(&reply);
    };
    switch("suspend").await;
    eventually("the suspended site is refused", async || {
        served(&site).contains("return 403;")
    })
    .await;
    stands(&harness, &id, "active").await;
    let moved = module_for(
        &harness,
        Who::Reseller,
        RETARGET,
        json!({ "id": id, "origin": ORIGIN, "target": "http://127.0.0.1:4000" }),
    )
    .await;
    data(&moved);
    stands(&harness, &id, "active").await;
    assert!(served(&site).contains("return 403;"));
    assert!(!served(&site).contains("proxy_pass"));
    switch("resume").await;
    eventually("the site forwards to the new address", async || {
        served(&site).contains("proxy_pass http://127.0.0.1:4000;")
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_block_that_is_already_there_is_loaded_before_the_site_counts_as_moved() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = published(&harness).await;
    let acme = "/var/lib/keel-panel-acme";
    fs::write(site.vhost(DOMAIN), block(&site, "", acme, 4000))
        .expect("the block an agent wrote before it was killed");
    let reload = "systemctl reload nginx";
    let before = called(&site, reload);
    let moved = module(
        &harness,
        RETARGET,
        json!({ "id": id, "origin": ORIGIN, "target": "http://127.0.0.1:4000" }),
    )
    .await;
    data(&moved);
    stands(&harness, &id, "active").await;
    assert_eq!(served(&site), block(&site, "", acme, 4000));
    assert_eq!(called(&site, reload), before + 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_site_whose_write_is_lost_is_tried_again_and_keeps_no_other_waiting() {
    let site = Site::new();
    let harness = panel(&site).await;
    let first = published(&harness).await;
    let second = another(&harness, "two.example").await;
    harness
        .db()
        .execute_unprepared(REFUSE_ONCE)
        .await
        .expect("a write that is refused once");
    let suspended = harness
        .call(
            Who::Reseller,
            "keel.account.suspend",
            json!({ "id": harness.fixtures().accounts.a1 }),
        )
        .await;
    data(&suspended);
    for (id, domain) in [(&second, "two.example"), (&first, DOMAIN)] {
        eventually(&format!("{domain} is refused"), async || {
            fs::read_to_string(site.vhost(domain)).is_ok_and(|text| text.contains("return 403;"))
        })
        .await;
        stands(&harness, id, "active").await;
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_repeat_takes_the_zone_the_account_has_and_refuses_one_of_another_account() {
    let site = Site::new();
    let harness = with_dns(&site).boot().await;
    hosted(&harness, Who::A1, "alice").await;
    for (who, domain) in [(Who::A1, "own.example"), (Who::A2, "foreign.example")] {
        let id = another(&harness, domain).await;
        let zone = harness
            .call(who, "dns.zone.create", json!({ "name": domain }))
            .await;
        data(&zone);
        let again = module(
            &harness,
            PUBLISH,
            with(plain(&harness, domain), "dnsZone", json!(true)),
        )
        .await;
        if who == Who::A1 {
            assert_eq!(data(&again)["id"], json!(id));
        } else {
            assert_eq!(
                only_field(&again).key.as_deref(),
                Some("dns.zone.error.exists")
            );
        }
    }
    assert_eq!(count(&harness, "dns_zone").await, "2");
    harness.finish().await;
}

async fn zone(harness: &Harness, who: Who, name: &str) -> String {
    let reply = harness
        .call(who, "dns.zone.create", json!({ "name": name }))
        .await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn record(harness: &Harness, zone: &str, kind: &str, name: &str, value: &str) {
    let params = json!({ "zone": zone, "type": kind, "name": name, "value": value });
    data(&harness.call(Who::A1, "dns.record.create", params).await);
}

fn reached(harness: &Harness, domain: &str) -> Value {
    with(
        with(plain(harness, domain), "ip", json!("192.0.2.1")),
        "ip6",
        json!("2001:db8::1"),
    )
}

#[tokio::test]
async fn a_published_site_gets_its_records_once_in_the_longest_zone_of_its_account() {
    let site = Site::new();
    let harness = with_dns(&site).boot().await;
    hosted(&harness, Who::A1, "alice").await;
    zone(&harness, Who::A1, "example.net").await;
    let nested = zone(&harness, Who::A1, "apps.example.net").await;
    record(&harness, &nested, "A", "@", "192.0.2.1").await;
    record(&harness, &nested, "NS", "@", "ns1.example.net").await;
    record(&harness, &nested, "TXT", "shop", "\"kept\"").await;
    let before = rows(&harness, RECORDS).await;
    let bare = another(&harness, "www.example.net").await;
    assert_eq!(rows(&harness, RECORDS).await, before);
    let again = module(&harness, PUBLISH, reached(&harness, "www.example.net")).await;
    assert_eq!(data(&again)["id"], json!(bare));
    assert_eq!(rows(&harness, RECORDS).await.len(), before.len() + 2);
    for (who, domain) in [
        (Who::A1, "shop.apps.example.net"),
        (Who::Admin, "Apps.Example.net"),
        (Who::A1, "www.example.net"),
    ] {
        for _ in 0..2 {
            let reply = module_for(&harness, who, PUBLISH, reached(&harness, domain)).await;
            data(&reply);
        }
    }
    assert_eq!(count(&harness, "hosting_site").await, "3");
    assert_eq!(
        rows(&harness, RECORDS).await,
        [
            "apps.example.net @ A 192.0.2.1",
            "apps.example.net @ AAAA 2001:db8::1",
            "apps.example.net @ NS ns1.example.net",
            "apps.example.net shop A 192.0.2.1",
            "apps.example.net shop AAAA 2001:db8::1",
            "apps.example.net shop TXT \"kept\"",
            "example.net www A 192.0.2.1",
            "example.net www AAAA 2001:db8::1",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_record_that_cannot_be_added_is_refused_on_the_domain_and_leaves_no_site() {
    let site = Site::new();
    let harness = with_dns(&site).boot().await;
    hosted(&harness, Who::A1, "alice").await;
    zone(&harness, Who::A2, "foreign.example").await;
    zone(&harness, Who::A2, "theirs.own.example").await;
    let own = zone(&harness, Who::A1, "own.example").await;
    record(&harness, &own, "A", "old", "192.0.2.9").await;
    record(&harness, &own, "AAAA", "six", "2001:db8::9").await;
    record(&harness, &own, "CNAME", "link", "example.net").await;
    record(&harness, &own, "NS", "sub", "ns1.example.net").await;
    let before = rows(&harness, RECORDS).await;
    let mut token = harness.principal(Who::Admin).clone();
    token.via = Via::Internal;
    token.scope = Scope::Functions(vec!["hosting.*".to_owned()]);
    for (domain, zone) in [
        ("shop.nowhere.example", None),
        ("shop.foreign.example", Some("foreign.example")),
        ("shop.theirs.own.example", Some("theirs.own.example")),
    ] {
        let wanted = reached(&harness, domain);
        for refused in [
            module(&harness, PUBLISH, wanted.clone()).await,
            harness
                .call_as_principal(&token, PUBLISH, wanted.clone())
                .await,
        ] {
            let field = only_field(&refused);
            assert_eq!(field.path, "domain", "{domain}");
            assert_eq!(field.key.as_deref(), Some(NO_ZONE), "{domain}");
            assert_eq!(json!(field.params), json!({ "name": domain }));
        }
        let refused = module_for(&harness, Who::Admin, PUBLISH, wanted).await;
        let field = only_field(&refused);
        assert_eq!(field.path, "domain", "{domain}");
        let (key, params) = match zone {
            Some(zone) => (
                ZONE_OF_ACCOUNT,
                json!({ "name": domain, "zone": zone, "account": "a2" }),
            ),
            None => (NO_ZONE, json!({ "name": domain })),
        };
        assert_eq!(field.key.as_deref(), Some(key), "{domain}");
        assert_eq!(json!(field.params), params);
    }
    let plain = plain(&harness, "shop.foreign.example");
    let refused = module_for(&harness, Who::Admin, PUBLISH, plain).await;
    assert_eq!(only_field(&refused).key.as_deref(), Some(ZONE_OF_ACCOUNT));
    for (domain, kind) in [
        ("old.own.example", "A"),
        ("six.own.example", "AAAA"),
        ("link.own.example", "CNAME"),
    ] {
        let refused = module(&harness, PUBLISH, reached(&harness, domain)).await;
        let field = only_field(&refused);
        assert_eq!(field.path, "domain", "{domain}");
        assert_eq!(field.key.as_deref(), Some(RECORD_TAKEN), "{domain}");
        assert_eq!(field.params["name"], json!(domain));
        assert_eq!(field.params["type"], json!(kind));
        assert!(!field.params.contains_key("value"), "{field:?}");
    }
    for domain in ["app.sub.own.example", "sub.own.example"] {
        let refused = module(&harness, PUBLISH, reached(&harness, domain)).await;
        let field = only_field(&refused);
        assert_eq!(field.path, "domain", "{domain}");
        assert_eq!(field.key.as_deref(), Some(DELEGATED), "{domain}");
        assert_eq!(field.params["name"], json!("sub.own.example"));
    }
    let both = with(reached(&harness, "new.example"), "dnsZone", json!(true));
    let refused = module(&harness, PUBLISH, both).await;
    let field = only_field(&refused);
    assert_eq!(field.path, "dnsZone");
    assert_eq!(
        field.key.as_deref(),
        Some("hosting.site.error.zone_and_address")
    );
    assert_eq!(count(&harness, "dns_zone").await, "3");
    assert_eq!(rows(&harness, RECORDS).await, before);
    assert_eq!(count(&harness, "hosting_site").await, "0");
    harness.finish().await;
}

#[tokio::test]
async fn without_keeldns_on_the_server_no_record_is_added_and_no_site_is_made() {
    let site = Site::new();
    let harness = panel(&site).await;
    hosted(&harness, Who::A1, "alice").await;
    let refused = module(&harness, PUBLISH, reached(&harness, "shop.example")).await;
    let field = only_field(&refused);
    assert_eq!(field.path, "domain");
    assert_eq!(field.key.as_deref(), Some("dns_peer.error.elsewhere"));
    assert_eq!(count(&harness, "hosting_site").await, "0");
    harness.finish().await;
}
