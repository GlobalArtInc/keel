use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use keel::sdk::Registrar;
use keel::sdk::prelude::*;
use keel::types::Envelope;
use keel::{Config, ExitCode, Running, Runtime};
use keel_kernel::socket::Client;
use keel_testkit::TestDatabase;
use tempfile::TempDir;

fn init(_: &mut Registrar) -> Result<()> {
    Ok(())
}

static PROBE_MODULE: ModuleDef = ModuleDef {
    id: "probe",
    version: "0.2.0",
    sdk: keel::sdk::VERSION,
    requires: &[],
    migrations: None,
    init,
};

static PROBE: ProductManifest = ProductManifest {
    id: "probe",
    name: "product.probe.brand",
    version: "0.2.0",
    api: 1,
    brand: Brand {
        logo: "product.probe.logo",
        hue: 30,
        chroma: 0.1,
    },
    modules: &[&PROBE_MODULE],
    bridges: &[],
    menu: &[],
    levels: LevelLabels {
        labels: &[],
        disabled: &[],
    },
    account_kinds: &["user"],
    editions: &[
        Edition {
            id: "lite",
            features: &["probe.items"],
        },
        Edition {
            id: "pro",
            features: &["probe.items", "probe.reports"],
        },
    ],
    i18n: &[("en", r#"{ "product": { "probe": { "brand": "Probe" } } }"#)],
    assets: &[],
};

struct Site {
    database: TestDatabase,
    dir: TempDir,
    config: Config,
}

async fn site() -> Site {
    let database = TestDatabase::create().await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let mut config = database.config();
    config.listen = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    config.socket = dir.path().join("run").join("core.sock");
    config.data_dir = dir.path().join("lib");
    let file = dir.path().join("config.yaml");
    std::fs::write(
        &file,
        format!(
            "listen: {}\nsocket: {}\ndata_dir: {}\ndatabase: {}\nlog: {{ level: warn, format: text }}\n",
            config.listen,
            config.socket.display(),
            config.data_dir.display(),
            config.database.expose(),
        ),
    )
    .expect("the config file is written");
    config.file = file;
    Site {
        database,
        dir,
        config,
    }
}

fn runtime() -> Runtime {
    Runtime::new()
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .product(&PROBE)
}

async fn enable_probe(site: &Site) {
    let args = vec![
        "keel".to_owned(),
        "--config".to_owned(),
        site.config.file.display().to_string(),
        "product".to_owned(),
        "enable".to_owned(),
        "probe".to_owned(),
    ];
    let runtime = runtime();
    let code = tokio::task::spawn_blocking(move || runtime.run_from(args))
        .await
        .expect("the command finishes");
    assert_eq!(code, ExitCode::SUCCESS);
}

async fn boot_features(running: &Running) -> Vec<String> {
    let mut client = Client::connect(running.socket())
        .await
        .expect("the socket accepts the owner");
    match client.boot().await.expect("the socket answers") {
        Envelope::Ok { data, .. } => data.features,
        Envelope::Err { error } => panic!("boot failed: {error:?}"),
    }
}

async fn doctor_status(running: &Running, check: &str) -> Option<String> {
    let mut client = Client::connect(running.socket())
        .await
        .expect("the socket accepts the owner");
    let envelope = client
        .call_as(
            "keel.doctor.run",
            json!({}),
            None,
            keel_kernel::dispatcher::CallOptions::default(),
        )
        .await
        .expect("the socket answers");
    let Envelope::Ok { data, .. } = envelope else {
        panic!("keel.doctor.run failed: {envelope:?}");
    };
    data["data"]
        .as_array()
        .expect("the rows of the report")
        .iter()
        .find(|row| row["check"] == check)
        .map(|row| {
            format!(
                "{} {}",
                row["status"].as_str().unwrap(),
                row["message"].as_str().unwrap()
            )
        })
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installation_holding_a_lease_starts_with_every_feature_and_no_trace_of_the_module() {
    let site = site().await;
    enable_probe(&site).await;
    runtime()
        .start(&site.config)
        .await
        .expect("the installation starts")
        .stop()
        .await
        .expect("the installation stops");
    let database = &site.database;
    database
        .rows(
            "INSERT INTO keel_kv (key, value) VALUES \
             ('license_lease', '\"signed lease text\"'), ('license_clock', '\"2026-12-01T00:00:00Z\"') \
             RETURNING key",
        )
        .await;
    database
        .rows(
            "INSERT INTO keel_module (id, version, state, installed_at, updated_at) \
             VALUES ('license', '0.7.0-rc.3', 'active', now(), now()) RETURNING id",
        )
        .await;
    database
        .rows(
            "INSERT INTO notify_problem (id, key, subject, severity, params_json, source, raised_at, updated_at) \
             VALUES ('01PROBLEMLICENSEEXPIRED000', 'license.expired', 'installation', 'critical', '{}', 'license.lease', now(), now()) \
             RETURNING id",
        )
        .await;
    for ledger in [
        "DELETE FROM keel_migration WHERE name LIKE '%1798113600000' RETURNING name",
        "DELETE FROM keel_migration_notify WHERE name LIKE '%1798113600500' RETURNING name",
    ] {
        assert_eq!(database.rows(ledger).await.len(), 1, "{ledger}");
    }

    let running = runtime()
        .start(&site.config)
        .await
        .expect("the updated installation starts");
    assert_eq!(
        boot_features(&running).await,
        ["probe.items", "probe.reports"]
    );
    assert_eq!(
        doctor_status(&running, "orphans").await.as_deref(),
        Some("ok no module is orphaned")
    );
    assert_eq!(doctor_status(&running, "license").await, None);
    running.stop().await.expect("the installation stops");

    assert_eq!(
        database
            .rows("SELECT count(*)::text FROM keel_module WHERE id = 'license'")
            .await,
        ["0"]
    );
    assert_eq!(
        database
            .rows(
                "SELECT count(*)::text FROM notify_problem \
                 WHERE source = 'license.lease' AND cleared_at IS NULL"
            )
            .await,
        ["0"]
    );
    assert_eq!(
        database
            .rows("SELECT key FROM keel_kv WHERE key LIKE 'license%' ORDER BY key")
            .await,
        ["license_clock", "license_lease"]
    );
    drop(site.dir);
    site.database.finish().await;
}
