use std::fs::{self, File};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;

use keel_host::api::{
    Host, HostExecutor, Origin, ServiceStatus, SoftwareOptions, SoftwarePhase, SoftwarePresence,
};
use keel_testkit::{Harness, SoftwareHost};

const SERVICE: &str = "postgresql@17-clients";
const MAIN_PORT: u16 = 5432;
const ALLOWED: &str = "  software: { allow: [postgresql] }\n";
const CONF: &str = "etc/postgresql/17/clients";
const DATA: &str = "var/lib/postgresql/17/clients";
const TMPFILES: &str = "etc/tmpfiles.d/keel-panel-pg.conf";
const DROP_IN: &str = "etc/systemd/system/postgresql@17-clients.service.d";

struct Site {
    server: SoftwareHost,
    harness: Harness,
    executor: Arc<dyn HostExecutor>,
    dir: tempfile::TempDir,
}

impl Site {
    async fn new(policy: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = SoftwareHost::new(dir.path()).unwrap();
        server.postgres_server("17", "main", MAIN_PORT).unwrap();
        let policy = format!(
            "policy:\n  products: {{ probe: {{}} }}\n{policy}  tools: {{ {} }}\n",
            server.tools()
        );
        let harness = Harness::new()
            .module(&keel_host::MODULE)
            .agent(&policy)
            .boot()
            .await;
        let executor = harness
            .registry()
            .services()
            .get::<dyn HostExecutor>()
            .expect("the host module provides the executor");
        Self {
            server,
            harness,
            executor,
            dir,
        }
    }

    fn host(&self) -> Host<'_> {
        self.executor
            .on(Origin::installation("probe", "req-postgres"))
    }

    fn file(&self, path: &str) -> String {
        fs::read_to_string(self.server.system(path)).unwrap()
    }

    fn has(&self, path: &str) -> bool {
        self.server.system(path).exists()
    }

    async fn install(&self, port: Option<u16>) -> Result<String, String> {
        self.host()
            .software()
            .install_with("postgresql", &[], &SoftwareOptions { port })
            .await
            .map_err(|error| error.key().to_owned())
    }

    async fn installed(&self, port: u16) {
        let job = self.install(Some(port)).await.unwrap();
        assert_eq!(self.end(&job).await, (SoftwarePhase::Done, None));
    }

    async fn remove(&self) -> (SoftwarePhase, Option<String>) {
        let job = self
            .host()
            .software()
            .remove("postgresql", &[])
            .await
            .unwrap();
        self.end(&job).await
    }

    async fn end(&self, job: &str) -> (SoftwarePhase, Option<String>) {
        self.server.run_job().unwrap();
        let progress = self.host().software().progress(job, 0).await.unwrap();
        (progress.state, progress.error.map(|error| error.key))
    }

    async fn presence(&self) -> SoftwarePresence {
        let list = self.host().software().list().await.unwrap();
        let program = list.programs.iter().find(|one| one.id == "postgresql");
        program.unwrap().state
    }

    async fn status(&self) -> Option<ServiceStatus> {
        let listed = self.host().services().status().await.unwrap();
        listed.into_iter().find(|status| status.name == SERVICE)
    }

    async fn refused(&self, verb: &str, service: &str) -> String {
        let host = self.host();
        let services = host.services();
        let done = match verb {
            "reload" => services.reload(service, None).await,
            "restart" => services.restart(service, None).await,
            "start" => services.start(service, None).await,
            "stop" => services.stop(service).await,
            "enable" => services.enable(service).await,
            _ => services.disable(service).await,
        };
        done.unwrap_err().key().to_owned()
    }
}

fn vacant() -> u16 {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    socket.local_addr().unwrap().port()
}

#[tokio::test]
async fn the_server_for_clients_is_made_turned_off_and_on_and_removed_only_when_it_is_empty() {
    let site = Site::new(ALLOWED).await;
    let postgres = site.host();
    let postgres = postgres.postgres();
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    assert_eq!(postgres.cluster().await.unwrap(), None);
    assert!(!site.status().await.unwrap().installed);

    let port = vacant();
    site.installed(port).await;
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    let cluster = postgres.cluster().await.unwrap().unwrap();
    assert_eq!(
        (cluster.port, cluster.running, cluster.enabled),
        (port, true, true)
    );
    assert_eq!(
        (cluster.version.as_str(), cluster.service.as_str()),
        ("17", SERVICE)
    );
    assert!(cluster.data_bytes.unwrap() > 0);
    let run = site.server.system("run/keel-panel-pg");
    assert_eq!(
        site.file(&format!("{CONF}/pg_hba.conf")),
        "local all keel-panel-pg peer\nhost all all 127.0.0.1/32 scram-sha-256\n"
    );
    let settings = site.file(&format!("{CONF}/conf.d/keel-panel.conf"));
    assert!(
        settings.contains("listen_addresses = '127.0.0.1'\n"),
        "{settings}"
    );
    let pid = format!("PIDFile={}/17-clients.pid\n", run.display());
    assert!(
        site.file(&format!("{DROP_IN}/keel-panel.conf"))
            .contains(&pid)
    );
    assert!(site.has(TMPFILES));

    site.installed(port).await;
    let made = site.server.calls().unwrap();
    let made = made
        .iter()
        .filter(|call| call.starts_with("pg_createcluster"));
    assert_eq!(made.count(), 1);

    let host = site.host();
    let services = host.services();
    services.disable(SERVICE).await.unwrap();
    assert_eq!(site.file(&format!("{CONF}/start.conf")), "disabled\n");
    let status = site.status().await.unwrap();
    assert_eq!(
        (status.state.as_str(), status.enabled),
        ("inactive", Some(false))
    );
    for verb in ["start", "restart"] {
        assert_eq!(site.refused(verb, SERVICE).await, "host.error.stopped");
    }
    assert_eq!(site.remove().await.1.as_deref(), Some("host.error.stopped"));
    services.enable(SERVICE).await.unwrap();
    assert_eq!(site.file(&format!("{CONF}/start.conf")), "auto\n");
    let status = site.status().await.unwrap();
    assert_eq!(
        (status.state.as_str(), status.enabled),
        ("active", Some(true))
    );

    site.server.postgres_holds("the database shop\n").unwrap();
    assert_eq!(site.remove().await.1.as_deref(), Some("host.error.held"));
    site.server.postgres_holds("").unwrap();
    let created = site.server.system(&format!("{DATA}/base/16384"));
    fs::create_dir(&created).unwrap();
    assert_eq!(site.remove().await.1.as_deref(), Some("host.error.held"));
    assert!(postgres.cluster().await.unwrap().unwrap().running);
    fs::remove_dir(&created).unwrap();
    assert_eq!(site.remove().await, (SoftwarePhase::Done, None));
    for path in [CONF, DATA, TMPFILES, DROP_IN] {
        assert!(!site.has(path), "{path}");
    }
    assert!(site.has("var/lib/postgresql/17/main/PG_VERSION"));
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    let calls = site.server.calls().unwrap();
    for never in ["apt-get remove", "pg_dropcluster 17 main"] {
        assert!(
            !calls.iter().any(|call| call.starts_with(never)),
            "{calls:?}"
        );
    }
    for unit in ["postgresql@17-main", "postgresql.service"] {
        assert!(!calls.iter().any(|call| call.contains(unit)), "{calls:?}");
    }
    site.harness.finish().await;
}

#[tokio::test]
async fn every_login_has_a_new_password_that_no_process_journal_or_error_shows() {
    let site = Site::new(ALLOWED).await;
    let journal = site.dir.path().join("journal");
    tracing_subscriber::fmt()
        .with_writer(File::create(&journal).unwrap())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .init();
    let host = site.host();
    let postgres = host.postgres();
    let missing = postgres.login().await.unwrap_err();
    assert_eq!(missing.key(), "host.error.not_found");
    let port = vacant();
    site.installed(port).await;
    let first = postgres.login().await.unwrap();
    let second = postgres.login().await.unwrap();
    assert_eq!(
        (first.host.as_str(), first.port, first.user.as_str()),
        ("127.0.0.1", port, "keel")
    );
    assert_eq!(first.password.len(), 64);
    assert_ne!(first.password, second.password);
    let sql = site.server.sql().unwrap();
    assert!(sql.contains("PASSWORD 'SCRAM-SHA-256$4096:"), "{sql}");
    site.server.sql_fails().unwrap();
    let failed = postgres.login().await.unwrap_err();
    assert_eq!(failed.key(), "host.error.exec_failed");
    let failed = format!("{failed:?}");
    assert!(
        failed.contains("[hidden]") && !failed.contains("SCRAM-SHA-256$"),
        "{failed}"
    );
    let written = fs::read_to_string(&journal).unwrap();
    assert!(written.contains("op=host.postgres.login"), "{written}");
    let calls = site.server.calls().unwrap().join("\n");
    for password in [&first.password, &second.password] {
        for (place, text) in [("sql", &sql), ("journal", &written), ("arguments", &calls)] {
            assert!(!text.contains(password.as_str()), "{place}");
        }
    }
    assert!(!written.contains("SCRAM-SHA-256$") && !calls.contains("SCRAM-SHA-256$"));
    site.harness.finish().await;
}

#[tokio::test]
async fn an_interrupted_creation_is_finished_by_a_repeat_and_a_foreign_server_is_left_alone() {
    let site = Site::new(ALLOWED).await;
    site.server.postgres_creation_breaks().unwrap();
    let port = vacant();
    let job = site.install(Some(port)).await.unwrap();
    let broken = site.end(&job).await;
    assert_eq!(broken.1.as_deref(), Some("host.error.exec_failed"));
    assert!(site.has(&format!("{DATA}/PG_VERSION")));
    assert_eq!(site.presence().await, SoftwarePresence::Partial);
    assert_eq!(site.host().postgres().cluster().await.unwrap(), None);
    assert_eq!(
        site.refused("start", SERVICE).await,
        "host.error.interrupted"
    );
    site.installed(port).await;
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    assert_eq!(site.remove().await, (SoftwarePhase::Done, None));

    site.server.postgres_server("17", "clients", port).unwrap();
    let before = site.server.calls().unwrap().len();
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    assert_eq!(site.install(None).await.unwrap_err(), "host.error.foreign");
    assert_eq!(site.remove().await.1.as_deref(), Some("host.error.foreign"));
    assert_eq!(site.host().postgres().cluster().await.unwrap(), None);
    assert!(!site.status().await.unwrap().installed);
    for verb in ["reload", "restart", "start", "stop", "enable", "disable"] {
        assert_eq!(site.refused(verb, SERVICE).await, "host.error.foreign");
    }
    assert_eq!(site.file(&format!("{DATA}/PG_VERSION")), "17");
    let calls = site.server.calls().unwrap().split_off(before);
    let acts = [
        "pg_dropcluster",
        "pg_createcluster",
        "systemctl stop",
        "systemctl start",
    ];
    assert!(
        !calls
            .iter()
            .any(|call| acts.iter().any(|act| call.starts_with(act))),
        "{calls:?}"
    );
    site.harness.finish().await;
}

#[tokio::test]
async fn a_port_that_cannot_be_used_is_refused_before_any_work() {
    let site = Site::new(ALLOWED).await;
    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    for port in [80, MAIN_PORT, taken.local_addr().unwrap().port()] {
        assert_eq!(
            site.install(Some(port)).await.unwrap_err(),
            "host.error.port",
            "{port}"
        );
    }
    let options = SoftwareOptions {
        port: Some(vacant()),
    };
    let host = site.host();
    let php = host.software().install_with("php", &["gd"], &options).await;
    assert_eq!(php.unwrap_err().key(), "host.error.args");
    let calls = site.server.calls().unwrap();
    assert!(
        !calls.iter().any(|call| call.starts_with("systemd-run")),
        "{calls:?}"
    );
    let job = site.install(None).await.unwrap();
    assert_eq!(site.end(&job).await, (SoftwarePhase::Done, None));
    let cluster = host.postgres().cluster().await.unwrap().unwrap();
    assert!(cluster.port > MAIN_PORT, "{}", cluster.port);
    let other = site.install(Some(cluster.port - 1)).await;
    assert_eq!(other.unwrap_err(), "host.error.port");
    site.harness.finish().await;
}

#[tokio::test]
async fn the_database_of_the_panel_is_out_of_reach_and_the_service_for_clients_follows_the_program()
{
    let own = [
        "postgresql",
        "postgresql.service",
        "postgresql@17-main",
        "system-postgresql.slice",
    ];
    let services = format!("  services: [{}, {SERVICE}]\n", own.join(", "));
    let packages = "  packages: { allow: [postgresql, openssl] }\n";
    let site = Site::new(&format!("{services}{packages}")).await;
    let verbs = ["reload", "restart", "start", "stop", "enable", "disable"];
    for service in own {
        for verb in verbs {
            assert_eq!(
                site.refused(verb, service).await,
                "host.error.policy",
                "{verb} {service}"
            );
        }
    }
    let host = site.host();
    let names: Vec<String> = host
        .services()
        .status()
        .await
        .unwrap()
        .into_iter()
        .map(|one| one.name)
        .collect();
    assert_eq!(names, [SERVICE]);
    site.server
        .also_plans("Remv postgresql-17 [17.12]\n")
        .unwrap();
    for package in ["postgresql", "openssl"] {
        let kept = host.pkg().remove(&[package]).await.unwrap_err();
        assert_eq!(kept.key(), "host.error.policy", "{package}");
    }
    let calls = site.server.calls().unwrap();
    for act in [
        "systemctl re",
        "systemctl st",
        "systemctl enable",
        "systemctl disable",
    ] {
        assert!(!calls.iter().any(|call| call.starts_with(act)), "{calls:?}");
    }
    site.harness.finish().await;

    let site = Site::new(&format!("{services}  software: {{ allow: [nginx] }}\n")).await;
    for verb in verbs {
        assert_eq!(
            site.refused(verb, SERVICE).await,
            "host.error.policy",
            "{verb}"
        );
    }
    assert_eq!(site.status().await, None);
    let login = site.host().postgres().login().await.unwrap_err();
    assert_eq!(login.key(), "host.error.policy");
    site.harness.finish().await;
}
