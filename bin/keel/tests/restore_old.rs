#![cfg(all(feature = "dns", feature = "panel"))]

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use keel::sdk::chrono::Utc;
use keel_system::auth::{decode_totp_secret, totp_code, totp_step};
use keel_testkit::{TestDatabase, tokio};
use serde_json::{Value, json};

const KEEL: &str = env!("CARGO_BIN_EXE_keel");
const ARCHIVE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/archives/keel-0.6.2.tar.zst"
);
const PASSPHRASE: &str = "the passphrase of the old archive";
const START_TIMEOUT: Duration = Duration::from_secs(60);

const SCHEMAS: &str =
    "SELECT nspname::text FROM pg_namespace WHERE nspname LIKE 'keel%' ORDER BY nspname";
const LEDGERS: &str = "SELECT table_name || ' ' || query_to_xml(format( \
     CASE WHEN table_name LIKE '%\\_checksum' THEN 'SELECT name, checksum FROM %I ORDER BY name' \
     ELSE 'SELECT name FROM %I ORDER BY name' END, table_name), false, true, '')::text \
     FROM information_schema.tables \
     WHERE table_schema = 'keel' AND table_name LIKE 'keel\\_migration%' ORDER BY table_name";
const LAYOUT: &str = "SELECT concat_ws(' ', table_name, column_name, data_type, is_nullable, column_default) \
     FROM information_schema.columns WHERE table_schema = 'keel' \
     UNION ALL SELECT indexdef FROM pg_indexes WHERE schemaname = 'keel' ORDER BY 1";

struct Site {
    database: TestDatabase,
    dir: tempfile::TempDir,
    listen: SocketAddr,
}

struct Serving<'a> {
    site: &'a Site,
    child: tokio::process::Child,
}

async fn site() -> Site {
    let database = TestDatabase::create().await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let listen = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free port");
    let site = Site {
        database,
        dir,
        listen,
    };
    std::fs::create_dir_all(site.path("etc")).expect("the configuration directory");
    std::fs::write(
        site.path("etc/config.yaml"),
        format!(
            "listen: {listen}\nsocket: {}\ndata_dir: {}\ndatabase: {}\nlog: {{ level: info, format: text }}\nhost: {{ socket: {} }}\n",
            site.path("run/core.sock").display(),
            site.path("lib").display(),
            site.database.config().database.expose(),
            site.path("run/agent.sock").display(),
        ),
    )
    .expect("the config file is written");
    site
}

impl Site {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(KEEL);
        command
            .arg("--config")
            .arg(self.path("etc/config.yaml"))
            .args(args)
            .env("KEEL_BACKUP_PASSPHRASE", PASSPHRASE);
        command
    }

    fn ok(&self, args: &[&str]) -> String {
        let Output {
            status,
            stdout,
            stderr,
        } = self.command(args).output().expect("the binary runs");
        assert!(
            status.success(),
            "{args:?}: {}{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
        String::from_utf8_lossy(&stdout).into_owned()
    }

    fn call(&self, args: &[&str]) -> Value {
        let answer: Value =
            serde_json::from_str(&self.ok(&[&["ctl"], args].concat())).expect("a JSON answer");
        assert_eq!(answer["ok"], json!(true), "{args:?}: {answer}");
        answer["data"].clone()
    }

    async fn rows(&self, sql: &str) -> Vec<String> {
        self.database.rows(sql).await
    }

    async fn serve(&self) -> Serving<'_> {
        let log = self.path("serve.log");
        let out = std::fs::File::create(&log).expect("the log");
        let mut command = tokio::process::Command::from(self.command(&["serve"]));
        let mut child = command
            .stdin(Stdio::null())
            .stdout(out.try_clone().expect("the log"))
            .stderr(out)
            .kill_on_drop(true)
            .spawn()
            .expect("keel serve starts");
        let started = Instant::now();
        while tokio::net::UnixStream::connect(self.path("run/core.sock"))
            .await
            .is_err()
        {
            let ended = child.try_wait().expect("the child is polled");
            assert!(
                ended.is_none() && started.elapsed() < START_TIMEOUT,
                "keel serve did not come up, {ended:?}: {}",
                std::fs::read_to_string(&log).unwrap_or_default()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Serving { site: self, child }
    }

    async fn finish(self) {
        drop(self.dir);
        self.database.finish().await;
    }
}

impl Serving<'_> {
    async fn post(&self, func: &str, body: Value) -> Value {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let pem = std::fs::read(self.site.path("lib/tls/cert.pem")).expect("the certificate");
        let client = reqwest::Client::builder()
            .no_proxy()
            .tls_certs_only([reqwest::Certificate::from_pem(&pem).expect("a certificate")])
            .timeout(Duration::from_secs(10))
            .build()
            .expect("a client");
        let response = client
            .post(format!("https://{}/api/v1/call/{func}", self.site.listen))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .expect("the listener answers over TLS");
        let text = response.text().await.expect("the body is read");
        serde_json::from_str(&text).expect("a JSON body")
    }

    async fn sign_in_as_alice(&self) -> Value {
        let text = std::fs::read(self.site.path("etc/snapshot.json"))
            .expect("the archive brings what its accounts sign in with");
        let alice = serde_json::from_slice::<Value>(&text).expect("a JSON file")["alice"].clone();
        let begun = self
            .post(
                "auth.login",
                json!({ "login": "alice", "password": alice["password"] }),
            )
            .await;
        assert_eq!(begun["data"]["state"], json!("totp"), "{begun}");
        let secret = decode_totp_secret(alice["totp"].as_str().expect("a secret")).expect("base32");
        let code = totp_code(&secret, totp_step(Utc::now())).expect("a code");
        self.post(
            "auth.totp.verify",
            json!({ "challenge": begun["data"]["challenge"], "code": code }),
        )
        .await
    }

    async fn stop(mut self) -> ExitStatus {
        let pid = self.child.id().expect("keel serve runs").to_string();
        let told = Command::new("kill").args(["-TERM", &pid]).status();
        assert!(told.expect("kill runs").success());
        self.child.wait().await.expect("keel serve is reaped")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archive_of_0_6_2_comes_up_on_a_clean_server_as_an_updated_panel_would() {
    let site = site().await;
    site.ok(&["restore", ARCHIVE, "--with-secret-key"]);

    let fresh = self::site().await;
    fresh.ok(&["product", "enable", "panel"]);
    fresh.ok(&["product", "enable", "dns"]);
    fresh.ok(&["migrate"]);
    assert_eq!(site.rows(LEDGERS).await, fresh.rows(LEDGERS).await);
    assert_eq!(site.rows(LAYOUT).await, fresh.rows(LAYOUT).await);
    fresh.finish().await;
    assert_eq!(site.rows(SCHEMAS).await, ["keel"]);

    let expected: [(&str, &str, &[&str]); 8] = [
        (
            "every database belongs to this server",
            "SELECT d.name || ' ' || s.id FROM hosting_database d \
             JOIN hosting_database_server s ON s.id = d.server_id ORDER BY 1",
            &["alice_blog local", "alice_shop local"],
        ),
        (
            "the built-in ways to sign in are there",
            "SELECT id || ' ' || enabled FROM auth_method ORDER BY id",
            &["passkey false", "password true"],
        ),
        (
            "a suspended account knows since when",
            "SELECT state || ' ' || (suspended_at IS NOT NULL) FROM keel_account \
             WHERE parent_id IS NOT NULL ORDER BY state",
            &["active false", "suspended true"],
        ),
        (
            "only the login of a suspended user is behind",
            "SELECT name || ' ' || behind FROM hosting_database_user ORDER BY name",
            &["alice_shop false", "carol_app true"],
        ),
        (
            "no user is taken for one this server has",
            "SELECT name || ' ' || confirmed FROM hosting_user ORDER BY name",
            &["alice false", "carol false"],
        ),
        (
            "the zone of the disabled product came and is not taken for a served one",
            "SELECT name || ' ' || served || ' ' || coalesce(transfer_digest, '-') FROM dns_zone",
            &["alice.example false -"],
        ),
        (
            "the modules of the disabled product are not active",
            "SELECT DISTINCT state FROM keel_module WHERE id LIKE 'dns%' AND id <> 'dns_peer'",
            &["orphaned"],
        ),
        (
            "nothing of the license is left",
            "SELECT id FROM keel_module WHERE id = 'license' \
             UNION ALL SELECT id FROM notify_problem WHERE source = 'license.lease' AND cleared_at IS NULL",
            &[],
        ),
    ];
    for (what, sql, rows) in expected {
        assert_eq!(site.rows(sql).await, rows, "{what}");
    }

    site.ok(&["product", "enable", "dns"]);
    let serving = site.serve().await;
    let zones = site.call(&["dns.zone.list"]);
    assert_eq!(zones["data"][0]["name"], json!("alice.example"), "{zones}");
    site.call(&["auth.method.enable", "id=passkey"]);
    let signed_in = serving.sign_in_as_alice().await;
    assert_eq!(
        signed_in["data"]["state"],
        json!("authenticated"),
        "{signed_in}"
    );
    assert!(serving.stop().await.success());
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archive_of_0_6_2_takes_the_place_of_a_panel_that_has_data_of_its_own() {
    const LOGINS: &str = "SELECT login FROM keel_principal ORDER BY login";
    const ROOT: &str = "account=00000000000000000000000000";

    let site = site().await;
    site.ok(&["product", "enable", "panel"]);
    let serving = site.serve().await;
    site.call(&["keel.principal.create", "login=bob", "level=admin", ROOT]);
    assert!(serving.stop().await.success());
    assert_eq!(site.rows(LOGINS).await, ["bob"]);

    site.ok(&["restore", ARCHIVE, "--with-secret-key"]);
    assert_eq!(site.rows(LOGINS).await, ["alice", "carol", "root"]);
    assert_eq!(site.rows(SCHEMAS).await, ["keel"]);

    let serving = site.serve().await;
    let signed_in = serving.sign_in_as_alice().await;
    assert_eq!(
        signed_in["data"]["state"],
        json!("authenticated"),
        "{signed_in}"
    );
    assert!(serving.stop().await.success());
    site.finish().await;
}
