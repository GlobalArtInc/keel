use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Days, Duration, Utc};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::sdk::serde_json;
use keel::sdk::system::{Degradation, Features, SecretCipher};
use keel::types::{ErrorCode, Via};
use keel_testkit::license::Issuer;
use keel_testkit::{Answer, Builder, Harness, Reply, TestHttp, Who, tokio};

use keel_system::cron::api::Outcome;

use crate::support::{
    LIST as SECONDARIES, NAMESERVER, Site, create, data, dns, eventually, job_ends, peered, rows,
    run_job, run_poll, serving_as, state_becomes,
};

const TICK: &str = "dns.secondary.tick";
const LIST: &str = "dns.secondary.list";
const GET: &str = "dns.secondary.get";
const PAIR_CODE: &str = "dns.secondary.pair_code";
const CREATE: &str = "dns.secondary.create";
const ROTATE: &str = "dns.secondary.rotate";
const DELETE: &str = "dns.secondary.delete";
const PULL: &str = "dns.secondary.pull";
const EDIT: &str = "dns.secondary.edit";
const PEERS: &str = "dns.secondary.peers";
const ADD: &str = "dns.secondary.add";
const ADOPT: &str = "dns.secondary.adopt";
const UNADDRESSED: &str = "dns.secondary.unaddressed";
const LINK_URL: &str = "https://198.51.100.9:8443";
const LINK_ADDRESS: &str = "198.51.100.9";
const FEATURE: &str = "dns.secondary";
const PEER_CREATE: &str = "peer.create";
const PEER_DELETE: &str = "peer.delete";
const SECONDARY: &str = "ns2.example.net";
const ADDRESS: &str = "198.51.100.7";
const MOVED: &str = "203.0.113.70";
const ALGORITHM: &str = "hmac-sha256";

pub(crate) struct Primary {
    pub(crate) site: Site,
    pub(crate) harness: Harness,
    pub(crate) http: TestHttp,
}

pub(crate) struct Remote {
    pub(crate) harness: Harness,
    pub(crate) link: String,
    pub(crate) token: String,
    pub(crate) own: String,
}

impl Primary {
    pub(crate) async fn start() -> Self {
        Self::boot(|builder| builder).await
    }

    pub(crate) async fn boot(extra: impl FnOnce(Builder) -> Builder) -> Self {
        let site = Site::new();
        let harness = extra(peered(serving_as(&site, NAMESERVER))).boot().await;
        let http = harness.http().await;
        Self {
            site,
            harness,
            http,
        }
    }

    pub(crate) async fn pair(&self) -> Remote {
        self.pair_with(plain()).await
    }

    pub(crate) async fn pair_with(&self, remote: Builder) -> Remote {
        let issued = self.harness.call(Who::Admin, PAIR_CODE, json!({})).await;
        let code = data(&issued)["code"].as_str().expect("a code").to_owned();
        self.pair_by(&code, remote).await
    }

    pub(crate) async fn invite(&self) -> String {
        let added = self.harness.call(Who::Admin, ADD, json!({})).await;
        data(&added)["code"].as_str().expect("a code").to_owned()
    }

    async fn invited(&self) -> Remote {
        let code = self.invite().await;
        self.pair_by(&code, plain()).await
    }

    async fn point(&self, remote: &Remote, url: &str) {
        self.execute(&format!(
            "UPDATE peer_product SET url = '{url}' WHERE id = '{}'",
            remote.link
        ))
        .await;
    }

    pub(crate) async fn pair_by(&self, code: &str, remote: Builder) -> Remote {
        let harness = remote.boot().await;
        let before = rows(&self.harness, "SELECT id FROM peer_product").await;
        let created = harness
            .call(
                Who::Admin,
                PEER_CREATE,
                json!({ "url": self.http.url(""), "code": code }),
            )
            .await;
        let remote_link = data(&created)["id"].as_str().expect("a link").to_owned();
        let link = rows(&self.harness, "SELECT id FROM peer_product")
            .await
            .into_iter()
            .find(|id| !before.contains(id))
            .expect("the primary keeps the new link");
        self.execute(&format!(
            "UPDATE peer_product SET products_json = '[\"dns\"]'::jsonb WHERE id = '{link}'"
        ))
        .await;
        let sealed = rows(
            &harness,
            &format!("SELECT outbound_token_enc FROM peer_product WHERE id = '{remote_link}'"),
        )
        .await;
        let cipher = harness
            .registry()
            .services()
            .get::<dyn SecretCipher>()
            .expect("the kernel seals with the data key");
        let token = String::from_utf8(cipher.open(&sealed[0]).expect("the data key opens it"))
            .expect("a token");
        Remote {
            harness,
            link,
            token,
            own: remote_link,
        }
    }

    pub(crate) async fn register(
        &self,
        remote: &Remote,
        nameserver: &str,
        address: &str,
    ) -> String {
        let created = self
            .harness
            .call(
                Who::Admin,
                CREATE,
                json!({ "peer": remote.link, "nameserver": nameserver, "addresses": [address] }),
            )
            .await;
        data(&created)["id"].as_str().expect("an id").to_owned()
    }

    pub(crate) async fn pull(&self, remote: &Remote, params: Value) -> Answer {
        self.call_with(&remote.token, PULL, params).await
    }

    async fn call_with(&self, token: &str, func: &str, params: Value) -> Answer {
        let bearer = format!("Bearer {token}");
        self.http
            .request(
                "POST",
                &format!("/api/v1/call/{func}"),
                &[
                    ("authorization", bearer.as_str()),
                    ("content-type", "application/json"),
                ],
                Some(&params.to_string()),
            )
            .await
    }

    pub(crate) async fn execute(&self, sql: &str) {
        self.harness
            .db()
            .execute(Statement::from_string(DbBackend::Postgres, sql))
            .await
            .expect("the statement runs");
    }

    pub(crate) async fn zone(&self, who: Who, name: &str) -> String {
        let id = create(&self.harness, who, name).await;
        state_becomes(&self.harness, &id, "active").await;
        id
    }

    fn include(&self, zone: &str) -> String {
        fs::read_to_string(self.site.include(zone)).expect("the include")
    }

    fn nameservers(&self, zone: &str) -> Vec<String> {
        fs::read_to_string(self.site.zone_file(zone))
            .expect("the zone file")
            .lines()
            .filter(|line| line.starts_with("@ IN NS "))
            .map(str::to_owned)
            .collect()
    }

    fn key_line(&self, key: &str) -> String {
        fs::read_to_string(self.site.key_file(key)).unwrap_or_default()
    }

    pub(crate) async fn finish(self, remotes: Vec<Remote>) {
        self.http.stop().await.expect("the server stops");
        for remote in remotes {
            remote.harness.finish().await;
        }
        self.harness.finish().await;
    }
}

pub(crate) fn plain() -> Builder {
    peered(
        Harness::new()
            .module(&keel_system::cron::MODULE)
            .module(&keel_system::notify::MODULE),
    )
}

pub(crate) async fn problems(harness: &Harness, key: &str) -> Vec<Value> {
    run_poll(harness).await;
    rows(
        harness,
        &format!(
            "SELECT params_json::text FROM notify_problem \
             WHERE key = '{key}' AND cleared_at IS NULL ORDER BY subject"
        ),
    )
    .await
    .iter()
    .map(|row| serde_json::from_str(row).expect("a problem"))
    .collect()
}

pub(crate) async fn count(harness: &Harness, sql: &str) -> String {
    rows(harness, &format!("SELECT count(*)::text FROM {sql}"))
        .await
        .remove(0)
}

pub(crate) fn pulled(answer: &Answer) -> Value {
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.json()["data"].clone()
}

pub(crate) fn refused(answer: &Answer, status: u16, key: &str) {
    assert_eq!(answer.status, status, "{}", answer.body);
    assert_eq!(answer.json()["error"]["key"], json!(key), "{}", answer.body);
}

pub(crate) fn field_error(reply: &Reply, code: ErrorCode, path: &str, key: &str) {
    let error = reply.error().unwrap_or_else(|| panic!("{reply:?}"));
    assert_eq!(error.code, code, "{reply:?}");
    let field = error
        .fields
        .iter()
        .find(|field| field.path == path)
        .unwrap_or_else(|| panic!("no field {path} in {reply:?}"));
    assert_eq!(field.key.as_deref(), Some(key), "{reply:?}");
}

fn key_of(secondary: &str) -> String {
    format!("keel-{}", secondary.to_ascii_lowercase())
}

fn key_text(name: &str, secret: &str) -> String {
    format!("key \"{name}\" {{ algorithm {ALGORITHM}; secret \"{secret}\"; }};\n")
}

fn open_include(site: &Site, zone: &str) -> String {
    format!(
        "zone \"{zone}\" {{\n    type primary;\n    file \"{}\";\n    allow-transfer {{ \"{SECONDARIES}\"; }};\n    notify explicit;\n    also-notify {{ \"{SECONDARIES}\"; }};\n}};\n",
        site.zone_file(zone).display()
    )
}

fn closed_include(site: &Site, zone: &str) -> String {
    format!(
        "zone \"{zone}\" {{\n    type primary;\n    file \"{}\";\n    allow-transfer {{ none; }};\n}};\n",
        site.zone_file(zone).display()
    )
}

async fn serial(harness: &Harness, id: &str) -> String {
    rows(
        harness,
        &format!("SELECT serial::text FROM dns_zone WHERE id = '{id}'"),
    )
    .await
    .remove(0)
}

pub(crate) async fn secret_of(primary: &Primary, remote: &Remote) -> String {
    let pull = pulled(&primary.pull(remote, json!({})).await);
    pull["key"]["secret"].as_str().expect("a secret").to_owned()
}

pub(crate) async fn carried(harness: &Harness, text: &str) -> Vec<String> {
    let tables = rows(
        harness,
        "SELECT table_name FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'",
    )
    .await;
    assert!(
        tables.iter().any(|table| table == "audit_call"),
        "{tables:?}"
    );
    let mut carrying = Vec::new();
    for table in tables {
        let found = rows(
            harness,
            &format!(
                "SELECT count(*)::text FROM \"{table}\" t WHERE position('{text}' in t::text) > 0"
            ),
        )
        .await;
        if found != ["0"] {
            carrying.push(table);
        }
    }
    carrying
}

#[tokio::test]
async fn the_pair_code_of_a_secondary_grants_the_pull_alone() {
    let primary = Primary::start().await;
    let issued = primary
        .harness
        .call(Who::Admin, PAIR_CODE, json!({ "ttl": 120 }))
        .await;
    let code = data(&issued);
    assert!(
        code["code"]
            .as_str()
            .is_some_and(|code| code.starts_with("PAIR-"))
    );
    assert!(code["expiresAt"].is_string());
    let issued_code = code["code"].as_str().expect("a code").to_owned();
    eventually("the audit of the code", async || {
        rows(
            &primary.harness,
            "SELECT count(*)::text FROM audit_call WHERE function = 'dns.secondary.pair_code'",
        )
        .await
            == ["1"]
    })
    .await;
    assert_eq!(
        carried(&primary.harness, &issued_code).await,
        Vec::<String>::new()
    );
    let refused_code = primary.harness.call(Who::A1, PAIR_CODE, json!({})).await;
    assert_eq!(refused_code.status(), 403, "{refused_code:?}");

    let remote = primary.pair().await;
    let granted = rows(
        &primary.harness,
        &format!(
            "SELECT inbound_scopes_json::text FROM peer_product WHERE id = '{}'",
            remote.link
        ),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&granted[0]).expect("the grant"),
        json!({ "level": "service", "functions": [PULL], "onBehalf": false })
    );
    refused(
        &primary.pull(&remote, json!({})).await,
        404,
        "dns.secondary.error.unknown",
    );
    for func in ["dns.zone.list", LIST, PAIR_CODE, "auth.token.list"] {
        let answer = primary.call_with(&remote.token, func, json!({})).await;
        assert_eq!(answer.status, 403, "{func}: {}", answer.body);
    }
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_secondary_needs_an_active_link_offering_dns() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let attempt = |peer: String, nameserver: &str, addresses: Value| json!({ "peer": peer, "nameserver": nameserver, "addresses": addresses });

    let gone = primary
        .harness
        .call(
            Who::Admin,
            CREATE,
            attempt(Id::generate().to_string(), SECONDARY, json!([ADDRESS])),
        )
        .await;
    field_error(
        &gone,
        ErrorCode::Validation,
        "peer",
        "dns.secondary.error.peer",
    );
    primary
        .execute(&format!(
            "UPDATE peer_product SET products_json = '[\"panel\"]'::jsonb WHERE id = '{}'",
            remote.link
        ))
        .await;
    let panel = primary
        .harness
        .call(
            Who::Admin,
            CREATE,
            attempt(remote.link.clone(), SECONDARY, json!([ADDRESS])),
        )
        .await;
    field_error(
        &panel,
        ErrorCode::Validation,
        "peer",
        "dns.secondary.error.peer",
    );
    primary
        .execute(&format!(
            "UPDATE peer_product SET products_json = '[\"dns\"]'::jsonb WHERE id = '{}'",
            remote.link
        ))
        .await;

    for nameserver in [NAMESERVER, "NS1.EXAMPLE.NET"] {
        let own = primary
            .harness
            .call(
                Who::Admin,
                CREATE,
                attempt(remote.link.clone(), nameserver, json!([ADDRESS])),
            )
            .await;
        field_error(
            &own,
            ErrorCode::Validation,
            "nameserver",
            "dns.secondary.error.nameserver",
        );
    }
    for (address, path) in [("127.0.0.1", "addresses[0]"), ("0.0.0.0", "addresses[0]")] {
        let unusable = primary
            .harness
            .call(
                Who::Admin,
                CREATE,
                attempt(remote.link.clone(), SECONDARY, json!([address])),
            )
            .await;
        field_error(
            &unusable,
            ErrorCode::Validation,
            path,
            "dns.secondary.error.address",
        );
    }
    let twice = primary
        .harness
        .call(
            Who::Admin,
            CREATE,
            attempt(remote.link.clone(), SECONDARY, json!([ADDRESS, ADDRESS])),
        )
        .await;
    field_error(
        &twice,
        ErrorCode::Validation,
        "addresses[1]",
        "dns.secondary.error.address",
    );
    let nowhere = primary
        .harness
        .call(
            Who::Admin,
            CREATE,
            attempt(remote.link.clone(), "nowhere.invalid", json!([])),
        )
        .await;
    field_error(
        &nowhere,
        ErrorCode::Validation,
        "nameserver",
        "dns.secondary.error.unresolved",
    );
    let user = primary
        .harness
        .call(
            Who::A1,
            CREATE,
            attempt(remote.link.clone(), SECONDARY, json!([ADDRESS])),
        )
        .await;
    assert_eq!(user.status(), 403, "{user:?}");
    assert_eq!(
        rows(&primary.harness, "SELECT count(*)::text FROM dns_secondary").await,
        ["0"]
    );

    let id = primary.register(&remote, "NS2.Example.NET", ADDRESS).await;
    let again = primary
        .harness
        .call(
            Who::Admin,
            CREATE,
            attempt(remote.link.clone(), "ns3.example.net", json!([ADDRESS])),
        )
        .await;
    field_error(
        &again,
        ErrorCode::Validation,
        "peer",
        "dns.secondary.error.exists",
    );
    let other = primary.pair().await;
    let taken = primary
        .harness
        .call(
            Who::Admin,
            CREATE,
            attempt(other.link.clone(), SECONDARY, json!([ADDRESS])),
        )
        .await;
    field_error(
        &taken,
        ErrorCode::Validation,
        "nameserver",
        "dns.secondary.error.nameserver",
    );
    let got = primary
        .harness
        .call(Who::Admin, GET, json!({ "id": id }))
        .await;
    let got = data(&got);
    assert_eq!(got["nameserver"], SECONDARY);
    assert_eq!(got["addresses"], json!([ADDRESS]));
    assert_eq!(got["peer"], json!(remote.link));
    assert_eq!(got["url"], Value::Null);
    assert_eq!(got["state"], "active");
    primary.finish(vec![remote, other]).await;
}

#[tokio::test]
async fn every_zone_lists_the_secondary_in_ns_and_lets_its_key_transfer() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let before = primary.zone(Who::A1, "before.example").await;
    let serial_before = serial(&primary.harness, &before).await;

    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let key = key_of(&id);
    eventually("the key file", async || {
        primary
            .key_line(&key)
            .starts_with(&format!("key \"{key}\""))
    })
    .await;
    eventually("the index naming the key in the list", async || {
        primary.site.index()
            == primary
                .site
                .index_of(&[(&key, &[ADDRESS])], &["before.example"])
    })
    .await;
    assert_eq!(
        primary.include("before.example"),
        closed_include(&primary.site, "before.example")
    );

    run_job(&primary.harness, TICK).await;
    assert_ne!(serial(&primary.harness, &before).await, serial_before);
    let after = primary.zone(Who::Unrelated, "after.example").await;
    for zone in ["before.example", "after.example"] {
        assert_eq!(primary.include(zone), open_include(&primary.site, zone));
        assert_eq!(
            primary.nameservers(zone),
            [
                format!("@ IN NS {NAMESERVER}."),
                format!("@ IN NS {SECONDARY}.")
            ]
        );
        let file = fs::read_to_string(primary.site.zone_file(zone)).expect("the zone file");
        assert!(file.contains(&format!("@ IN SOA {NAMESERVER}. ")), "{file}");
    }
    let applied = serial(&primary.harness, &after).await;
    run_job(&primary.harness, TICK).await;
    assert_eq!(serial(&primary.harness, &after).await, applied);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn the_nameservers_function_answers_the_ns_set_of_a_rendered_zone_and_stays_internal() {
    let primary = Primary::start().await;
    let mut caller = primary.harness.principal(Who::Admin).clone();
    caller.via = keel::types::Via::Internal;
    let asked = async || {
        let reply = primary
            .harness
            .call_as_principal(&caller, "dns.zone.nameservers", json!({}))
            .await;
        data(&reply)["nameservers"].clone()
    };
    assert_eq!(asked().await, json!([NAMESERVER]));

    let remote = primary.pair().await;
    primary.register(&remote, SECONDARY, ADDRESS).await;
    primary.zone(Who::A1, "listed.example").await;
    eventually("the zone file naming the secondary", async || {
        primary.nameservers("listed.example").len() == 2
    })
    .await;
    let rendered: Vec<String> = primary
        .nameservers("listed.example")
        .iter()
        .map(|line| {
            line.trim_start_matches("@ IN NS ")
                .trim_end_matches('.')
                .to_owned()
        })
        .collect();
    assert_eq!(asked().await, json!(rendered));
    assert_eq!(rendered, [NAMESERVER, SECONDARY]);

    let answer = primary
        .http
        .post(Who::Admin, "/api/v1/call/dns.zone.nameservers", &json!({}))
        .await;
    assert_eq!(answer.status, 403, "{}", answer.body);
    assert_eq!(
        answer.json()["error"]["key"],
        json!("keel.error.internal_only")
    );
    let index = primary.http.get(Who::Admin, "/api/v1/functions").await;
    assert!(!index.body.contains("dns.zone.nameservers"));
    let direct = primary
        .harness
        .call(Who::Admin, "dns.zone.nameservers", json!({}))
        .await;
    assert_eq!(
        direct.error().map(|error| error.key.as_str()),
        Some("keel.error.internal_only")
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn the_index_lists_every_active_server_and_no_one_without_a_server() {
    let primary = Primary::start().await;
    primary.zone(Who::A1, "listed.example").await;
    assert_eq!(
        primary.site.index(),
        primary.site.index_of(&[], &["listed.example"])
    );
    let first = primary.pair().await;
    let second = primary.pair().await;
    let one = key_of(&primary.register(&first, SECONDARY, ADDRESS).await);
    let two = key_of(
        &primary
            .register(&second, "ns3.example.net", "2001:db8::9")
            .await,
    );
    let both = format!(
        "include \"{}\";\ninclude \"{}\";\nacl \"{SECONDARIES}\" {{ key \"{one}\"; key \"{two}\"; }};\nprimaries \"{SECONDARIES}\" {{ {ADDRESS} key \"{one}\"; 2001:db8::9 key \"{two}\"; }};\ninclude \"{}\";\n",
        primary.site.key_file(&one).display(),
        primary.site.key_file(&two).display(),
        primary.site.include("listed.example").display()
    );
    eventually("the index with both servers", async || {
        primary.site.index() == both
    })
    .await;
    assert_eq!(
        primary.site.index_of(
            &[(&one, &[ADDRESS]), (&two, &["2001:db8::9"])],
            &["listed.example"]
        ),
        both
    );
    primary.finish(vec![first, second]).await;
}

#[tokio::test]
async fn the_key_file_is_readable_by_root_and_bind_alone_and_no_answer_carries_the_secret() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    primary.zone(Who::A1, "keyed.example").await;
    let created = primary
        .harness
        .call(
            Who::Admin,
            CREATE,
            json!({ "peer": remote.link, "nameserver": SECONDARY, "addresses": [ADDRESS] }),
        )
        .await;
    let id = data(&created)["id"].as_str().expect("an id").to_owned();
    let key = key_of(&id);
    let secret = secret_of(&primary, &remote).await;
    assert_eq!(base64_len(&secret), 44);
    eventually("the key file", async || {
        primary.key_line(&key) == key_text(&key, &secret)
    })
    .await;
    run_job(&primary.harness, TICK).await;

    let meta = fs::metadata(primary.site.key_file(&key)).expect("the key file");
    assert_eq!(meta.permissions().mode() & 0o777, 0o640);
    let owner = fs::metadata(primary.site.path("owner")).expect("the test user");
    assert_eq!((meta.uid(), meta.gid()), (owner.uid(), owner.gid()));
    let lookups = primary.site.read("getent.calls");
    assert!(
        lookups.lines().any(|line| line == "passwd root"),
        "{lookups}"
    );
    assert!(
        lookups.lines().any(|line| line == "group bind"),
        "{lookups}"
    );

    let mut answers = vec![created];
    answers.push(primary.harness.call(Who::Admin, LIST, json!({})).await);
    answers.push(
        primary
            .harness
            .call(Who::Admin, GET, json!({ "id": id }))
            .await,
    );
    answers.push(
        primary
            .harness
            .call(Who::Admin, ROTATE, json!({ "id": id }))
            .await,
    );
    let rotated = secret_of(&primary, &remote).await;
    for answer in &answers {
        let text = data(answer).to_string();
        for secret in [&secret, &rotated] {
            assert!(!text.contains(secret.as_str()), "{text}");
        }
    }
    eventually("the rotated key file", async || {
        primary.key_line(&key) == key_text(&key, &rotated)
    })
    .await;
    eventually("the audit of the calls", async || {
        rows(
            &primary.harness,
            "SELECT count(*)::text FROM audit_call \
             WHERE function IN ('dns.secondary.create', 'dns.secondary.rotate')",
        )
        .await
            == ["2"]
    })
    .await;
    for secret in [&secret, &rotated] {
        assert_eq!(
            carried(&primary.harness, secret).await,
            Vec::<String>::new()
        );
    }
    for file in ["named-checkconf.calls", "systemctl.calls", "getent.calls"] {
        let calls = primary.site.read(file);
        assert!(!calls.contains(secret.as_str()) && !calls.contains(rotated.as_str()));
    }
    primary.finish(vec![remote]).await;
}

fn base64_len(secret: &str) -> usize {
    assert!(
        secret
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=')),
        "{secret}"
    );
    secret.len()
}

#[tokio::test]
async fn rotating_a_key_keeps_its_name_and_replaces_the_secret() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let first = pulled(&primary.pull(&remote, json!({})).await);

    let rotated = primary
        .harness
        .call(Who::Admin, ROTATE, json!({ "id": id }))
        .await;
    assert_eq!(data(&rotated)["state"], "active");
    let second = pulled(
        &primary
            .pull(&remote, json!({ "digest": first["digest"] }))
            .await,
    );
    assert_eq!(second["key"]["name"], first["key"]["name"]);
    assert_eq!(second["key"]["name"], json!(key_of(&id)));
    assert_eq!(second["key"]["algorithm"], ALGORITHM);
    assert_ne!(second["key"]["secret"], first["key"]["secret"]);
    assert_ne!(second["digest"], first["digest"]);
    assert_eq!(second["zones"], first["zones"]);
    let secret = second["key"]["secret"]
        .as_str()
        .expect("a secret")
        .to_owned();
    eventually("the rotated key file", async || {
        primary.key_line(&key_of(&id)) == key_text(&key_of(&id), &secret)
    })
    .await;
    let unknown = primary
        .harness
        .call(Who::Admin, ROTATE, json!({ "id": Id::generate() }))
        .await;
    assert_eq!(unknown.status(), 404, "{unknown:?}");
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn an_address_edit_and_a_rotation_reach_the_index_and_the_key_file_and_no_zone() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let zone = primary.zone(Who::A1, "steady.example").await;
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let key = key_of(&id);
    run_job(&primary.harness, TICK).await;
    let zone_serial = serial(&primary.harness, &zone).await;
    let include = primary.include("steady.example");
    assert_eq!(include, open_include(&primary.site, "steady.example"));

    let edited = primary
        .harness
        .call(
            Who::Admin,
            EDIT,
            json!({ "id": id, "nameserver": SECONDARY, "addresses": [MOVED] }),
        )
        .await;
    assert_eq!(data(&edited)["addresses"], json!([MOVED]));
    eventually("the index notifying the new address", async || {
        primary.site.index()
            == primary
                .site
                .index_of(&[(&key, &[MOVED])], &["steady.example"])
    })
    .await;
    let held = primary.key_line(&key);
    data(
        &primary
            .harness
            .call(Who::Admin, ROTATE, json!({ "id": id }))
            .await,
    );
    eventually("the rotated key file", async || {
        let line = primary.key_line(&key);
        line.starts_with(&format!("key \"{key}\"")) && line != held
    })
    .await;

    run_job(&primary.harness, TICK).await;
    assert_eq!(serial(&primary.harness, &zone).await, zone_serial);
    assert_eq!(primary.include("steady.example"), include);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_deleted_secondary_leaves_the_index_the_disk_and_the_table_at_once() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let names = ["failed.example", "held.example", "live.example"];
    let mut zones = Vec::new();
    for name in names {
        zones.push(primary.zone(Who::A1, name).await);
    }
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let key = key_of(&id);
    run_job(&primary.harness, TICK).await;
    for name in names {
        assert_eq!(primary.include(name), open_include(&primary.site, name));
    }
    primary
        .execute(&format!(
            "UPDATE dns_zone SET state = 'error' WHERE id = '{}'",
            zones[0]
        ))
        .await;
    primary
        .execute(&format!(
            "UPDATE dns_zone SET suspended = true WHERE id = '{}'",
            zones[1]
        ))
        .await;
    let mut serials = Vec::new();
    for zone in &zones {
        serials.push(serial(&primary.harness, zone).await);
    }

    let deleted = primary
        .harness
        .call(Who::Admin, DELETE, json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], 1);
    refused(
        &primary.pull(&remote, json!({})).await,
        404,
        "dns.secondary.error.unknown",
    );
    eventually(
        "the server gone from the index, the disk and the table",
        async || {
            primary.site.index()
                == primary
                    .site
                    .index_of(&[], &["failed.example", "live.example"])
                && !primary.site.key_file(&key).exists()
                && rows(&primary.harness, "SELECT count(*)::text FROM dns_secondary").await == ["0"]
        },
    )
    .await;
    for (name, (zone, before)) in names.iter().zip(zones.iter().zip(&serials)) {
        assert_eq!(&serial(&primary.harness, zone).await, before, "{name}");
        assert_eq!(primary.include(name), open_include(&primary.site, name));
    }

    run_job(&primary.harness, TICK).await;
    assert_ne!(serial(&primary.harness, &zones[2]).await, serials[2]);
    assert_eq!(
        primary.include("live.example"),
        closed_include(&primary.site, "live.example")
    );
    assert_eq!(
        primary.nameservers("live.example"),
        [format!("@ IN NS {NAMESERVER}.")]
    );
    for (index, name) in names[..2].iter().enumerate() {
        assert_eq!(
            serial(&primary.harness, &zones[index]).await,
            serials[index]
        );
        assert_eq!(primary.include(name), open_include(&primary.site, name));
    }
    let again = primary
        .harness
        .call(Who::Admin, DELETE, json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&again)["deleted"], 0);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_secondary_whose_link_is_gone_is_removed() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    primary.zone(Who::A1, "orphan.example").await;
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let key = key_of(&id);
    run_job(&primary.harness, TICK).await;
    assert_eq!(
        primary.include("orphan.example"),
        open_include(&primary.site, "orphan.example")
    );

    let deleted = primary
        .harness
        .call(Who::Admin, PEER_DELETE, json!({ "id": remote.link }))
        .await;
    data(&deleted);
    run_job(&primary.harness, TICK).await;
    assert_eq!(
        primary.include("orphan.example"),
        closed_include(&primary.site, "orphan.example")
    );
    assert_eq!(
        primary.nameservers("orphan.example"),
        [format!("@ IN NS {NAMESERVER}.")]
    );
    assert!(!primary.site.key_file(&key).exists());
    assert_eq!(
        rows(&primary.harness, "SELECT count(*)::text FROM dns_secondary").await,
        ["0"]
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn the_pull_answers_the_link_of_a_registered_secondary_alone() {
    let primary = Primary::start().await;
    let first = primary.pair().await;
    let second = primary.pair().await;
    let first_id = primary.register(&first, SECONDARY, ADDRESS).await;
    refused(
        &primary.pull(&second, json!({})).await,
        404,
        "dns.secondary.error.unknown",
    );
    let second_id = primary
        .register(&second, "ns3.example.net", "203.0.113.9")
        .await;
    for (remote, id) in [(&first, &first_id), (&second, &second_id)] {
        let pull = pulled(&primary.pull(remote, json!({})).await);
        assert_eq!(pull["key"]["name"], json!(key_of(id)));
    }
    assert_ne!(
        secret_of(&primary, &first).await,
        secret_of(&primary, &second).await
    );

    for who in [Who::Admin, Who::A1, Who::Service] {
        let reply = primary.harness.call(who, PULL, json!({})).await;
        let error = reply.error().unwrap_or_else(|| panic!("{reply:?}"));
        assert_eq!(error.key, "dns.secondary.error.link", "{who:?}");
        assert_eq!(reply.status(), 403);
    }
    for (who, level) in [(Who::Admin, "admin"), (Who::A1, "service")] {
        let issued = primary
            .harness
            .call(
                who,
                "auth.token.create",
                json!({ "name": "pull", "level": level }),
            )
            .await;
        let token = data(&issued)["token"].as_str().expect("a token").to_owned();
        refused(
            &primary.call_with(&token, PULL, json!({})).await,
            403,
            "dns.secondary.error.link",
        );
    }
    let bearer = format!("Bearer {}", first.token);
    let on_behalf = primary
        .http
        .request(
            "POST",
            &format!("/api/v1/call/{PULL}"),
            &[
                ("authorization", bearer.as_str()),
                ("content-type", "application/json"),
                (
                    "x-keel-on-behalf-of",
                    "origin=dns:01J9C00000000000000000000C; external_id=customer",
                ),
            ],
            Some("{}"),
        )
        .await;
    assert_eq!(on_behalf.status, 403, "{}", on_behalf.body);
    assert!(!on_behalf.body.contains("\"secret\""), "{}", on_behalf.body);

    primary
        .execute(&format!(
            "UPDATE dns_secondary SET state = 'removing' WHERE id = '{first_id}'"
        ))
        .await;
    refused(
        &primary.pull(&first, json!({})).await,
        404,
        "dns.secondary.error.unknown",
    );
    primary.finish(vec![first, second]).await;
}

#[tokio::test]
async fn the_pull_answers_the_digest_alone_when_nothing_changed() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let zone = primary.zone(Who::A1, "same.example").await;
    primary.register(&remote, SECONDARY, ADDRESS).await;
    let first = pulled(&primary.pull(&remote, json!({})).await);
    let digest = first["digest"].as_str().expect("a digest").to_owned();
    assert_eq!(digest.len(), 64);

    let same = pulled(&primary.pull(&remote, json!({ "digest": digest })).await);
    assert_eq!(same, json!({ "digest": digest }));
    let stale = pulled(
        &primary
            .pull(&remote, json!({ "digest": "0".repeat(64) }))
            .await,
    );
    assert_eq!(stale, first);

    let edited = primary
        .harness
        .call(
            Who::A1,
            "dns.zone.edit",
            json!({ "id": zone, "refresh": 7200, "retry": 3600, "expire": 604800, "minimum": 3600 }),
        )
        .await;
    data(&edited);
    state_becomes(&primary.harness, &zone, "active").await;
    let changed = pulled(&primary.pull(&remote, json!({ "digest": digest })).await);
    assert_ne!(changed["digest"], json!(digest));
    assert_eq!(changed["key"], first["key"]);
    assert_eq!(
        changed["zones"],
        json!([{ "name": "same.example", "serial": serial(&primary.harness, &zone).await.parse::<i64>().expect("a serial") }])
    );
    let malformed = primary
        .pull(&remote, json!({ "digest": "not a digest" }))
        .await;
    assert_eq!(malformed.status, 422, "{}", malformed.body);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn the_pull_lists_served_primary_zones_of_every_account_and_no_replica() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let mine = primary.zone(Who::A1, "b-mine.example").await;
    let theirs = primary.zone(Who::Unrelated, "a-theirs.example").await;
    primary.register(&remote, SECONDARY, ADDRESS).await;
    primary.site.fail_checks(true);
    let never = create(&primary.harness, Who::A1, "never.example").await;
    state_becomes(&primary.harness, &never, "error").await;
    primary.site.fail_checks(false);

    let pull = pulled(&primary.pull(&remote, json!({})).await);
    let mine_serial: i64 = serial(&primary.harness, &mine)
        .await
        .parse()
        .expect("a serial");
    let theirs_serial: i64 = serial(&primary.harness, &theirs)
        .await
        .parse()
        .expect("a serial");
    assert_eq!(
        pull["zones"],
        json!([
            { "name": "a-theirs.example", "serial": theirs_serial },
            { "name": "b-mine.example", "serial": mine_serial },
        ])
    );

    primary
        .execute(&format!(
            "UPDATE dns_zone SET state = 'error' WHERE id = '{mine}'"
        ))
        .await;
    let failed = pulled(&primary.pull(&remote, json!({})).await);
    assert_eq!(
        failed["zones"],
        json!([
            { "name": "a-theirs.example", "serial": theirs_serial },
            { "name": "b-mine.example", "serial": null },
        ])
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_suspended_zone_leaves_the_pull() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let kept = primary.zone(Who::A1, "kept.example").await;
    let held = primary.zone(Who::A1, "held.example").await;
    primary.register(&remote, SECONDARY, ADDRESS).await;
    let before = pulled(&primary.pull(&remote, json!({})).await);
    assert_eq!(before["zones"].as_array().map(Vec::len), Some(2));

    primary
        .execute(&format!(
            "UPDATE dns_zone SET suspended = true WHERE id = '{held}'"
        ))
        .await;
    let after = pulled(
        &primary
            .pull(&remote, json!({ "digest": before["digest"] }))
            .await,
    );
    let kept_serial: i64 = serial(&primary.harness, &kept)
        .await
        .parse()
        .expect("a serial");
    assert_eq!(
        after["zones"],
        json!([{ "name": "kept.example", "serial": kept_serial }])
    );
    assert_ne!(after["digest"], before["digest"]);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_failed_settle_is_repaired_by_the_next_tick() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    primary.zone(Who::A1, "repaired.example").await;
    let index = primary.site.index();
    let checks = primary.site.read("named-checkconf.calls").lines().count();
    primary.site.fail_checks(true);
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let key = key_of(&id);
    eventually("the refused key file rolled back", async || {
        primary.site.read("named-checkconf.calls").lines().count() > checks
            && !primary.site.key_file(&key).exists()
    })
    .await;
    assert_eq!(primary.site.index(), index);

    primary.site.fail_checks(false);
    run_job(&primary.harness, TICK).await;
    assert!(
        primary
            .key_line(&key)
            .starts_with(&format!("key \"{key}\""))
    );
    assert_eq!(
        primary.site.index(),
        primary
            .site
            .index_of(&[(&key, &[ADDRESS])], &["repaired.example"])
    );
    assert_eq!(
        primary.include("repaired.example"),
        open_include(&primary.site, "repaired.example")
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_restore_older_than_a_secondary_keeps_the_list_and_applies_every_zone() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let zone = primary.zone(Who::A1, "restored.example").await;
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let key = key_of(&id);
    run_job(&primary.harness, TICK).await;
    assert_eq!(
        primary.include("restored.example"),
        open_include(&primary.site, "restored.example")
    );
    let before = serial(&primary.harness, &zone).await;
    primary.execute("DELETE FROM dns_secondary").await;

    run_job(&primary.harness, TICK).await;
    assert_eq!(
        primary.site.index(),
        primary.site.index_of(&[], &["restored.example"])
    );
    assert_eq!(
        primary.include("restored.example"),
        closed_include(&primary.site, "restored.example")
    );
    assert_ne!(serial(&primary.harness, &zone).await, before);
    state_becomes(&primary.harness, &zone, "active").await;
    assert!(primary.site.key_file(&key).exists());
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_revoked_link_loses_its_key_without_the_license_feature() {
    let issuer = Issuer::generate().expect("a throwaway license key");
    let primary = Primary::boot(|builder| {
        builder
            .module(&keel_system::license::MODULE)
            .license_key(issuer.key())
    })
    .await;
    let remote = primary.pair().await;
    primary.zone(Who::A1, "unlicensed.example").await;
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let key = key_of(&id);
    run_job(&primary.harness, TICK).await;
    unlicensed(&primary.harness, &issuer).await;
    run_job(&primary.harness, TICK).await;
    assert!(primary.site.key_file(&key).exists());
    primary.harness.clock().advance(Duration::minutes(11));
    run_poll(&primary.harness).await;
    assert_eq!(
        rows(
            &primary.harness,
            "SELECT count(*)::text FROM notify_problem \
             WHERE key LIKE 'dns.secondary.%' AND cleared_at IS NULL"
        )
        .await,
        ["0"]
    );

    data(
        &primary
            .harness
            .call(Who::Admin, PEER_DELETE, json!({ "id": remote.link }))
            .await,
    );
    run_job(&primary.harness, TICK).await;
    assert!(!primary.site.key_file(&key).exists());
    assert_eq!(
        primary.site.index(),
        primary.site.index_of(&[], &["unlicensed.example"])
    );
    assert_eq!(
        rows(&primary.harness, "SELECT count(*)::text FROM dns_secondary").await,
        ["0"]
    );
    primary.finish(vec![remote]).await;
}

pub(crate) async fn unlicensed(harness: &Harness, issuer: &Issuer) {
    let now = harness.clock().now();
    let lease = issuer
        .sign(&json!({
            "instance_id": harness.instance(),
            "issued_at": now,
            "expires_at": now + Days::new(365),
            "grace_days": 30,
            "products": [],
        }))
        .expect("the lease is signed");
    data(
        &harness
            .call(
                Who::Admin,
                keel_system::license::INSTALL,
                json!({ "lease": lease }),
            )
            .await,
    );
    let features = harness
        .registry()
        .services()
        .get::<dyn Features>()
        .expect("a feature set");
    eventually("the lease without secondary servers", async || {
        !features.allows(FEATURE)
    })
    .await;
}

#[tokio::test]
async fn the_peer_options_list_the_links_offering_dns_without_a_server() {
    let primary = Primary::start().await;
    let taken = primary.pair().await;
    let addressed = primary.pair().await;
    let bare = primary.pair().await;
    let panel = primary.pair().await;
    primary.register(&taken, SECONDARY, ADDRESS).await;
    primary
        .execute(&format!(
            "UPDATE peer_product SET url = 'https://NS4.example.net:8443' WHERE id = '{}'",
            addressed.link
        ))
        .await;
    primary
        .execute(&format!(
            "UPDATE peer_product SET products_json = '[\"panel\"]'::jsonb WHERE id = '{}'",
            panel.link
        ))
        .await;
    let instance = rows(
        &primary.harness,
        &format!(
            "SELECT instance_id FROM peer_product WHERE id = '{}'",
            bare.link
        ),
    )
    .await
    .remove(0);
    let mut free = vec![
        json!({ "value": addressed.link, "label": "https://NS4.example.net:8443" }),
        json!({ "value": bare.link, "label": instance }),
    ];
    free.sort_by(|one, other| one["value"].as_str().cmp(&other["value"].as_str()));

    let listed = primary.harness.call(Who::Admin, PEERS, json!({})).await;
    assert_eq!(data(&listed), &json!({ "data": free, "more": false }));
    let found = primary
        .harness
        .call(Who::Admin, PEERS, json!({ "search": "ns4.EXAMPLE" }))
        .await;
    assert_eq!(
        data(&found)["data"],
        json!([{ "value": addressed.link, "label": "https://NS4.example.net:8443" }])
    );
    let user = primary.harness.call(Who::A1, PEERS, json!({})).await;
    assert_eq!(user.status(), 403, "{user:?}");
    primary.finish(vec![taken, addressed, bare, panel]).await;
}

#[tokio::test]
async fn an_installation_without_secondaries_renders_no_key() {
    let site = Site::new();
    let harness = dns(&site).await;
    let id = create(&harness, Who::A1, "plain.example").await;
    state_becomes(&harness, &id, "active").await;
    run_job(&harness, TICK).await;
    assert!(!site.index().contains("keel-dns-key-"));
    assert!(site.read("getent.calls").is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_nameserver_edit_gives_every_zone_a_new_ns_line_and_serial() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let zone = primary.zone(Who::A1, "renamed.example").await;
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    run_job(&primary.harness, TICK).await;
    let before = serial(&primary.harness, &zone).await;

    let edited = primary
        .harness
        .call(
            Who::Admin,
            EDIT,
            json!({ "id": id, "nameserver": "NS3.example.net", "addresses": [ADDRESS] }),
        )
        .await;
    assert_eq!(data(&edited)["nameserver"], json!("ns3.example.net"));
    run_job(&primary.harness, TICK).await;
    assert_ne!(serial(&primary.harness, &zone).await, before);
    assert_eq!(
        primary.nameservers("renamed.example"),
        [
            format!("@ IN NS {NAMESERVER}."),
            "@ IN NS ns3.example.net.".to_owned()
        ]
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_secondary_created_without_a_name_resolves_the_link_host_and_adds_no_ns() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let bare = primary.pair().await;
    primary
        .execute(&format!(
            "UPDATE peer_product SET url = 'https://198.51.100.9:8443' WHERE id = '{}'",
            remote.link
        ))
        .await;
    primary.zone(Who::A1, "unnamed.example").await;
    let created = primary
        .harness
        .call(Who::Admin, CREATE, json!({ "peer": remote.link }))
        .await;
    let id = data(&created)["id"].as_str().expect("an id").to_owned();
    assert_eq!(data(&created)["nameserver"], json!(""));
    assert_eq!(data(&created)["addresses"], json!(["198.51.100.9"]));
    let nowhere = primary
        .harness
        .call(Who::Admin, CREATE, json!({ "peer": bare.link }))
        .await;
    field_error(
        &nowhere,
        ErrorCode::Validation,
        "addresses",
        "dns.secondary.error.no_address",
    );
    run_job(&primary.harness, TICK).await;
    assert_eq!(
        primary.nameservers("unnamed.example"),
        [format!("@ IN NS {NAMESERVER}.")]
    );
    assert_eq!(
        primary.include("unnamed.example"),
        open_include(&primary.site, "unnamed.example")
    );
    let edited = primary
        .harness
        .call(Who::Admin, EDIT, json!({ "id": id, "addresses": [MOVED] }))
        .await;
    assert_eq!(data(&edited)["addresses"], json!([MOVED]));
    assert_eq!(data(&edited)["nameserver"], json!(""));
    let named = primary.register(&bare, "ns3.example.net", ADDRESS).await;
    let kept = primary
        .harness
        .call(
            Who::Admin,
            EDIT,
            json!({ "id": named, "addresses": [ADDRESS] }),
        )
        .await;
    assert_eq!(data(&kept)["nameserver"], json!("ns3.example.net"));
    run_job(&primary.harness, TICK).await;
    assert_eq!(
        primary.nameservers("unnamed.example"),
        [
            format!("@ IN NS {NAMESERVER}."),
            "@ IN NS ns3.example.net.".to_owned()
        ]
    );
    primary.finish(vec![remote, bare]).await;
}

#[tokio::test]
async fn an_edit_without_addresses_resolves_the_stored_name_and_a_loopback_link_is_refused() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let other = primary.pair().await;
    let set_url = async |link: &str, url: &str| {
        primary
            .execute(&format!(
                "UPDATE peer_product SET url = '{url}' WHERE id = '{link}'"
            ))
            .await;
    };
    let id = primary.register(&remote, "nowhere.invalid", ADDRESS).await;
    set_url(&remote.link, "https://198.51.100.9:8443").await;
    let edited = primary
        .harness
        .call(Who::Admin, EDIT, json!({ "id": id, "addresses": [] }))
        .await;
    field_error(
        &edited,
        ErrorCode::Validation,
        "nameserver",
        "dns.secondary.error.unresolved",
    );
    let error = edited.error().expect("an error");
    let named: Vec<&Value> = error
        .fields
        .iter()
        .filter_map(|field| field.params.get("name"))
        .chain(error.params.get("name"))
        .collect();
    assert_eq!(named, [&json!("nowhere.invalid")], "{error:?}");
    for url in [
        "https://127.0.0.1:8443",
        "https://[::1]:8443",
        "https://localhost:8443",
    ] {
        set_url(&other.link, url).await;
        let refused = primary
            .harness
            .call(Who::Admin, CREATE, json!({ "peer": other.link }))
            .await;
        field_error(
            &refused,
            ErrorCode::Validation,
            "addresses",
            "dns.secondary.error.unresolved",
        );
    }
    assert_eq!(
        rows(&primary.harness, "SELECT count(*)::text FROM dns_secondary").await,
        ["1"]
    );
    primary.finish(vec![remote, other]).await;
}

#[tokio::test]
async fn the_secondary_list_shows_the_panel_host() {
    let primary = Primary::start().await;
    let named = primary.pair().await;
    let hosted = primary.pair().await;
    let bare = primary.pair().await;
    primary.register(&named, SECONDARY, ADDRESS).await;
    primary
        .execute(&format!(
            "UPDATE peer_product SET url = 'https://Keel-Panel.example.net:8443/' WHERE id = '{}'",
            hosted.link
        ))
        .await;
    for remote in [&hosted, &bare] {
        let created = primary
            .harness
            .call(
                Who::Admin,
                CREATE,
                json!({ "peer": remote.link, "addresses": [MOVED] }),
            )
            .await;
        data(&created);
    }
    let instance = rows(
        &primary.harness,
        &format!(
            "SELECT instance_id FROM peer_product WHERE id = '{}'",
            bare.link
        ),
    )
    .await
    .remove(0);
    let listed = primary.harness.call(Who::Admin, LIST, json!({})).await;
    let panels: Vec<Value> = data(&listed)["data"]
        .as_array()
        .expect("a page")
        .iter()
        .map(|row| row["panel"].clone())
        .collect();
    assert_eq!(
        panels,
        [
            json!(SECONDARY),
            json!("keel-panel.example.net"),
            json!(instance)
        ]
    );
    primary.finish(vec![named, hosted, bare]).await;
}

#[tokio::test]
async fn an_edit_refuses_a_nameserver_of_another_server_and_finds_no_server_being_removed() {
    let primary = Primary::start().await;
    let first = primary.pair().await;
    let second = primary.pair().await;
    let one = primary.register(&first, SECONDARY, ADDRESS).await;
    let other = primary.register(&second, "ns3.example.net", MOVED).await;
    let edit = |id: &str, nameserver: &str| json!({ "id": id, "nameserver": nameserver, "addresses": [MOVED] });

    let taken = primary
        .harness
        .call(Who::Admin, EDIT, edit(&other, SECONDARY))
        .await;
    field_error(
        &taken,
        ErrorCode::Validation,
        "nameserver",
        "dns.secondary.error.nameserver",
    );
    primary
        .execute(&format!(
            "UPDATE dns_secondary SET state = 'removing' WHERE id = '{one}'"
        ))
        .await;
    let removing = primary
        .harness
        .call(Who::Admin, EDIT, edit(&one, "ns4.example.net"))
        .await;
    assert_eq!(removing.status(), 404, "{removing:?}");
    let freed = primary
        .harness
        .call(Who::Admin, EDIT, edit(&other, SECONDARY))
        .await;
    assert_eq!(data(&freed)["nameserver"], json!(SECONDARY));
    primary.finish(vec![first, second]).await;
}

#[tokio::test]
async fn a_refused_key_file_reaches_the_run_with_its_secret_masked() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let key = key_of(&id);
    run_job(&primary.harness, TICK).await;
    let held = primary.key_line(&key);
    assert!(!held.is_empty());

    primary.site.leak_keys(true);
    data(
        &primary
            .harness
            .call(Who::Admin, ROTATE, json!({ "id": id }))
            .await,
    );
    let secret = secret_of(&primary, &remote).await;
    assert_eq!(job_ends(&primary.harness, TICK).await, Outcome::Failed);
    let stored = rows(
        &primary.harness,
        &format!(
            "SELECT error FROM cron_run WHERE job = '{TICK}' AND outcome = 'failed' \
             ORDER BY started_at DESC LIMIT 1"
        ),
    )
    .await;
    assert!(
        stored[0].contains(&key) && stored[0].contains("***"),
        "{stored:?}"
    );
    assert!(!stored[0].contains(&secret), "{stored:?}");
    assert_eq!(primary.key_line(&key), held);
    assert_eq!(
        carried(&primary.harness, &secret).await,
        Vec::<String>::new()
    );
    primary.site.leak_keys(false);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn without_the_peers_module_no_server_and_no_primary_is_removed() {
    let site = Site::new();
    let harness = dns(&site).await;
    let cipher = harness
        .registry()
        .services()
        .get::<dyn SecretCipher>()
        .expect("the kernel seals with the data key");
    let sealed = cipher.seal(&[7u8; 32]).expect("sealed");
    let server = "01JQ4Z0000000000000000000S";
    let source = "01JQ4Z0000000000000000000P";
    for sql in [
        format!(
            "INSERT INTO dns_secondary (id, peer_id, nameserver, addresses, key_enc, state, created_at, updated_at) \
             VALUES ('{server}', '01JQ4Z00000000000000000001', '{SECONDARY}', ARRAY['{ADDRESS}'], '{sealed}', 'active', now(), now())"
        ),
        format!(
            "INSERT INTO dns_primary (id, label, peer_id, addresses, created_at, updated_at) \
             VALUES ('{source}', 'edge', '01JQ4Z00000000000000000002', ARRAY['192.0.2.10'], now(), now())"
        ),
    ] {
        harness
            .db()
            .execute(Statement::from_string(DbBackend::Postgres, sql))
            .await
            .expect("the row is planted");
    }

    run_job(&harness, TICK).await;
    run_job(&harness, "dns.primary.sync").await;
    assert_eq!(
        rows(&harness, "SELECT state FROM dns_secondary").await,
        ["active"]
    );
    assert_eq!(rows(&harness, "SELECT id FROM dns_primary").await, [source]);
    harness.finish().await;
}

#[tokio::test]
async fn add_without_a_connection_issues_a_code_and_stores_only_its_id() {
    let primary = Primary::start().await;
    let added = primary.harness.call(Who::Admin, ADD, json!({})).await;
    let shown = data(&added);
    let code = shown["code"].as_str().expect("a code").to_owned();
    assert!(code.starts_with("PAIR-"), "{shown}");
    assert_eq!(
        shown["address"],
        json!("the address you open this panel at")
    );
    let expires: DateTime<Utc> =
        serde_json::from_value(shown["expiresAt"].clone()).expect("an expiry");
    assert_eq!(
        expires,
        primary.harness.clock().now() + Duration::minutes(10)
    );
    assert_eq!(
        shown["validUntil"],
        json!(expires.format("%Y-%m-%d %H:%M").to_string())
    );
    assert!(shown.get("server").is_none(), "{shown}");
    assert_eq!(
        rows(&primary.harness, "SELECT code_id FROM dns_secondary_invite").await,
        rows(&primary.harness, "SELECT id FROM peer_pair_code").await
    );
    eventually("the audit of the add", async || {
        count(
            &primary.harness,
            "audit_call WHERE function = 'dns.secondary.add'",
        )
        .await
            == "1"
    })
    .await;
    assert_eq!(carried(&primary.harness, &code).await, Vec::<String>::new());
    let listed = primary.harness.call(Who::Admin, LIST, json!({})).await;
    let at = |moment: DateTime<Utc>| moment.format("%Y-%m-%d %H:%M").to_string();
    assert_eq!(
        data(&listed)["notes"],
        json!([format!(
            "A code issued at {} waits until {}. Enter it on the secondary server.",
            at(primary.harness.clock().now()),
            at(expires)
        )])
    );
    let alone = primary
        .harness
        .call(Who::Admin, ADD, json!({ "addresses": [ADDRESS] }))
        .await;
    field_error(
        &alone,
        ErrorCode::Validation,
        "addresses",
        "keel.schema.additionalProperties",
    );
    let refused = primary.harness.call(Who::A1, ADD, json!({})).await;
    assert_eq!(refused.status(), 403, "{refused:?}");
    assert_eq!(count(&primary.harness, "dns_secondary_invite").await, "1");
    let described = primary
        .http
        .get(Who::Admin, &format!("/api/v1/functions/{LIST}"))
        .await;
    let ui = &described.json()["ui"];
    let actions: Vec<&Value> = ui["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .map(|action| &action["id"])
        .collect();
    assert_eq!(
        actions,
        [
            &json!("add"),
            &json!("edit"),
            &json!("rotate"),
            &json!("delete")
        ]
    );
    assert_eq!(ui["empty"]["action"], json!("add"), "{ui}");
    assert_eq!(
        ui["invalidate_on"],
        json!(["dns.secondary.*", "peer.created"]),
        "{ui}"
    );
    primary.finish(vec![]).await;
}

#[tokio::test]
async fn add_with_a_connection_creates_the_server_and_drops_its_invite() {
    let primary = Primary::start().await;
    let remote = primary.invited().await;
    let added = primary
        .harness
        .call(
            Who::Admin,
            ADD,
            json!({ "peer": remote.link, "addresses": [ADDRESS] }),
        )
        .await;
    let server = &data(&added)["server"];
    assert_eq!(server["peer"], json!(remote.link));
    assert_eq!(server["nameserver"], json!(""));
    assert_eq!(server["addresses"], json!([ADDRESS]));
    assert!(data(&added).get("code").is_none(), "{added:?}");
    assert_eq!(count(&primary.harness, "dns_secondary_invite").await, "0");
    assert_eq!(
        count(
            &primary.harness,
            "keel_outbox WHERE type = 'dns.secondary.created'"
        )
        .await,
        "1"
    );
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary").await, "1");
    pulled(&primary.pull(&remote, json!({})).await);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn the_tick_adopts_a_link_paired_by_an_invite_with_the_resolved_addresses_and_no_name() {
    let primary = Primary::start().await;
    primary.zone(Who::A1, "adopted.example").await;
    let remote = primary.invited().await;
    primary.point(&remote, LINK_URL).await;
    assert_eq!(
        count(&primary.harness, "keel_outbox WHERE type = 'peer.created'").await,
        "1"
    );
    let listed = primary.harness.call(Who::Admin, LIST, json!({})).await;
    assert_eq!(
        data(&listed)["notes"],
        json!([format!(
            "{LINK_ADDRESS} used the code; it appears here within a minute."
        )])
    );
    run_job(&primary.harness, TICK).await;
    let adopted = rows(
        &primary.harness,
        "SELECT peer_id || ' ' || nameserver || '|' || array_to_string(addresses, ',') \
         || ' ' || state FROM dns_secondary",
    )
    .await;
    assert_eq!(adopted, [format!("{} |{LINK_ADDRESS} active", remote.link)]);
    assert_eq!(count(&primary.harness, "dns_secondary_invite").await, "0");
    assert_eq!(
        count(
            &primary.harness,
            "keel_outbox WHERE type = 'dns.secondary.created'"
        )
        .await,
        "1"
    );
    eventually("the audit of the adoption", async || {
        count(
            &primary.harness,
            "audit_call WHERE function = 'dns.secondary.adopt'",
        )
        .await
            == "1"
    })
    .await;
    let id = rows(&primary.harness, "SELECT id FROM dns_secondary")
        .await
        .remove(0);
    assert!(!primary.key_line(&key_of(&id)).is_empty());
    assert_eq!(
        primary.nameservers("adopted.example"),
        [format!("@ IN NS {NAMESERVER}.")]
    );
    let listed = primary.harness.call(Who::Admin, LIST, json!({})).await;
    assert!(data(&listed).get("notes").is_none(), "{listed:?}");
    let pull = pulled(&primary.pull(&remote, json!({})).await);
    assert_eq!(pull["zones"].as_array().map(Vec::len), Some(1), "{pull}");
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary").await, "1");
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_link_paired_by_an_ordinary_code_is_never_adopted() {
    let primary = Primary::start().await;
    primary.invite().await;
    let remote = primary.pair().await;
    primary.point(&remote, LINK_URL).await;
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary").await, "0");
    assert_eq!(
        count(
            &primary.harness,
            "dns_secondary_invite WHERE used_by IS NULL"
        )
        .await,
        "1"
    );
    refused(
        &primary.pull(&remote, json!({})).await,
        404,
        "dns.secondary.error.unknown",
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn two_concurrent_adoptions_create_one_server_and_one_event() {
    let primary = Primary::start().await;
    let remote = primary.invited().await;
    let mut internal = primary.harness.principal(Who::Admin).clone();
    internal.via = Via::Internal;
    let params = json!({ "peer": remote.link, "addresses": [LINK_ADDRESS] });
    let (first, second) = tokio::join!(
        primary
            .harness
            .call_as_principal(&internal, ADOPT, params.clone()),
        primary
            .harness
            .call_as_principal(&internal, ADOPT, params.clone()),
    );
    let mut servers = vec![
        data(&first)["server"].clone(),
        data(&second)["server"].clone(),
    ];
    servers.sort_by_key(Value::is_null);
    assert!(
        servers[0].is_string() && servers[1].is_null(),
        "{servers:?}"
    );
    assert_eq!(count(&primary.harness, "dns_secondary").await, "1");
    assert_eq!(
        count(
            &primary.harness,
            "keel_outbox WHERE type = 'dns.secondary.created'"
        )
        .await,
        "1"
    );
    let outside = primary.harness.call(Who::Admin, ADOPT, params).await;
    assert_eq!(outside.status(), 403, "{outside:?}");
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_link_paired_in_the_last_second_is_adopted_after_the_code_expired() {
    let primary = Primary::start().await;
    let code = primary.invite().await;
    primary
        .harness
        .clock()
        .advance(Duration::minutes(10) - Duration::seconds(1));
    let remote = primary.pair_by(&code, plain()).await;
    primary.point(&remote, LINK_URL).await;
    primary.harness.clock().advance(Duration::seconds(2));
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary").await, "1");
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn an_unresolvable_link_waits_raises_unaddressed_and_ends_by_existing_connection() {
    let primary = Primary::start().await;
    let remote = primary.invited().await;
    primary.point(&remote, "https://localhost:8443").await;
    let invite = async || {
        rows(
            &primary.harness,
            "SELECT used_by || ' ' || coalesce(error, '-') FROM dns_secondary_invite",
        )
        .await
    };
    run_job(&primary.harness, TICK).await;
    assert_eq!(invite().await, [format!("{} -", remote.link)]);
    assert_eq!(
        problems(&primary.harness, UNADDRESSED).await,
        Vec::<Value>::new()
    );
    let listed = primary.harness.call(Who::Admin, LIST, json!({})).await;
    assert_eq!(
        data(&listed)["notes"],
        json!(["localhost used the code; it appears here within a minute."])
    );
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary").await, "0");
    assert_eq!(
        invite().await,
        [format!("{} dns.secondary.error.unresolved", remote.link)]
    );
    assert_eq!(
        problems(&primary.harness, UNADDRESSED).await,
        [json!({ "panel": "localhost" })]
    );
    let listed = primary.harness.call(Who::Admin, LIST, json!({})).await;
    assert_eq!(
        data(&listed)["notes"],
        json!([
            "localhost used the code, but where to send its notices is unknown. \
                Open Add server, choose it under Existing connection and give its addresses."
        ])
    );
    let added = primary
        .harness
        .call(
            Who::Admin,
            ADD,
            json!({ "peer": remote.link, "addresses": [ADDRESS] }),
        )
        .await;
    assert_eq!(data(&added)["server"]["addresses"], json!([ADDRESS]));
    assert_eq!(count(&primary.harness, "dns_secondary_invite").await, "0");
    assert_eq!(
        problems(&primary.harness, UNADDRESSED).await,
        Vec::<Value>::new()
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn the_pull_of_a_waiting_link_answers_pending_and_stamps_nothing() {
    let primary = Primary::start().await;
    let remote = primary.invited().await;
    refused(
        &primary.pull(&remote, json!({})).await,
        409,
        "dns.secondary.error.pending",
    );
    refused(
        &primary
            .pull(
                &remote,
                json!({ "records": { "zone": "a.example", "page": 1, "pageSize": 10 } }),
            )
            .await,
        409,
        "dns.secondary.error.pending",
    );
    assert_eq!(count(&primary.harness, "dns_secondary").await, "0");
    assert_eq!(
        count(
            &primary.harness,
            "dns_secondary_invite WHERE used_by IS NULL"
        )
        .await,
        "1"
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn expired_unused_invites_are_pruned_after_a_day() {
    let primary = Primary::start().await;
    primary.invite().await;
    let remote = primary.invited().await;
    run_job(&primary.harness, TICK).await;
    let clock = primary.harness.clock();
    clock.advance(Duration::minutes(10) + Duration::days(1));
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary_invite").await, "2");
    clock.advance(Duration::seconds(1));
    run_job(&primary.harness, TICK).await;
    assert_eq!(
        rows(&primary.harness, "SELECT used_by FROM dns_secondary_invite").await,
        std::slice::from_ref(&remote.link)
    );
    data(
        &primary
            .harness
            .call(Who::Admin, PEER_DELETE, json!({ "id": remote.link }))
            .await,
    );
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary_invite").await, "0");
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn without_the_feature_nothing_is_adopted() {
    let issuer = Issuer::generate().expect("a throwaway license key");
    let primary = Primary::boot(|builder| {
        builder
            .module(&keel_system::license::MODULE)
            .license_key(issuer.key())
    })
    .await;
    let remote = primary.invited().await;
    primary.point(&remote, LINK_URL).await;
    unlicensed(&primary.harness, &issuer).await;
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary").await, "0");
    assert_eq!(
        count(
            &primary.harness,
            "dns_secondary_invite WHERE used_by IS NULL"
        )
        .await,
        "1"
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_deleted_server_comes_back_by_its_connection() {
    let primary = Primary::start().await;
    let remote = primary.invited().await;
    primary.point(&remote, LINK_URL).await;
    run_job(&primary.harness, TICK).await;
    let id = rows(&primary.harness, "SELECT id FROM dns_secondary")
        .await
        .remove(0);
    data(
        &primary
            .harness
            .call(Who::Admin, DELETE, json!({ "ids": [id] }))
            .await,
    );
    run_job(&primary.harness, TICK).await;
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary").await, "0");
    refused(
        &primary.pull(&remote, json!({})).await,
        404,
        "dns.secondary.error.unknown",
    );
    let added = primary
        .harness
        .call(Who::Admin, ADD, json!({ "peer": remote.link }))
        .await;
    assert_eq!(data(&added)["server"]["addresses"], json!([LINK_ADDRESS]));
    pulled(&primary.pull(&remote, json!({})).await);
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_broken_link_code_fails_the_tick_after_the_settle() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    primary.zone(Who::A1, "settled.example").await;
    let checks = primary.site.read("named-checkconf.calls").lines().count();
    primary.site.fail_checks(true);
    let id = primary.register(&remote, SECONDARY, ADDRESS).await;
    let key = key_of(&id);
    eventually("the refused key file rolled back", async || {
        primary.site.read("named-checkconf.calls").lines().count() > checks
            && !primary.site.key_file(&key).exists()
    })
    .await;
    primary.site.fail_checks(false);
    primary.invite().await;
    primary
        .execute(&format!(
            "UPDATE peer_product SET pair_code_id = 'broken' WHERE id = '{}'",
            remote.link
        ))
        .await;
    assert_eq!(job_ends(&primary.harness, TICK).await, Outcome::Failed);
    assert!(
        primary
            .key_line(&key)
            .starts_with(&format!("key \"{key}\""))
    );
    assert_eq!(
        count(&primary.harness, "dns_secondary WHERE state = 'active'").await,
        "1"
    );
    assert_eq!(count(&primary.harness, "dns_secondary_invite").await, "1");
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn the_tick_tries_sixteen_links_and_those_without_an_error_first() {
    let primary = Primary::start().await;
    let remote = primary.pair().await;
    let now = primary.harness.clock().now();
    let expires = now + Duration::minutes(10);
    let mut errored = String::new();
    for at in 0..17 {
        let (link, code) = (Id::generate().to_string(), Id::generate().to_string());
        let url = if at == 0 {
            format!("'{LINK_URL}'")
        } else {
            "NULL".to_owned()
        };
        primary
            .execute(&format!(
                "INSERT INTO peer_product SELECT (jsonb_populate_record(NULL::peer_product, \
                 to_jsonb(p) || jsonb_build_object('id', '{link}', 'instance_id', '{}', \
                 'inbound_token_hash', '{link}', 'pair_code_id', '{code}', 'url', {url}))).* \
                 FROM peer_product p WHERE id = '{}'",
                Id::generate(),
                remote.link
            ))
            .await;
        let (used, error) = if at == 0 {
            errored.clone_from(&link);
            (format!("'{link}'"), "'dns.secondary.error.unresolved'")
        } else {
            ("NULL".to_owned(), "NULL")
        };
        primary
            .execute(&format!(
                "INSERT INTO dns_secondary_invite VALUES ('{}', '{code}', '{}', 'test', \
                 '{}', {used}, {error})",
                Id::generate(),
                expires.to_rfc3339(),
                (now + Duration::seconds(at)).to_rfc3339()
            ))
            .await;
    }
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary").await, "0");
    assert_eq!(
        count(
            &primary.harness,
            "dns_secondary_invite WHERE used_by IS NOT NULL AND error IS NULL"
        )
        .await,
        "16"
    );
    assert_eq!(
        rows(
            &primary.harness,
            "SELECT used_by FROM dns_secondary_invite WHERE error IS NOT NULL"
        )
        .await,
        [errored]
    );
    primary.finish(vec![remote]).await;
}

#[tokio::test]
async fn a_read_only_license_adopts_nothing_and_keeps_the_invite() {
    let issuer = Issuer::generate().expect("a throwaway license key");
    let primary = Primary::boot(|builder| {
        builder
            .module(&keel_system::license::MODULE)
            .license_key(issuer.key())
    })
    .await;
    expiring(&primary.harness, &issuer).await;
    let remote = primary.invited().await;
    primary.point(&remote, LINK_URL).await;
    read_only(&primary.harness).await;
    run_job(&primary.harness, TICK).await;
    assert_eq!(count(&primary.harness, "dns_secondary").await, "0");
    assert_eq!(
        count(
            &primary.harness,
            "dns_secondary_invite WHERE used_by IS NULL"
        )
        .await,
        "1"
    );
    primary.finish(vec![remote]).await;
}

pub(crate) async fn expiring(harness: &Harness, issuer: &Issuer) {
    let now = harness.clock().now();
    let lease = issuer
        .sign(&json!({
            "instance_id": harness.instance(),
            "issued_at": now,
            "expires_at": now + Days::new(1),
            "grace_days": 1,
            "products": [{ "id": "dns", "edition": "lite" }],
        }))
        .expect("the lease is signed");
    data(
        &harness
            .call(
                Who::Admin,
                keel_system::license::INSTALL,
                json!({ "lease": lease }),
            )
            .await,
    );
}

pub(crate) async fn read_only(harness: &Harness) {
    harness.clock().advance(Duration::days(3));
    let features = harness
        .registry()
        .services()
        .get::<dyn Features>()
        .expect("a feature set");
    eventually("the lease turns read-only", async || {
        features.degradation("dns") == Some(Degradation::ReadOnly)
    })
    .await;
    assert!(features.allows(FEATURE));
}
