use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::sync::Arc;

use keel_host::api::{
    Host, HostExecutor, Origin, SoftwareFailure, SoftwarePresence, SoftwareProgram,
};
use keel_testkit::{Harness, SoftwareHost};

const UNIT: &str = "mariadb.service";
const SETTINGS: &str = "etc/mysql/mariadb.conf.d/70-keel-panel.cnf";
const LOCAL_ONLY: &str = "[mysqld]\nbind-address = 127.0.0.1\n";
const DATA: &str = "var/lib/mysql";
const VERSION: &str = "1:11.8.3-0+deb13u1";
const LISTENER: &str = "   0: 00000000:0CEA 00000000:0000 0A 00000000:00000000\n";
const LOCAL_LISTENER: &str = "   0: 0100007F:0CEA 00000000:0000 0A 00000000:00000000\n";
const SOCKET: &str = "mariadb.socket";
const CHANGES: [&str; 5] = [
    "apt-get install",
    "apt-get remove",
    "systemctl enable",
    "systemctl disable",
    "systemctl stop",
];

struct Site {
    server: SoftwareHost,
    harness: Harness,
    executor: Arc<dyn HostExecutor>,
    dir: tempfile::TempDir,
}

impl Site {
    async fn new() -> Self {
        Self::under("services: [mariadb]").await
    }

    async fn under(services: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = SoftwareHost::new(dir.path()).unwrap();
        let policy = format!(
            "policy:\n  products: {{ probe: {{}} }}\n  software: {{ allow: [mariadb] }}\n  exec_allow: [{{ {} }}]\n  {services}\n  tools: {{ {} }}\n",
            server.mariadb_client(),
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

    async fn standing() -> Self {
        let site = Self::new().await;
        for package in ["mariadb-server", "mariadb-client"] {
            site.server.package(package, "ii ", VERSION).unwrap();
        }
        site.server.unit(UNIT, "active").unwrap();
        site.server.unit_file(UNIT, "enabled").unwrap();
        site
    }

    fn host(&self) -> Host<'_> {
        self.executor.on(Origin::installation("probe", "req-maria"))
    }

    async fn install(&self) -> Option<SoftwareFailure> {
        let job = self.host().software().install("mariadb", &[]).await;
        self.end(&job.unwrap()).await
    }

    async fn remove(&self) -> Option<SoftwareFailure> {
        let job = self.host().software().remove("mariadb", &[]).await;
        self.end(&job.unwrap()).await
    }

    async fn end(&self, job: &str) -> Option<SoftwareFailure> {
        self.server.run_job().unwrap();
        self.host().software().progress(job, 0).await.unwrap().error
    }

    async fn program(&self) -> SoftwareProgram {
        let list = self.host().software().list().await.unwrap();
        let mut programs = list.programs.into_iter();
        programs.find(|one| one.id == "mariadb").unwrap()
    }

    async fn presence(&self) -> SoftwarePresence {
        let program = self.program().await;
        assert!(program.installable && program.removable && program.allowed);
        program.state
    }

    fn changes(&self) -> Vec<String> {
        let calls = self.server.calls().unwrap();
        calls
            .into_iter()
            .filter(|call| CHANGES.iter().any(|change| call.starts_with(change)))
            .filter(|call| !call.contains("--simulate") && !call.contains("--print-uris"))
            .collect()
    }

    async fn service(&self, verb: &str, name: &str) -> Option<String> {
        let host = self.host();
        let services = host.services();
        let done = match verb {
            "restart" => services.restart(name, None).await,
            "start" => services.start(name, None).await,
            "enable" => services.enable(name).await,
            "stop" => services.stop(name).await,
            _ => services.disable(name).await,
        };
        done.err().map(|error| error.key().to_owned())
    }

    fn unit(&self) -> String {
        self.server.unit_state(UNIT).unwrap()
    }
}

fn key(failure: Option<SoftwareFailure>) -> String {
    failure.expect("the job names its error").key
}

#[tokio::test]
async fn an_installation_closes_the_server_before_it_starts_and_a_removal_keeps_the_data() {
    let site = Site::new().await;
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    assert_eq!(site.install().await, None);
    assert_eq!(site.server.mariadb_started_with().unwrap(), LOCAL_ONLY);
    let settings = site.server.system(SETTINGS);
    assert_eq!(fs::metadata(&settings).unwrap().mode() & 0o7777, 0o644);
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    let changes = site.changes();
    let [apt, enable] = changes.as_slice() else {
        panic!("{changes:?}");
    };
    assert!(
        apt.contains(" --no-install-recommends --no-remove ")
            && apt.ends_with(" mariadb-server mariadb-client"),
        "{apt}"
    );
    assert_eq!(enable, "systemctl enable --now mariadb.service");

    let own = format!("{LOCAL_ONLY}max_connections = 50\n");
    fs::write(&settings, &own).unwrap();
    let table = site.server.system(&format!("{DATA}/ibdata1"));
    fs::write(&table, "data").unwrap();
    site.server
        .also_plans("Remv mariadb-plugin-provider-lz4 [1]\n")
        .unwrap();
    assert_eq!(site.remove().await, None);
    site.server.also_plans("").unwrap();
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    let changes = site.changes();
    let removed = &changes[2];
    assert!(
        removed.starts_with("apt-get remove ")
            && removed.contains(" APT::Get::Purge=false ")
            && removed.ends_with(" APT::Get::AutomaticRemove=false mariadb-server"),
        "{removed}"
    );
    assert!(table.exists());

    assert_eq!(site.install().await, None);
    assert_eq!(fs::read_to_string(&settings).unwrap(), own);
    assert!(table.exists());
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    site.harness.finish().await;
}

#[tokio::test]
async fn an_installation_leaves_a_server_that_was_there_before_as_it_is() {
    let site = Site::standing().await;
    site.server.mariadb_listens("0.0.0.0").unwrap();
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    assert_eq!(site.install().await, None);
    assert_eq!(site.changes(), Vec::<String>::new());
    assert!(!site.server.system("etc/mysql").exists());
    assert_eq!(site.unit(), "active");
    site.harness.finish().await;
}

#[tokio::test]
async fn what_stands_in_the_way_of_an_installation_is_refused_before_anything_changes() {
    let site = Site::new().await;
    let data = site.server.system(DATA);
    fs::create_dir_all(site.server.system("var/lib")).unwrap();
    let elsewhere = site.server.system("srv");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, &data).unwrap();
    assert_eq!(key(site.install().await), "host.error.foreign");
    fs::remove_file(&data).unwrap();
    fs::create_dir(&data).unwrap();
    assert_eq!(key(site.install().await), "host.error.foreign");
    fs::remove_dir(&data).unwrap();

    site.server.listeners(LISTENER).unwrap();
    assert_eq!(key(site.install().await), "host.error.port");
    fs::remove_file(site.server.system("proc/net/tcp")).unwrap();
    assert_eq!(key(site.install().await), "host.error.io");
    site.server.listeners("").unwrap();

    site.server
        .package("mysql-server-8.0", "ii ", "8.0.46-1")
        .unwrap();
    assert_eq!(key(site.install().await), "host.error.foreign");
    assert_eq!(site.changes(), Vec::<String>::new());
    assert!(!site.server.system("etc/mysql").exists());
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    site.harness.finish().await;

    let closed = Site::under("services: [nginx]").await;
    let program = closed.program().await;
    let missing = program.missing.expect("the policy lacks the service");
    assert!(!program.allowed);
    assert_eq!(
        (missing.key.as_str(), missing.add.as_slice()),
        ("services", ["mariadb".to_owned()].as_slice())
    );
    let refused = closed.host().software().install("mariadb", &[]).await;
    assert_eq!(refused.unwrap_err().key(), "host.error.policy");
    closed.harness.finish().await;
}

#[tokio::test]
async fn data_the_package_would_move_away_is_not_installed_over() {
    let site = Site::new().await;
    assert_eq!(site.install().await, None);
    assert_eq!(site.remove().await, None);
    let changes = site.changes();
    let flag = site.server.system(&format!("{DATA}/debian-12.3.flag"));
    fs::write(&flag, "").unwrap();
    let failure = site.install().await.expect("the data is newer");
    assert_eq!(failure.key, "host.error.foreign");
    assert!(
        failure.detail.contains("is of version 12.3")
            && failure.detail.contains("it would rename the directory"),
        "{}",
        failure.detail
    );
    assert_eq!(site.changes(), changes);
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    assert!(flag.exists());
    site.harness.finish().await;
}

#[tokio::test]
async fn an_installation_over_an_interrupted_removal_treats_the_server_as_one_that_was_there() {
    let site = Site::standing().await;
    site.server.mariadb_listens("0.0.0.0").unwrap();
    site.server
        .package("mariadb-server", "rH ", VERSION)
        .unwrap();
    site.server.unit(UNIT, "inactive").unwrap();
    site.server.left_mark("mariadb.removing").unwrap();
    let flag = site.server.system(&format!("{DATA}/debian-12.3.flag"));
    fs::create_dir_all(site.server.system(DATA)).unwrap();
    fs::write(&flag, "").unwrap();
    assert_eq!(key(site.install().await), "host.error.foreign");
    fs::remove_file(&flag).unwrap();
    site.server.also_plans("Remv nginx [1]\n").unwrap();
    assert_eq!(key(site.install().await), "host.error.conflict");
    assert_eq!(site.changes(), Vec::<String>::new());
    assert_eq!(site.presence().await, SoftwarePresence::Partial);

    site.server.also_plans("").unwrap();
    site.server.mariadb_stays_down_after_apt().unwrap();
    assert_eq!(site.install().await, None);
    assert_eq!(site.unit(), "active");
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    let changes = site.changes();
    assert!(
        changes.len() == 1 && changes[0].ends_with(" --reinstall mariadb-server"),
        "{changes:?}"
    );
    assert!(!site.server.system("etc/mysql").exists());
    site.harness.finish().await;
}

#[tokio::test]
async fn a_package_another_program_repaired_meanwhile_is_not_unpacked_again() {
    let site = Site::standing().await;
    site.server
        .package("mariadb-server", "rH ", VERSION)
        .unwrap();
    site.server.unit(UNIT, "inactive").unwrap();
    site.server.left_mark("mariadb.removing").unwrap();
    site.server.another_program_mends("mariadb-server").unwrap();
    assert_eq!(site.install().await, None);
    assert_eq!(site.unit(), "active");
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    let changes = site.changes();
    assert_eq!(changes.len(), 1, "{changes:?}");
    site.harness.finish().await;
}

#[tokio::test]
async fn a_new_server_is_not_taken_at_its_word_about_the_network() {
    let site = Site::standing().await;
    let unchecked = || {
        site.server.left_mark("mariadb.installing").unwrap();
        site.server.unit(UNIT, "active").unwrap();
        site.server.unit_file(UNIT, "enabled").unwrap();
    };
    unchecked();
    site.server.listeners(LISTENER).unwrap();
    assert_eq!(key(site.install().await), "host.error.foreign");
    assert_eq!(site.unit(), "inactive");

    unchecked();
    site.server.listeners(LOCAL_LISTENER).unwrap();
    site.server.unit_file(SOCKET, "enabled").unwrap();
    let failure = site.install().await.expect("the socket opens the port");
    assert_eq!(failure.key, "host.error.foreign");
    assert!(failure.detail.contains(SOCKET), "{}", failure.detail);
    assert_eq!(site.unit(), "inactive");
    let calls = site.server.calls().unwrap();
    let touched = |call: &&String| call.contains(SOCKET) && !call.starts_with("systemctl show ");
    assert_eq!(calls.iter().find(touched), None);

    unchecked();
    site.server.unit_file(SOCKET, "disabled").unwrap();
    assert_eq!(site.install().await, None);
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    site.harness.finish().await;
}

#[tokio::test]
async fn an_installation_cut_short_is_partial_until_a_repeat_has_asked_the_server() {
    let site = Site::new().await;
    site.server.mariadb_installation_breaks().unwrap();
    assert_eq!(key(site.install().await), "host.error.exec_failed");
    assert_eq!(site.presence().await, SoftwarePresence::Partial);
    assert_eq!(site.install().await, None);
    assert_eq!(site.server.mariadb_started_with().unwrap(), LOCAL_ONLY);
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    site.harness.finish().await;

    let killed = Site::standing().await;
    killed.server.left_mark("mariadb.installing").unwrap();
    assert_eq!(killed.presence().await, SoftwarePresence::Partial);
    assert_eq!(killed.install().await, None);
    assert_eq!(
        killed.changes(),
        ["systemctl enable --now mariadb.service".to_owned()]
    );
    assert_eq!(killed.presence().await, SoftwarePresence::Installed);
    killed.harness.finish().await;
}

#[tokio::test]
async fn a_new_server_that_answers_the_network_is_stopped_and_stays_unfinished() {
    let site = Site::new().await;
    site.server.mariadb_listens("0.0.0.0").unwrap();
    let failure = site.install().await.expect("the server is open");
    assert_eq!(failure.key, "host.error.foreign");
    assert!(
        failure.detail.contains("it listens on 0.0.0.0"),
        "{}",
        failure.detail
    );
    assert_eq!(site.unit(), "inactive");
    let changes = site.changes();
    assert_eq!(
        changes.last().map(String::as_str),
        Some("systemctl disable --now mariadb.service")
    );
    assert_eq!(site.presence().await, SoftwarePresence::Partial);
    site.server.mariadb_listens("127.0.0.1").unwrap();
    assert_eq!(site.install().await, None);
    assert_eq!(site.unit(), "active");
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    site.harness.finish().await;
}

#[tokio::test]
async fn a_server_nobody_has_checked_is_not_started_by_the_operations_of_services() {
    let site = Site::under("services: [mariadb, mysql, nginx]").await;
    site.server.mariadb_listens("0.0.0.0").unwrap();
    assert_eq!(key(site.install().await), "host.error.foreign");
    for (verb, name) in [
        ("start", "mariadb"),
        ("restart", "mariadb"),
        ("enable", "mariadb"),
        ("start", "mysql"),
    ] {
        let refused = site.service(verb, name).await;
        assert_eq!(refused.as_deref(), Some("host.error.interrupted"), "{verb}");
    }
    assert_eq!(site.unit(), "inactive");
    for (verb, name) in [
        ("stop", "mariadb"),
        ("disable", "mariadb"),
        ("start", "nginx"),
    ] {
        assert_eq!(site.service(verb, name).await, None, "{verb} {name}");
    }
    let mark = site.dir.path().join("jobs/mariadb.installing");
    fs::write(&mark, "{").unwrap();
    let unread = site.service("start", "mariadb").await;
    assert_eq!(unread.as_deref(), Some("host.error.io"));
    fs::write(&mark, "true").unwrap();
    site.server.mariadb_listens("127.0.0.1").unwrap();
    assert_eq!(site.install().await, None);
    assert_eq!(site.service("restart", "mariadb").await, None);
    site.harness.finish().await;
}

#[tokio::test]
async fn a_server_nobody_has_checked_is_removed_unasked_only_while_it_is_down() {
    let site = Site::standing().await;
    site.server.left_mark("mariadb.installing").unwrap();
    site.server
        .mariadb_holds(&[("database", "shop", "")])
        .unwrap();
    assert_eq!(key(site.remove().await), "host.error.held");
    assert_eq!(site.unit(), "active");

    site.server.unit(UNIT, "inactive").unwrap();
    site.server.mariadb_wakes_with_dpkg().unwrap();
    assert_eq!(key(site.remove().await), "host.error.held");
    assert_eq!(site.unit(), "inactive");
    assert_eq!(site.presence().await, SoftwarePresence::Partial);

    assert_eq!(site.remove().await, None);
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    assert!(!site.dir.path().join("jobs/mariadb.installing").exists());
    site.harness.finish().await;
}

#[tokio::test]
async fn a_server_that_is_used_or_cannot_say_so_is_not_removed() {
    let site = Site::standing().await;
    for (row, name) in [
        (("database", "shop", ""), "the database shop"),
        (("user", "shop", "%"), "the user shop@%"),
    ] {
        site.server.mariadb_holds(&[row]).unwrap();
        let failure = site.remove().await.expect("the server is used");
        assert_eq!(failure.key, "host.error.held");
        assert!(failure.detail.contains(name), "{}", failure.detail);
    }
    site.server.mariadb_holds(&[]).unwrap();
    site.server
        .also_plans("Remv default-mysql-server [1]\n")
        .unwrap();
    let failure = site.remove().await.expect("another package goes with it");
    assert_eq!(failure.key, "host.error.conflict");
    assert!(
        failure.detail.contains("default-mysql-server"),
        "{}",
        failure.detail
    );
    site.server.also_plans("").unwrap();
    assert_eq!(site.unit(), "active");
    site.server.unit(UNIT, "inactive").unwrap();
    assert_eq!(key(site.remove().await), "host.error.stopped");
    assert_eq!(site.changes(), Vec::<String>::new());
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    site.harness.finish().await;
}

#[tokio::test]
async fn a_removal_cut_short_is_finished_without_asking_a_server_that_is_already_down() {
    let site = Site::standing().await;
    site.server
        .package("mariadb-server", "rF ", VERSION)
        .unwrap();
    site.server.unit(UNIT, "inactive").unwrap();
    assert_eq!(key(site.remove().await), "host.error.stopped");
    site.server.left_mark("mariadb.removing").unwrap();
    site.server
        .package("mariadb-server", "iF ", VERSION)
        .unwrap();
    assert_eq!(key(site.remove().await), "host.error.stopped");
    site.server
        .package("mariadb-server", "rF ", VERSION)
        .unwrap();
    assert_eq!(site.presence().await, SoftwarePresence::Partial);
    assert_eq!(site.remove().await, None);
    assert_eq!(site.presence().await, SoftwarePresence::Absent);
    site.harness.finish().await;
}

#[tokio::test]
async fn a_removal_apt_refuses_leaves_the_server_running_and_whole() {
    let site = Site::standing().await;
    site.server
        .refuses("E: Sub-process /usr/bin/dpkg returned an error code (1)")
        .unwrap();
    assert_eq!(key(site.remove().await), "host.error.exec_failed");
    assert_eq!(site.unit(), "active");
    assert_eq!(site.presence().await, SoftwarePresence::Installed);
    let changes = site.changes();
    assert!(
        changes.len() == 1 && changes[0].starts_with("apt-get remove "),
        "{changes:?}"
    );
    site.harness.finish().await;
}

#[tokio::test]
async fn the_package_operations_do_not_touch_the_server() {
    let site = Site::under(
        "services: [mariadb]\n  packages: { allow: [mariadb-server, mariadb-server-core, mariadb-client] }",
    )
    .await;
    site.server
        .also_plans("Remv mariadb-server [1:11.8.9]\n")
        .unwrap();
    let host = site.host();
    let packages = host.pkg();
    let refused = [
        packages.install(&["mariadb-server"]).await.unwrap_err(),
        packages.remove(&["mariadb-server"]).await.unwrap_err(),
        packages.remove(&["mariadb-server-core"]).await.unwrap_err(),
        packages.remove(&["mariadb-client"]).await.unwrap_err(),
    ];
    for error in refused {
        assert_eq!(error.key(), "host.error.policy");
    }
    assert_eq!(packages.get("mariadb-server").await.unwrap(), None);
    assert_eq!(site.changes(), Vec::<String>::new());
    site.harness.finish().await;
}
