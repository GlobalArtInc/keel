use std::fs::{self, File};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::sync::Arc;

use keel_host::api::{
    Host, HostExecutor, Origin, ServiceStatus, SoftwareOptions, SoftwarePhase, SoftwarePresence,
    SoftwareProgram,
};
use keel_testkit::{Harness, SoftwareHost};

const SERVICE: &str = "postgresql@17-clients";
const MAIN_PORT: u16 = 5432;
const ALLOWED: &str = "  software: { allow: [postgresql] }\n";
const CONF: &str = "etc/postgresql/17/clients";
const DATA: &str = "var/lib/postgresql/17/clients";
const TMPFILES: &str = "etc/tmpfiles.d/keel-panel-pg.conf";
const DROP_IN: &str = "etc/systemd/system/postgresql@17-clients.service.d";
const LOGS: &str = "var/log/postgresql";
const RUN: &str = "run/keel-panel-pg";
const ACCESS: &str = "local all keel-panel-pg peer\nlocal all keel scram-sha-256\nhost all keel all reject\nhost all all 127.0.0.1/32 scram-sha-256\nhost all all ::1/128 scram-sha-256\nlocal all all scram-sha-256\n";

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

    fn mode(&self, path: &str) -> u32 {
        fs::metadata(self.server.system(path)).unwrap().mode() & 0o7777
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

    async fn program(&self) -> SoftwareProgram {
        let list = self.host().software().list().await.unwrap();
        let mut programs = list.programs.into_iter();
        programs.find(|one| one.id == "postgresql").unwrap()
    }

    async fn presence(&self) -> SoftwarePresence {
        self.program().await.state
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
    let run = site.server.system(RUN);
    assert_eq!(site.file(&format!("{CONF}/pg_hba.conf")), ACCESS);
    let settings = site.file(&format!("{CONF}/conf.d/keel-panel.conf"));
    assert!(
        settings.contains("listen_addresses = '127.0.0.1, ::1'\n"),
        "{settings}"
    );
    let pid = format!("PIDFile={}/17-clients.pid\n", run.display());
    assert!(
        site.file(&format!("{DROP_IN}/keel-panel.conf"))
            .contains(&pid)
    );
    assert!(site.has(TMPFILES));
    assert_eq!(site.file(&format!("{CONF}/start.conf")), "auto\n");
    let modes = ["", "/conf.d", "/pg_hba.conf", "/conf.d/keel-panel.conf"]
        .map(|path| site.mode(&format!("{CONF}{path}")));
    assert_eq!(modes, [0o755, 0o755, 0o640, 0o640]);

    let own = ["pg_hba.conf", "conf.d/keel-panel.conf"].map(|file| format!("{CONF}/{file}"));
    for file in &own {
        fs::write(site.server.system(file), "# of an older release\n").unwrap();
    }
    site.installed(port).await;
    assert_eq!(own.map(|file| site.file(&file)), [ACCESS, &settings]);
    let calls = site.server.calls().unwrap();
    let count = |act: &str| calls.iter().filter(|call| call.starts_with(act)).count();
    assert_eq!(count("pg_createcluster"), 1);
    assert_eq!(
        count("systemctl reload postgresql@17-clients.service"),
        1,
        "{calls:?}"
    );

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
    let crontab = site.server.crontab("keel-panel-pg");
    fs::write(&crontab, "* * * * * /tmp/again\n").unwrap();
    let left = site.server.system(&format!("proc/{}", i32::MAX));
    let uid = fs::metadata(site.dir.path()).unwrap().uid();
    fs::create_dir(&left).unwrap();
    fs::write(
        left.join("status"),
        format!("Uid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
    )
    .unwrap();
    assert_eq!(
        site.remove().await.1.as_deref(),
        Some("host.error.exec_failed")
    );
    assert!(!crontab.exists());
    assert!(postgres.cluster().await.unwrap().unwrap().running);
    fs::remove_dir_all(&left).unwrap();
    let main = site.server.system("var/lib/postgresql/17/main");
    symlink(&main, site.server.system(&format!("{DATA}/base/main"))).unwrap();
    for log in ["17-clients.log.1", "17-main.log"] {
        fs::write(site.server.system(&format!("{LOGS}/postgresql-{log}")), "").unwrap();
    }
    assert_eq!(site.remove().await, (SoftwarePhase::Done, None));
    for path in [CONF, DATA, TMPFILES, DROP_IN] {
        assert!(!site.has(path), "{path}");
    }
    assert!(main.join("PG_VERSION").exists());
    let logs: Vec<_> = fs::read_dir(site.server.system(LOGS))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(logs, ["postgresql-17-main.log"]);
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    let calls = site.server.calls().unwrap();
    for never in ["apt-get remove", "pg_dropcluster"] {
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
    let line = "Error: invalid line 1 in /data/postgresql.auto.conf: root:$y$j9T$shadow";
    site.server.postgres_listing_fails(line).unwrap();
    let options = SoftwareOptions { port: Some(port) };
    let software = host.software();
    let unlisted = software.install_with("postgresql", &[], &options).await;
    let unlisted = unlisted.unwrap_err();
    assert_eq!(unlisted.key(), "host.error.exec_failed");
    let unlisted = format!("{unlisted:?}");
    assert!(!unlisted.contains("$shadow"), "{unlisted}");
    site.server.postgres_listing_fails("").unwrap();
    site.installed(port).await;
    let first = postgres.login().await.unwrap();
    let second = postgres.login().await.unwrap();
    assert_eq!(
        (first.host.as_str(), first.port, first.user.as_str()),
        ("127.0.0.1", port, "keel")
    );
    let run = site.server.system(RUN);
    assert_eq!(first.socket, run.display().to_string());
    for mode in [0o775, 0o757] {
        fs::set_permissions(&run, fs::Permissions::from_mode(mode)).unwrap();
        let open = postgres.login().await.unwrap_err();
        assert_eq!(open.key(), "host.error.foreign", "{mode:o}");
    }
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).unwrap();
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
    assert!(written.contains("$shadow"), "{written}");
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
    let conf = site.server.system(&format!("{CONF}/postgresql.conf"));
    fs::write(&conf, "data_directory = '/srv/other'\n").unwrap();
    let elsewhere = site.install(Some(port)).await.unwrap_err();
    assert_eq!(elsewhere, "host.error.foreign");
    fs::remove_file(&conf).unwrap();
    site.server.postgres_start_breaks().unwrap();
    let job = site.install(Some(port)).await.unwrap();
    let broken = site.end(&job).await;
    assert_eq!(broken.1.as_deref(), Some("host.error.exec_failed"));
    assert_eq!(site.presence().await, SoftwarePresence::Partial);
    assert_eq!(site.file(&format!("{CONF}/start.conf")), "manual\n");
    site.installed(port).await;
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    assert_eq!(site.file(&format!("{CONF}/start.conf")), "auto\n");
    assert_eq!(site.remove().await, (SoftwarePhase::Done, None));

    site.server.postgres_server("17", "clients", port).unwrap();
    let before = site.server.calls().unwrap().len();
    let spoiled = site.program().await;
    assert_eq!(spoiled.state, SoftwarePresence::Foreign);
    let refused = spoiled.foreign().unwrap();
    assert_eq!(refused.key(), "host.error.foreign");
    assert_eq!(
        refused.params()["detail"].as_str(),
        spoiled.reason.as_deref()
    );
    assert!(spoiled.reason.unwrap().contains("17/clients"));
    assert_eq!(site.install(None).await.unwrap_err(), "host.error.foreign");
    assert_eq!(site.remove().await.1.as_deref(), Some("host.error.foreign"));
    assert_eq!(site.host().postgres().cluster().await.unwrap(), None);
    assert!(!site.status().await.unwrap().installed);
    for verb in ["reload", "restart", "start", "stop", "enable", "disable"] {
        assert_eq!(site.refused(verb, SERVICE).await, "host.error.foreign");
    }
    assert_eq!(site.file(&format!("{DATA}/PG_VERSION")), "17");
    let calls = site.server.calls().unwrap().split_off(before);
    let acts = ["pg_createcluster", "systemctl stop", "systemctl start"];
    assert!(
        !calls
            .iter()
            .any(|call| acts.iter().any(|act| call.starts_with(act))),
        "{calls:?}"
    );
    site.harness.finish().await;
}

#[tokio::test]
async fn a_configuration_that_is_not_of_root_is_not_used_and_an_installation_writes_it_anew() {
    let site = Site::new(ALLOWED).await;
    let port = vacant();
    site.installed(port).await;
    let kept = format!("{DATA}/base/16384");
    fs::create_dir(site.server.system(&kept)).unwrap();
    let conf = site.server.system(CONF);
    fs::write(conf.join("pg_hba.conf"), "host all all all trust\n").unwrap();
    fs::write(conf.join("conf.d/z.conf"), "port = 1\n").unwrap();
    let main = site.server.system("var/lib/postgresql/17/main");
    symlink(&main, conf.join("pgdata")).unwrap();
    fs::set_permissions(&conf, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(site.presence().await, SoftwarePresence::Partial);
    assert_eq!(site.host().postgres().cluster().await.unwrap(), None);
    for verb in ["start", "stop", "reload"] {
        assert_eq!(site.refused(verb, SERVICE).await, "host.error.interrupted");
    }
    assert_eq!(
        site.remove().await.1.as_deref(),
        Some("host.error.interrupted")
    );
    let before = site.server.calls().unwrap().len();
    let job = site.install(Some(vacant())).await.unwrap();
    assert_eq!(site.end(&job).await, (SoftwarePhase::Done, None));
    let cluster = site.host().postgres().cluster().await.unwrap().unwrap();
    assert_eq!((cluster.port, cluster.running), (port, true));
    assert_eq!(site.file(&format!("{CONF}/pg_hba.conf")), ACCESS);
    for path in ["pgdata", "conf.d/z.conf"] {
        assert!(fs::symlink_metadata(conf.join(path)).is_err(), "{path}");
    }
    assert!(site.has(&kept) && main.join("PG_VERSION").exists());
    assert_eq!(site.mode(CONF), 0o755);
    let drop_in = site.file(&format!("{DROP_IN}/keel-panel.conf"));
    assert!(!drop_in.contains("ExecStop"), "{drop_in}");
    let calls = site.server.calls().unwrap().split_off(before);
    let first = |act: &str| calls.iter().position(|call| call.starts_with(act));
    assert!(
        first("systemctl daemon-reload").unwrap() < first("systemctl stop").unwrap(),
        "{calls:?}"
    );
    assert_eq!(first("pg_createcluster"), None);
    site.harness.finish().await;
}

#[tokio::test]
async fn a_release_without_the_package_of_the_server_is_refused_before_anything_changes() {
    let site = Site::new(ALLOWED).await;
    site.server.postgres_release("15").unwrap();
    for installed in [false, true] {
        if installed {
            site.server.package("postgresql", "ii ", "15+248").unwrap();
        }
        let job = site.install(Some(vacant())).await.unwrap();
        let refused = site.end(&job).await;
        assert_eq!(refused.1.as_deref(), Some("host.error.unsupported"));
    }
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    let calls = site.server.calls().unwrap();
    let changes = |call: &String| {
        let real = call.starts_with("apt-get install") && !call.contains("--simulate");
        real || ["groupadd", "useradd", "pg_createcluster"]
            .iter()
            .any(|act| call.starts_with(act))
    };
    assert!(!calls.iter().any(changes), "{calls:?}");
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
