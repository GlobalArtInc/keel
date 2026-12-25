use std::sync::Arc;

use keel_host::api::{
    HostExecutor, Origin, SoftwareFailure, SoftwareModule, SoftwarePhase, SoftwarePresence,
    SoftwareProgress, SoftwareStepPhase,
};
use keel_sdk::serde_json::{Value, json};
use keel_sdk::types::ErrorCode;
use keel_testkit::{Harness, SoftwareHost};

const PRODUCT: &str = "probe";
const FPM: &str = "php8.4-fpm.service";
const GONE: &str = "php8.3-fpm.service";
const DONE: u8 = 0;
const FAILED: u8 = 1;

struct Server {
    software: SoftwareHost,
    harness: Harness,
    _dir: tempfile::TempDir,
}

impl Server {
    async fn boot(allowed: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let software = SoftwareHost::new(dir.path()).unwrap();
        let harness = Harness::new()
            .module(&keel_host::MODULE)
            .agent(&policy(&software, allowed))
            .boot()
            .await;
        Self {
            software,
            harness,
            _dir: dir,
        }
    }

    async fn php() -> Self {
        Self::boot("software: { allow: [php] }").await
    }

    fn executor(&self) -> Arc<dyn HostExecutor> {
        self.harness
            .registry()
            .services()
            .get::<dyn HostExecutor>()
            .expect("the host module provides the executor")
    }

    fn calls_of(&self, start: &str) -> Vec<String> {
        self.software
            .calls()
            .unwrap()
            .into_iter()
            .filter(|call| call.starts_with(start))
            .collect()
    }

    fn changes(&self) -> usize {
        self.calls_of("apt-get ")
            .iter()
            .filter(|call| {
                !["update", "--simulate", "--print-uris"]
                    .iter()
                    .any(|dry| call.contains(dry))
            })
            .count()
    }
}

fn policy(software: &SoftwareHost, allowed: &str) -> String {
    format!(
        "policy:\n  services: [php*-fpm]\n  checks: {{ {} }}\n  products: {{ {PRODUCT}: {{ user_prefix: pr_ }} }}\n  {allowed}\n  tools: {{ {} }}\n",
        software.checks(),
        software.tools()
    )
}

fn origin() -> Origin {
    Origin::installation(PRODUCT, "req-1")
}

fn failure(progress: &SoftwareProgress) -> &SoftwareFailure {
    progress.error.as_ref().expect("the job names its error")
}

async fn module(server: &Server, id: &str) -> SoftwareModule {
    let executor = server.executor();
    let list = executor.on(origin()).software().list().await.unwrap();
    list.programs
        .into_iter()
        .flat_map(|program| program.modules)
        .find(|module| module.id == id)
        .unwrap()
}

#[tokio::test]
async fn a_module_is_installed_by_one_job_at_a_time_and_a_repeat_changes_nothing() {
    let server = Server::php().await;
    let executor = server.executor();
    let host = executor.on(origin());
    let software = host.software();
    let list = software.list().await.unwrap();
    assert_eq!((list.job, list.programs.len()), (None, 8));
    assert_eq!(list.programs[1].state, SoftwarePresence::Installed);
    assert!(!module(&server, "gd").await.installed);

    let job = software.install("php", &["gd"]).await.unwrap();
    let progress = software.progress(&job, 0).await.unwrap();
    assert_eq!(progress.state, SoftwarePhase::Running);
    assert_eq!(software.list().await.unwrap().job, Some(job.clone()));
    let refused = [
        software.install("php", &["zip"]).await.unwrap_err(),
        host.pkg().install(&["nginx"]).await.unwrap_err(),
    ];
    for error in refused {
        assert_eq!(error.key(), "host.error.busy");
        assert_eq!(error.code(), ErrorCode::Conflict);
        let detail = error.params()["detail"].to_string();
        assert!(detail.contains(&job), "{detail}");
    }

    assert_eq!(server.software.run_job().unwrap(), DONE);
    let progress = software.progress(&job, 0).await.unwrap();
    assert_eq!(progress.state, SoftwarePhase::Done);
    assert!(
        progress
            .steps
            .iter()
            .all(|step| step.state == SoftwareStepPhase::Done)
    );
    assert!(progress.space.is_some());
    assert!(progress.log.lines.contains(&"install php-gd".to_owned()));
    let rest = software.progress(&job, progress.log.next).await.unwrap();
    assert!(rest.log.lines.is_empty());
    let gd = module(&server, "gd").await;
    assert_eq!(gd.version.as_deref(), Some("8.4.29-1~deb13u1"));
    assert_eq!(
        server.calls_of("systemctl try-restart"),
        [format!("systemctl try-restart {FPM}")]
    );

    let again = software.install("php", &["gd"]).await.unwrap();
    assert_eq!(server.software.run_job().unwrap(), DONE);
    assert_eq!(
        software.progress(&again, 0).await.unwrap().state,
        SoftwarePhase::Done
    );
    assert_eq!(server.changes(), 1);
    server.harness.finish().await;
}

#[tokio::test]
async fn a_removal_takes_the_module_away_and_leaves_a_stopped_fpm_stopped() {
    let server = Server::php().await;
    server
        .software
        .package("php8.4-zip", "ii ", "8.4.29-1~deb13u1")
        .unwrap();
    server.software.unit(FPM, "inactive").unwrap();
    let executor = server.executor();
    let host = executor.on(origin());
    let job = host.software().remove("php", &["zip"]).await.unwrap();
    assert_eq!(server.software.run_job().unwrap(), DONE);
    let progress = host.software().progress(&job, 0).await.unwrap();
    assert_eq!(progress.state, SoftwarePhase::Done);
    assert!(!module(&server, "zip").await.installed);
    assert_eq!(server.software.unit_state(FPM).unwrap(), "inactive");
    assert!(server.calls_of("systemctl restart").is_empty());
    assert!(server.calls_of("systemctl try-restart").is_empty());
    server.harness.finish().await;
}

#[tokio::test]
async fn a_job_whose_unit_is_gone_reads_as_interrupted_and_does_not_block_the_next() {
    let server = Server::php().await;
    let executor = server.executor();
    let host = executor.on(origin());
    let software = host.software();
    let job = software.install("php", &["gd"]).await.unwrap();
    server.software.lose_job().unwrap();
    let progress = software.progress(&job, 0).await.unwrap();
    assert_eq!(progress.state, SoftwarePhase::Interrupted);
    assert_eq!(failure(&progress).key, "host.error.interrupted");
    assert_eq!(software.list().await.unwrap().job, None);
    software.install("php", &["gd"]).await.unwrap();
    assert_eq!(server.software.run_job().unwrap(), DONE);
    server.harness.finish().await;
}

#[tokio::test]
async fn a_record_that_cannot_be_read_does_not_lock_the_host_once_its_unit_is_gone() {
    let server = Server::php().await;
    let executor = server.executor();
    let host = executor.on(origin());
    let software = host.software();
    for record in ["state", "job"] {
        let job = software.install("php", &["gd"]).await.unwrap();
        server.software.spoil_record(&job, record).unwrap();
        assert_eq!(software.list().await.unwrap().job, Some(job.clone()));
        server.software.lose_job().unwrap();
        assert_eq!(software.list().await.unwrap().job, None, "{record}");
    }
    software.install("php", &["gd"]).await.unwrap();
    assert_eq!(server.software.run_job().unwrap(), DONE);
    server.harness.finish().await;
}

#[tokio::test]
async fn a_configuration_that_is_wrong_before_the_job_keeps_it_from_the_packages() {
    let server = Server::php().await;
    server
        .software
        .package("php8.4-zip", "ii ", "8.4.29-1~deb13u1")
        .unwrap();
    server
        .software
        .finds_the_configuration_wrong("ERROR: unknown entry 'pmm'\n")
        .unwrap();
    let executor = server.executor();
    let host = executor.on(origin());
    let software = host.software();
    for action in ["install", "remove"] {
        let job = if action == "install" {
            software.install("php", &["gd"]).await.unwrap()
        } else {
            software.remove("php", &["zip"]).await.unwrap()
        };
        assert_eq!(server.software.run_job().unwrap(), FAILED);
        let progress = software.progress(&job, 0).await.unwrap();
        assert_eq!(failure(&progress).key, "host.error.config_broken");
        assert!(failure(&progress).detail.contains("unknown entry 'pmm'"));
    }
    assert!(server.calls_of("dpkg ").is_empty());
    assert!(server.calls_of("apt-get ").is_empty());
    assert_eq!(server.software.unit_state(FPM).unwrap(), "active");
    server.harness.finish().await;
}

#[tokio::test]
async fn a_failed_job_leaves_fpm_running_or_stopped_as_it_was_meant_to_be() {
    let server = Server::php().await;
    server.software.refuses("E: Broken packages\n").unwrap();
    let executor = server.executor();
    let host = executor.on(origin());
    let software = host.software();
    for (before, left, file, after, restarts) in [
        ("inactive", "active", "enabled", "inactive", 0),
        ("active", "failed", "enabled", "active", 1),
        ("failed", "failed", "enabled", "active", 1),
        ("active", "inactive", "enabled", "inactive", 0),
        ("failed", "failed", "disabled", "failed", 0),
    ] {
        server.software.unit(FPM, before).unwrap();
        server.software.unit_file(FPM, "enabled").unwrap();
        server.software.leaves_fpm(left, file).unwrap();
        let restarted = server.calls_of("systemctl restart").len();
        software.install("php", &["gd"]).await.unwrap();
        assert_eq!(server.software.run_job().unwrap(), FAILED);
        assert_eq!(
            (
                server.software.unit_state(FPM).unwrap().as_str(),
                server.calls_of("systemctl restart").len() - restarted
            ),
            (after, restarts),
            "{before}, {left}, {file}"
        );
    }
    server.harness.finish().await;
}

#[tokio::test]
async fn what_an_earlier_job_left_is_taken_over_only_while_the_host_agrees() {
    let server = Server::php().await;
    let executor = server.executor();
    let host = executor.on(origin());
    let software = host.software();
    let fpm: &[&str] = &["php8.4-fpm"];
    let gone: &[&str] = &["php8.3-fpm"];
    let none: &[&str] = &[];
    server.software.unit(GONE, "failed").unwrap();
    for (module, running, resting, state, file, after) in [
        ("gd", none, fpm, "active", "enabled", "active"),
        ("zip", fpm, none, "inactive", "disabled", "inactive"),
        ("xml", fpm, none, "inactive", "enabled", "active"),
        ("curl", gone, gone, "active", "enabled", "active"),
    ] {
        let lost = software.install("php", &[module]).await.unwrap();
        server.software.lose_job().unwrap();
        assert_eq!(software.list().await.unwrap().job, None);
        server
            .software
            .job_left_services(&lost, running, resting)
            .unwrap();
        server.software.unit(FPM, state).unwrap();
        server.software.unit_file(FPM, file).unwrap();
        server.software.leaves_fpm(state, file).unwrap();
        software.install("php", &[module]).await.unwrap();
        assert_eq!(server.software.run_job().unwrap(), DONE, "{module}");
        assert_eq!(server.software.unit_state(FPM).unwrap(), after, "{module}");
    }
    assert!(server.calls_of("systemctl stop").is_empty());
    for verb in ["restart", "reset-failed"] {
        assert!(
            server
                .calls_of(&format!("systemctl {verb} {GONE}"))
                .is_empty()
        );
    }
    assert_eq!(server.software.unit_state(GONE).unwrap(), "failed");
    server.harness.finish().await;
}

#[tokio::test]
async fn an_fpm_turned_on_while_the_job_runs_is_not_stopped_at_its_end() {
    let server = Server::php().await;
    let executor = server.executor();
    let host = executor.on(origin());
    for (module, file, after) in [("gd", "enabled", "active"), ("zip", "disabled", "inactive")] {
        server.software.unit(FPM, "inactive").unwrap();
        server.software.unit_file(FPM, "disabled").unwrap();
        server.software.leaves_fpm("active", file).unwrap();
        host.software().install("php", &[module]).await.unwrap();
        assert_eq!(server.software.run_job().unwrap(), DONE);
        assert_eq!(server.software.unit_state(FPM).unwrap(), after, "{file}");
    }
    server.harness.finish().await;
}

#[tokio::test]
async fn a_service_the_policy_does_not_allow_is_named_and_not_handed_to_the_next_job() {
    let server = Server::php().await;
    let without = policy(&server.software, "software: { allow: [php] }")
        .replace("services: [php*-fpm]", "services: [nginx]");
    let executor = server.executor();
    let host = executor.on(origin());
    let software = host.software();
    server.software.leaves_fpm("failed", "enabled").unwrap();
    let job = software.install("php", &["gd"]).await.unwrap();
    assert_eq!(server.software.run_job_under(&without).unwrap(), FAILED);
    let progress = software.progress(&job, 0).await.unwrap();
    assert_eq!(failure(&progress).key, "host.error.policy");
    assert_eq!(failure(&progress).detail.lines().count(), 1);

    server.software.unit(FPM, "inactive").unwrap();
    server.software.leaves_fpm("active", "enabled").unwrap();
    let job = software.install("php", &["zip"]).await.unwrap();
    assert_eq!(server.software.run_job_under(&without).unwrap(), DONE);
    let progress = software.progress(&job, 0).await.unwrap();
    assert!(
        progress.log.lines.iter().any(|line| line
            .contains("was stopped before the packages changed")
            && line.contains("the policy does not allow the service")),
        "{:?}",
        progress.log.lines
    );
    for verb in ["restart", "stop", "reset-failed"] {
        assert!(server.calls_of(&format!("systemctl {verb}")).is_empty());
    }
    server.harness.finish().await;
}

#[tokio::test]
async fn the_worker_asks_the_policy_again_before_it_does_anything() {
    let server = Server::php().await;
    let executor = server.executor();
    let host = executor.on(origin());
    let job = host.software().install("php", &["gd"]).await.unwrap();
    let narrowed = policy(&server.software, "software: { allow: [nginx] }");
    assert_eq!(server.software.run_job_under(&narrowed).unwrap(), FAILED);
    let progress = host.software().progress(&job, 0).await.unwrap();
    assert_eq!(failure(&progress).key, "host.error.policy");
    assert!(server.calls_of("dpkg ").is_empty());
    assert!(server.calls_of("apt-get ").is_empty());
    server.harness.finish().await;
}

#[tokio::test]
async fn a_foreign_package_a_full_disk_and_a_failing_tool_end_the_job_with_their_reason() {
    let server = Server::php().await;
    let executor = server.executor();
    let host = executor.on(origin());
    let software = host.software();
    let run = async || {
        let job = software.install("php", &["gd"]).await.unwrap();
        assert_eq!(server.software.run_job().unwrap(), FAILED);
        let progress = software.progress(&job, 0).await.unwrap();
        assert_eq!(progress.state, SoftwarePhase::Failed);
        progress
    };

    server
        .software
        .also_plans("Inst libc6 [2.40] (2.41 Debian:13 [all])\nRemv shop [1]\n")
        .unwrap();
    let conflict = run().await;
    assert_eq!(failure(&conflict).key, "host.error.conflict");
    for name in ["libc6", "shop"] {
        assert!(failure(&conflict).detail.contains(name));
    }
    server.software.also_plans("").unwrap();

    server.software.needs("900 TB", "1 kB").unwrap();
    let full = run().await;
    assert_eq!(failure(&full).key, "host.error.no_space");
    let space = full.space.unwrap();
    assert!(space.free < space.needed);
    server.software.needs("1 kB", "1 kB").unwrap();
    assert_eq!(server.changes(), 0);

    server
        .software
        .refuses("E: Failed to fetch http://deb.example.org/x\n")
        .unwrap();
    let failed = run().await;
    assert_eq!(failure(&failed).key, "host.error.exec_failed");
    assert!(failure(&failed).detail.contains("E: Failed to fetch"));
    server.harness.finish().await;
}

#[tokio::test]
async fn a_busy_package_system_is_waited_for_and_its_holder_is_named() {
    let server = Server::php().await;
    server.software.stays_busy(1).unwrap();
    let executor = server.executor();
    let host = executor.on(origin());
    let job = host.software().install("php", &["gd"]).await.unwrap();
    assert_eq!(server.software.run_job().unwrap(), DONE);
    let progress = host.software().progress(&job, 0).await.unwrap();
    assert_eq!(progress.waiting, None);
    assert!(
        progress
            .log
            .lines
            .contains(&"waiting for the package system: unattended-upgr, process 4242".to_owned()),
        "{:?}",
        progress.log.lines
    );
    server.harness.finish().await;
}

#[tokio::test]
async fn what_the_catalogue_or_the_policy_does_not_carry_is_refused_before_a_job_starts() {
    let server = Server::boot("packages: { allow: [nginx, php-gd] }").await;
    let curl = module(&server, "curl").await;
    let missing = curl.missing.unwrap();
    assert!(!curl.allowed);
    assert_eq!(
        (missing.key.as_str(), missing.add),
        ("packages.allow", vec!["php-curl".to_owned()])
    );
    assert!(module(&server, "gd").await.allowed);

    let executor = server.executor();
    let host = executor.on(origin());
    let software = host.software();
    let unknown = host
        .op::<Value, Value>(
            "host.software.install",
            &json!({ "program": "php", "packages": ["php-gd"] }),
        )
        .await
        .unwrap_err();
    let refused = [
        (
            software.install("php", &["gd", "curl"]).await.unwrap_err(),
            "host.error.policy",
        ),
        (
            software.install("nginx", &[]).await.unwrap_err(),
            "host.error.unsupported",
        ),
        (
            software.remove("php", &["opcache"]).await.unwrap_err(),
            "host.error.unsupported",
        ),
        (
            software.install("php", &["xdebug"]).await.unwrap_err(),
            "host.error.args",
        ),
        (
            software.progress("../agent.yaml", 0).await.unwrap_err(),
            "host.error.args",
        ),
        (
            software.progress("0000000000000000", 0).await.unwrap_err(),
            "host.error.not_found",
        ),
        (unknown, "host.error.args"),
    ];
    for (error, key) in refused {
        assert_eq!(error.key(), key);
    }
    server
        .software
        .package("php8.4-fpm", "rc ", "8.4.29-1~deb13u1")
        .unwrap();
    let absent = software.install("php", &["gd"]).await.unwrap_err();
    assert_eq!(absent.key(), "host.error.not_found");
    assert!(server.calls_of("systemd-run").is_empty());
    server.harness.finish().await;
}
