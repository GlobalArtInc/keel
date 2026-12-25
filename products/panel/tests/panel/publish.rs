use std::fs;

use keel::prelude::*;
use keel::sdk::chrono::{Datelike, Days};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{ErrorCode, FieldError, Scope, Via};
use keel_host::api::{HostExecutor, Origin};
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::support::{Site, composed, create, data, eventually, panel, rows, state_becomes};

const PUBLISH: &str = "hosting.site.publish";
const RETARGET: &str = "hosting.site.retarget";
const UNPUBLISH: &str = "hosting.site.unpublish";
const EDIT: &str = "hosting.site.edit";
const LIST: &str = "hosting.site.list";
const DOMAIN: &str = "app.example.net";
const ALIAS: &str = "www.app.example.net";
const ORIGIN: &str = "containers:web";
const TARGET: &str = "http://127.0.0.1:3000";
const TARGET_REFUSED: &str = "hosting.site.error.target";

async fn module(harness: &Harness, func: &str, params: Value) -> Reply {
    let mut principal = harness.principal(Who::A1).clone();
    principal.via = Via::Internal;
    harness.call_as_principal(&principal, func, params).await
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

fn block(site: &Site, tls: &str, acme: &str, port: u16) -> String {
    let home = site.home("alice").display().to_string();
    format!(
        r#"server {{
    listen 80;
    listen [::]:80;
{tls}    server_name {DOMAIN} {ALIAS};
    root {home}/{DOMAIN};
    disable_symlinks if_not_owner from={home};
    set $keel_upgrade "";
    set $keel_connection close;
    if ($http_upgrade ~* "^websocket$") {{
        set $keel_upgrade websocket;
        set $keel_connection upgrade;
    }}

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
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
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
    assert_eq!(data(&withdrawn)["deleted"], json!(1));
    eventually("the server block goes", async || {
        !site.vhost(DOMAIN).exists()
    })
    .await;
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
                "target": { "address": address, "port": port },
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
    let harness = composed(&site)
        .section(
            "hosting_certificate",
            json!({ "certs_dir": site.path("certs").display().to_string(), "challenges_dir": acme }),
        )
        .boot()
        .await;
    let id = published(&harness).await;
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
        served(&site).contains("listen 443 ssl;")
    })
    .await;
    stands(&harness, &id, "active").await;
    let stem = rows(&harness, "SELECT installed FROM hosting_certificate").await;
    let certs = site.path("certs").display().to_string();
    let tls = format!(
        "    listen 443 ssl;\n    listen [::]:443 ssl;\n    ssl_certificate {certs}/{0}.crt;\n    ssl_certificate_key {certs}/{0}.key;\n",
        stem[0]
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
    assert!(served(&site).contains("proxy_pass http://127.0.0.1:3000;"));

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
    }
    harness.finish().await;
}
