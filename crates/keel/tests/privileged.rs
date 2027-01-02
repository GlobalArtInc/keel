use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use keel::{ExitCode, Runtime};
use keel_release::{
    Channel, Digest, Manifest, SecretKey, Signed, Version, archive_path, manifest_path, unix_now,
};
use tempfile::TempDir;

const KERNEL_UNIT: &str =
    "[Unit]\nDescription=keel\n[Service]\nExecStart=/opt/keel/bin/current serve\n";
const PRIVILEGED_UNIT: &str =
    "[Unit]\nDescription=keel privileged\n[Service]\nExecStart=/opt/keel/bin/current privileged\n";

struct Site {
    dir: TempDir,
    key: SecretKey,
}

fn fresh() -> u64 {
    unix_now().unwrap() + 3_600
}

impl Site {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for sub in [
            "opt/versions",
            "opt/bin",
            "units",
            "lib",
            "channel/stable",
            "channel/beta",
        ] {
            fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let key = SecretKey::generate("test").unwrap();
        key.public().write(&dir.path().join("release.pub")).unwrap();
        let log = dir.path().join("systemctl.log");
        let stub = dir.path().join("systemctl");
        fs::write(
            &stub,
            format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\n", log.display()),
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir, key }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn opt(&self) -> PathBuf {
        self.path("opt")
    }

    fn version_dir(&self, version: &str) -> PathBuf {
        self.opt().join("versions").join(version)
    }

    fn binary_of(&self, version: &str) -> PathBuf {
        self.version_dir(version).join("keel")
    }

    fn signed(
        &self,
        version: &str,
        contract: u32,
        min_upgrade_from: &str,
        archive: &[u8],
    ) -> Vec<u8> {
        self.signed_with(
            &self.key,
            version,
            contract,
            min_upgrade_from,
            archive,
            None,
        )
    }

    fn signed_with(
        &self,
        key: &SecretKey,
        version: &str,
        contract: u32,
        min_upgrade_from: &str,
        archive: &[u8],
        expires_at: Option<u64>,
    ) -> Vec<u8> {
        let manifest = Manifest {
            version: Version::parse(version).unwrap(),
            sha256: Digest::of(archive).hex(),
            min_upgrade_from: Version::parse(min_upgrade_from).unwrap(),
            contract,
            notes: format!("release {version}"),
            expires_at,
        };
        Signed::sign(&manifest, key)
            .unwrap()
            .to_json()
            .unwrap()
            .into_bytes()
    }

    fn install_current(&self, version: &str, contract: u32) {
        let dir = self.version_dir(version);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("keel"), format!("keel {version}\n")).unwrap();
        fs::write(
            dir.join("manifest.json"),
            self.signed(version, contract, "0.0.1", b"installed by hand"),
        )
        .unwrap();
        let link = self.opt().join("bin/current");
        if link.is_symlink() {
            fs::remove_file(&link).unwrap();
        }
        symlink(self.binary_of(version), link).unwrap();
    }

    fn archive(&self, version: &str, with_units: bool) -> Vec<u8> {
        let encoder = zstd::Encoder::new(Vec::new(), 3).unwrap();
        let mut builder = tar::Builder::new(encoder);
        let binary = format!("#!/bin/sh\necho keel {version}\n");
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(binary.len() as u64);
        builder
            .append_data(&mut header, "keel", binary.as_bytes())
            .unwrap();
        if with_units {
            for (name, content) in [
                ("keel.service", format!("{KERNEL_UNIT}# {version}\n")),
                (
                    "keel-privileged.service",
                    format!("{PRIVILEGED_UNIT}# {version}\n"),
                ),
                (
                    "keel-update.path",
                    format!("[Path]\nPathExists=/var/lib/keel/update.request\n# {version}\n"),
                ),
                ("README.md", format!("release {version}\n")),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_mode(0o644);
                header.set_size(content.len() as u64);
                builder
                    .append_data(
                        &mut header,
                        format!("deploy/systemd/{name}"),
                        content.as_bytes(),
                    )
                    .unwrap();
            }
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn publish(
        &self,
        version: &str,
        contract: u32,
        min_upgrade_from: &str,
        channel: Channel,
    ) -> Vec<u8> {
        let archive = self.archive(version, true);
        self.publish_bytes(
            version,
            contract,
            min_upgrade_from,
            channel,
            &archive,
            &self.key,
        );
        archive
    }

    fn publish_bytes(
        &self,
        version: &str,
        contract: u32,
        min_upgrade_from: &str,
        channel: Channel,
        archive: &[u8],
        key: &SecretKey,
    ) {
        let parsed = Version::parse(version).unwrap();
        let channel_dir = self.path("channel");
        let manifest = self.signed_with(key, version, contract, min_upgrade_from, archive, None);
        let archive_file = channel_dir.join(archive_path(&parsed));
        fs::create_dir_all(archive_file.parent().unwrap()).unwrap();
        fs::write(&archive_file, archive).unwrap();
        fs::write(channel_dir.join(manifest_path(&parsed)), &manifest).unwrap();
        let head = self.signed_with(
            key,
            version,
            contract,
            min_upgrade_from,
            archive,
            Some(fresh()),
        );
        fs::write(channel_dir.join(channel.head_path()), head).unwrap();
    }

    fn republish_head(
        &self,
        version: &str,
        min_upgrade_from: &str,
        channel: Channel,
        archive: &[u8],
        expires_at: Option<u64>,
    ) {
        let head = self.signed_with(&self.key, version, 1, min_upgrade_from, archive, expires_at);
        fs::write(self.path("channel").join(channel.head_path()), head).unwrap();
    }

    fn request(&self, body: &str) {
        fs::write(self.path("lib/update.request"), body).unwrap();
    }

    fn run(&self, channel: &str, tail: &[&str]) -> ExitCode {
        let config = self.path("config.yaml");
        let request = self.path("lib/update.request");
        let result = self.path("run/result.json");
        let opt = self.opt();
        let units = self.path("units");
        let systemctl = self.path("systemctl");
        let key = self.path("release.pub");
        let mut args: Vec<String> = [
            "keel",
            "--config",
            config.to_str().unwrap(),
            "privileged",
            "update",
            "--request",
            request.to_str().unwrap(),
            "--result",
            result.to_str().unwrap(),
            "--channel-url",
            channel,
            "--opt",
            opt.to_str().unwrap(),
            "--unit-dir",
            units.to_str().unwrap(),
            "--systemctl",
            systemctl.to_str().unwrap(),
            "--release-key",
            key.to_str().unwrap(),
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        args.extend(tail.iter().map(|arg| (*arg).to_owned()));
        Runtime::new().run_from(args)
    }

    fn update(&self) -> ExitCode {
        self.run(self.path("channel").to_str().unwrap(), &["--from-request"])
    }

    fn rollback(&self, restore: Option<&Path>) -> ExitCode {
        let mut tail = vec!["rollback"];
        if let Some(archive) = restore {
            tail.push("--restore");
            tail.push(archive.to_str().unwrap());
        }
        self.run(self.path("channel").to_str().unwrap(), &tail)
    }

    fn current(&self) -> PathBuf {
        fs::read_link(self.opt().join("bin/current")).unwrap()
    }

    fn previous(&self) -> Option<PathBuf> {
        fs::read_link(self.opt().join("bin/previous")).ok()
    }

    fn versions(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.opt().join("versions"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn systemctl_calls(&self) -> Vec<String> {
        fs::read_to_string(self.path("systemctl.log"))
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn clear_systemctl_calls(&self) {
        let _ = fs::remove_file(self.path("systemctl.log"));
    }

    fn break_the_start_of(&self, versions: &[&str]) {
        let mut stub = fs::read_to_string(self.path("systemctl")).unwrap();
        for version in versions {
            stub.push_str(&format!(
                "if [ \"$*\" = \"restart keel.service\" ] && [ \"$(readlink {})\" = \"{}\" ]; then\n  cp {} {}\n  echo 'Job for {version} failed.' >&2\n  exit 1\nfi\n",
                self.opt().join("bin/current").display(),
                self.binary_of(version).display(),
                self.path("run/result.json").display(),
                self.path("seen.json").display(),
            ));
        }
        stub.push_str(&format!(
            "cp {} {}\n",
            self.path("run/result.json").display(),
            self.path("seen.json").display(),
        ));
        fs::write(self.path("systemctl"), stub).unwrap();
    }

    fn ask(&self, version: &str) -> ExitCode {
        self.request(&format!(
            r#"{{"version":"{version}","channel":"stable","requested_by":"admin"}}"#
        ));
        self.update()
    }

    fn told_failure(&self, version: &str) -> String {
        let told = self.result();
        assert_eq!(told["ok"], serde_json::json!(false));
        assert_eq!(told["version"], serde_json::json!(version));
        let error = told["error"].as_str().unwrap().to_owned();
        assert!(error.chars().count() <= 500, "{error}");
        error
    }

    fn result(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.path("run/result.json")).unwrap()).unwrap()
    }

    fn unit(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.path("units").join(name)).ok()
    }
}

fn failed_restart_sequence() -> Vec<String> {
    [
        "daemon-reload",
        "restart keel-privileged.service",
        "restart keel.service",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn restart_sequence() -> Vec<String> {
    let mut calls = failed_restart_sequence();
    calls.push("try-restart keel-webmail.service".to_owned());
    calls
}

#[test]
fn an_update_request_installs_the_signed_version_switches_current_and_restarts() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    let archive = site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);

    assert_eq!(site.update(), ExitCode::SUCCESS);

    assert_eq!(site.current(), site.binary_of("0.2.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.1.0")));
    assert_eq!(
        fs::read_to_string(site.binary_of("0.2.0")).unwrap(),
        "#!/bin/sh\necho keel 0.2.0\n"
    );
    assert_eq!(
        fs::metadata(site.binary_of("0.2.0"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    let installed_manifest = fs::read(site.version_dir("0.2.0").join("manifest.json")).unwrap();
    assert_eq!(
        installed_manifest,
        fs::read(site.path("channel/versions/0.2.0/manifest.json")).unwrap()
    );
    assert_eq!(Digest::of(&archive).hex(), {
        let signed = Signed::parse(&installed_manifest).unwrap();
        let ring = keel_release::KeyRing::new(site.key.public(), Vec::new());
        signed.verify(&ring).unwrap().sha256
    });
    assert_eq!(
        site.unit("keel.service").unwrap(),
        format!("{KERNEL_UNIT}# 0.2.0\n")
    );
    assert_eq!(
        site.unit("keel-privileged.service").unwrap(),
        format!("{PRIVILEGED_UNIT}# 0.2.0\n")
    );
    assert!(site.unit("keel-update.path").is_some());
    assert!(site.unit("README.md").is_none());
    assert_eq!(site.systemctl_calls(), restart_sequence());
    assert!(!site.path("lib/update.request").exists());
    assert!(
        fs::read_dir(site.opt().join("versions"))
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".update-"))
    );
    assert!(site.version_dir("0.1.0").join("keel").is_file());
}

#[test]
fn a_request_naming_an_unsigned_or_tampered_version_leaves_current_untouched() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    let archive = site.archive("0.2.0", true);
    let other = SecretKey::generate("other").unwrap();
    site.publish_bytes("0.2.0", 1, "0.1.0", Channel::Stable, &archive, &other);
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert_eq!(site.previous(), None);
    assert!(!site.version_dir("0.2.0").exists());
    assert!(site.systemctl_calls().is_empty());
    assert!(!site.path("lib/update.request").exists());

    site.publish_bytes("0.2.0", 1, "0.1.0", Channel::Stable, &archive, &site.key);
    let tampered = site.path("channel/versions/0.2.0/keel-0.2.0-x86_64-linux-musl.tar.zst");
    fs::write(&tampered, site.archive("0.2.0", false)).unwrap();
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert!(!site.version_dir("0.2.0").exists());
    assert!(site.systemctl_calls().is_empty());

    fs::write(&tampered, &archive).unwrap();
    let manifest_file = site.path("channel/versions/0.2.0/manifest.json");
    let mut envelope: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_file).unwrap()).unwrap();
    let mut payload = envelope["payload"].as_str().unwrap().to_owned();
    let flipped = if payload.starts_with('e') { 'f' } else { 'e' };
    payload.replace_range(0..1, &flipped.to_string());
    envelope["payload"] = serde_json::Value::String(payload);
    fs::write(&manifest_file, envelope.to_string()).unwrap();
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert!(site.systemctl_calls().is_empty());

    site.publish("0.1.5", 1, "0.1.0", Channel::Beta);
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    site.publish("0.3.0", 1, "0.2.0", Channel::Stable);
    site.request(r#"{"version":"0.1.5","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert!(!site.version_dir("0.1.5").exists());
    assert!(site.systemctl_calls().is_empty());

    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    assert_eq!(site.systemctl_calls(), restart_sequence());
}

#[test]
fn a_head_without_an_expiry_or_past_it_is_refused_by_the_root_side() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    let archive = site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    for expires_at in [None, Some(1), Some(unix_now().unwrap())] {
        site.republish_head("0.2.0", "0.1.0", Channel::Stable, &archive, expires_at);
        site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
        assert_eq!(site.update(), ExitCode::FAILURE, "{expires_at:?}");
        assert_eq!(site.current(), site.binary_of("0.1.0"));
        assert!(!site.version_dir("0.2.0").exists());
        assert!(site.systemctl_calls().is_empty());
    }
    site.republish_head("0.2.0", "0.1.0", Channel::Stable, &archive, Some(fresh()));
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
}

#[test]
fn rollback_switches_to_the_previous_version_within_the_contract_and_refuses_across_it() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    assert_eq!(site.rollback(None), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));

    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    site.clear_systemctl_calls();

    assert_eq!(site.rollback(None), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.2.0")));
    assert_eq!(site.systemctl_calls(), restart_sequence());
    assert!(site.version_dir("0.2.0").join("keel").is_file());
    site.clear_systemctl_calls();

    site.publish("1.0.0", 2, "0.2.0", Channel::Stable);
    site.request(r#"{"version":"1.0.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    site.request(r#"{"version":"1.0.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("1.0.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.2.0")));
    site.clear_systemctl_calls();

    assert_eq!(site.rollback(None), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("1.0.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.2.0")));
    assert!(site.systemctl_calls().is_empty());

    let missing = site.path("lib/backups/none.tar.zst");
    assert_eq!(site.rollback(Some(&missing)), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("1.0.0"));
    assert!(site.systemctl_calls().is_empty());

    let kept = fs::read(site.binary_of("0.2.0")).unwrap();
    fs::remove_file(site.binary_of("0.2.0")).unwrap();
    assert_eq!(site.rollback(None), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("1.0.0"));
    assert!(site.systemctl_calls().is_empty());
    fs::write(site.binary_of("0.2.0"), kept).unwrap();

    let backup = site.path("lib/backups/pre-update.tar.zst");
    fs::create_dir_all(backup.parent().unwrap()).unwrap();
    fs::write(&backup, b"backup").unwrap();
    assert_eq!(site.rollback(Some(&backup)), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    assert_eq!(site.previous(), Some(site.binary_of("1.0.0")));
    assert_eq!(
        site.systemctl_calls(),
        [
            "daemon-reload",
            "restart keel-privileged.service",
            "stop keel.service",
            "try-restart keel-webmail.service"
        ]
    );
    assert_eq!(
        site.unit("keel.service").unwrap(),
        format!("{KERNEL_UNIT}# 0.2.0\n")
    );
}

#[test]
fn an_update_request_moves_down_only_to_the_previous_version_within_its_contract() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.1.0", 1, "0.0.1", Channel::Stable);
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    site.publish("1.0.0", 2, "0.1.0", Channel::Stable);
    site.request(r#"{"version":"1.0.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("1.0.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.1.0")));
    site.clear_systemctl_calls();

    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert!(!site.version_dir("0.2.0").exists());
    site.request(r#"{"version":"0.1.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("1.0.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.1.0")));
    assert!(site.systemctl_calls().is_empty());

    let backup = site.path("lib/backups/pre-update.tar.zst");
    fs::create_dir_all(backup.parent().unwrap()).unwrap();
    fs::write(&backup, b"backup").unwrap();
    assert_eq!(site.rollback(Some(&backup)), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.previous(), Some(site.binary_of("0.1.0")));
    site.clear_systemctl_calls();

    site.request(r#"{"version":"0.1.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.2.0")));
    assert_eq!(site.systemctl_calls(), restart_sequence());
}

#[test]
fn a_request_for_the_previous_version_is_installed_under_an_expired_head_and_a_newer_one_is_not() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.1.0", 1, "0.0.1", Channel::Stable);
    let archive = site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.previous(), Some(site.binary_of("0.1.0")));
    site.clear_systemctl_calls();

    site.republish_head("0.2.0", "0.1.0", Channel::Stable, &archive, Some(1));
    site.request(r#"{"version":"0.1.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert_eq!(site.systemctl_calls(), restart_sequence());
    site.clear_systemctl_calls();

    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert!(site.systemctl_calls().is_empty());
}

#[test]
fn the_request_carries_no_command_the_root_side_obeys() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    let elsewhere = site.path("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    site.request(&format!(
        r#"{{"version":"0.2.0","channel":"stable","requested_by":"admin","command":"rm -rf /","channel_url":"file://{}","systemctl":"/bin/false","opt":"{}"}}"#,
        elsewhere.display(),
        elsewhere.display()
    ));
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    assert_eq!(site.systemctl_calls(), restart_sequence());
    assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());

    site.request(r#"{"version":"0.3.0","channel":"nightly","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert!(!site.path("lib/update.request").exists());
    assert_eq!(site.current(), site.binary_of("0.2.0"));

    assert_eq!(site.update(), ExitCode::FAILURE);
}

#[test]
fn a_channel_served_over_http_installs_the_same_way() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.2.0", 1, "0.1.0", Channel::Beta);
    let root = site.path("channel");
    let (addr, stop) = serve_directory(root);
    let rehearsal = ["--from-request", "--insecure-rehearsal-channel"];
    site.request(r#"{"version":"0.2.0","channel":"beta","requested_by":"admin"}"#);
    let code = site.run(&format!("http://{addr}/keel"), &rehearsal);
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    assert_eq!(site.systemctl_calls(), restart_sequence());

    site.request(r#"{"version":"0.3.0","channel":"stable","requested_by":"admin"}"#);
    site.clear_systemctl_calls();
    let code = site.run(&format!("http://{addr}/keel"), &rehearsal);
    assert_eq!(code, ExitCode::FAILURE);
    assert!(site.systemctl_calls().is_empty());
    let _ = stop.send(());
}

#[test]
fn a_plain_http_channel_is_refused_by_the_root_side_without_the_rehearsal_flag() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    let (addr, stop) = serve_directory(site.path("channel"));
    site.request(r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#);
    let code = site.run(&format!("http://{addr}/keel"), &["--from-request"]);
    assert_eq!(code, ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert!(site.systemctl_calls().is_empty());
    assert!(site.path("lib/update.request").exists());
    let code = site.run(
        &format!("http://{addr}/keel"),
        &["--from-request", "--insecure-rehearsal-channel"],
    );
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    let _ = stop.send(());
}

#[test]
fn the_root_side_leaves_how_the_update_ended_and_a_success_is_there_before_the_restart() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    let asked = r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#;
    let archive = site.path("channel/versions/0.2.0/keel-0.2.0-x86_64-linux-musl.tar.zst");
    let kept = fs::read(&archive).unwrap();

    fs::remove_file(&archive).unwrap();
    site.request(asked);
    let before = keel_sdk::chrono::Utc::now();
    assert_eq!(site.update(), ExitCode::FAILURE);
    let told = site.result();
    assert_eq!(told["ok"], serde_json::json!(false));
    assert_eq!(told["version"], serde_json::json!("0.2.0"));
    assert_eq!(told["requested_by"], serde_json::json!("admin"));
    let error = told["error"].as_str().unwrap();
    assert!(error.ends_with("is not in the channel"), "{error}");
    let finished: keel_sdk::chrono::DateTime<keel_sdk::chrono::Utc> =
        told["finished_at"].as_str().unwrap().parse().unwrap();
    assert!(finished >= before);

    fs::write(&archive, kept).unwrap();
    let stub = fs::read_to_string(site.path("systemctl")).unwrap();
    let copy = format!(
        "{stub}cp {} {}\n",
        site.path("run/result.json").display(),
        site.path("seen.json").display()
    );
    fs::write(site.path("systemctl"), copy).unwrap();
    site.request(asked);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    let told = site.result();
    assert_eq!(told["ok"], serde_json::json!(true));
    assert_eq!(told["error"], serde_json::Value::Null);
    let seen: serde_json::Value =
        serde_json::from_slice(&fs::read(site.path("seen.json")).unwrap()).unwrap();
    assert_eq!(seen, told);

    site.request("not a request");
    assert_eq!(site.update(), ExitCode::FAILURE);
    let told = site.result();
    assert_eq!(told["ok"], serde_json::json!(false));
    assert_eq!(told["version"], serde_json::Value::Null);

    fs::remove_file(site.path("run/result.json")).unwrap();
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert!(!site.path("run/result.json").exists());

    site.publish("0.3.0", 1, "0.1.0", Channel::Stable);
    fs::write(site.path("systemctl"), "#!/bin/sh\nexit 3\n").unwrap();
    site.request(r#"{"version":"0.3.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::FAILURE);
    let error = site.result()["error"].as_str().unwrap().to_owned();
    assert!(error.contains("daemon-reload exited with"), "{error}");

    fs::write(site.path("systemctl"), stub).unwrap();
    fs::remove_dir_all(site.path("run")).unwrap();
    fs::write(site.path("run"), b"in the way").unwrap();
    site.publish("0.4.0", 1, "0.1.0", Channel::Stable);
    site.request(r#"{"version":"0.4.0","channel":"stable","requested_by":"admin"}"#);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.4.0"));
}

#[test]
fn a_request_for_the_version_of_current_finishes_an_installation_cut_after_the_switch() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.2.0", 2, "0.1.0", Channel::Stable);
    let asked = r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#;
    let stub = fs::read_to_string(site.path("systemctl")).unwrap();
    fs::write(site.path("systemctl"), "#!/bin/sh\nexit 3\n").unwrap();
    site.request(asked);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.2.0"));

    fs::write(site.path("systemctl"), stub).unwrap();
    fs::remove_file(site.path("units/keel.service")).unwrap();
    fs::remove_file(site.path("channel/stable/manifest.json")).unwrap();
    site.request(asked);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    assert_eq!(site.systemctl_calls(), restart_sequence());
    assert_eq!(
        site.unit("keel.service").unwrap(),
        format!("{KERNEL_UNIT}# 0.2.0\n")
    );
    assert_eq!(site.previous(), Some(site.binary_of("0.1.0")));
    assert_eq!(site.result()["ok"], serde_json::json!(true));
    site.clear_systemctl_calls();

    let forged = SecretKey::generate("other").unwrap();
    fs::write(
        site.version_dir("0.2.0").join("manifest.json"),
        site.signed_with(&forged, "0.2.0", 2, "0.1.0", b"forged", None),
    )
    .unwrap();
    site.request(asked);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert!(site.systemctl_calls().is_empty());
}

#[test]
fn old_versions_are_removed_after_the_restart_and_neither_without_it_nor_by_a_rollback() {
    let site = Site::new();
    for version in ["0.1.0", "0.1.1", "0.1.2", "0.1.3"] {
        site.install_current(version, 1);
    }
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    let all = ["0.1.0", "0.1.1", "0.1.2", "0.1.3", "0.2.0"];
    let asked = r#"{"version":"0.2.0","channel":"stable","requested_by":"admin"}"#;
    let stub = fs::read_to_string(site.path("systemctl")).unwrap();
    let failing = format!("{stub}[ \"$*\" != \"restart keel.service\" ]\n");
    fs::write(site.path("systemctl"), failing).unwrap();
    site.request(asked);
    assert_eq!(site.update(), ExitCode::FAILURE);
    assert_eq!(
        site.systemctl_calls(),
        [failed_restart_sequence(), failed_restart_sequence()].concat()
    );
    assert_eq!(site.versions(), all);

    let looking = format!(
        "{stub}ls {} > {}\n",
        site.opt().join("versions").display(),
        site.path("seen").display()
    );
    fs::write(site.path("systemctl"), looking).unwrap();
    site.request(asked);
    assert_eq!(site.update(), ExitCode::SUCCESS);
    let seen = fs::read_to_string(site.path("seen")).unwrap();
    assert_eq!(seen.lines().collect::<Vec<_>>(), all);
    assert_eq!(site.versions(), ["0.1.2", "0.1.3", "0.2.0"]);

    fs::create_dir(site.version_dir("0.1.0")).unwrap();
    assert_eq!(site.rollback(None), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.1.3"));
    assert_eq!(site.versions(), ["0.1.0", "0.1.2", "0.1.3", "0.2.0"]);
}

#[test]
fn a_request_down_to_the_previous_version_removes_nothing_even_when_it_is_repeated() {
    let all = ["0.1.0", "0.1.1", "0.1.2", "0.1.3", "0.2.0"];
    for repeated in [false, true] {
        let site = Site::new();
        for version in all {
            site.install_current(version, 1);
        }
        symlink(site.binary_of("0.1.3"), site.opt().join("bin/previous")).unwrap();
        site.publish("0.1.3", 1, "0.0.1", Channel::Stable);
        site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
        let asked = r#"{"version":"0.1.3","channel":"stable","requested_by":"admin"}"#;
        if repeated {
            site.request(asked);
            assert_eq!(site.update(), ExitCode::SUCCESS);
        }
        site.request(asked);
        assert_eq!(site.update(), ExitCode::SUCCESS);
        assert_eq!(site.current(), site.binary_of("0.1.3"));
        assert_eq!(site.previous(), Some(site.binary_of("0.2.0")));
        assert_eq!(site.versions(), all, "repeated: {repeated}");
    }
}

#[test]
fn a_version_that_does_not_start_gives_way_to_the_one_before_it() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    let stub = fs::read_to_string(site.path("systemctl")).unwrap();
    site.break_the_start_of(&["0.2.0"]);
    assert_eq!(site.ask("0.2.0"), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert_eq!(site.previous(), None);
    fs::write(site.path("systemctl"), stub).unwrap();
    assert_eq!(site.ask("0.2.0"), ExitCode::SUCCESS);

    site.publish("0.3.0", 1, "0.1.0", Channel::Stable);
    site.break_the_start_of(&["0.3.0"]);
    site.clear_systemctl_calls();
    assert_eq!(site.ask("0.3.0"), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.1.0")));
    assert_eq!(
        site.unit("keel.service").unwrap(),
        format!("{KERNEL_UNIT}# 0.2.0\n")
    );
    assert_eq!(
        site.systemctl_calls(),
        [failed_restart_sequence(), restart_sequence()].concat()
    );
    let error = site.told_failure("0.3.0");
    assert!(error.starts_with("0.3.0 did not start: "), "{error}");
    assert!(error.contains("Job for 0.3.0 failed."), "{error}");
    assert!(error.ends_with("the server is back on 0.2.0"), "{error}");
    let seen: serde_json::Value =
        serde_json::from_slice(&fs::read(site.path("seen.json")).unwrap()).unwrap();
    assert_eq!(seen["error"], serde_json::json!(error));
}

#[test]
fn a_mail_client_that_does_not_restart_leaves_the_update_in_place() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    let mut stub = fs::read_to_string(site.path("systemctl")).unwrap();
    stub.push_str("[ \"$1\" != try-restart ]\n");
    fs::write(site.path("systemctl"), stub).unwrap();
    assert_eq!(site.ask("0.2.0"), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    assert_eq!(site.systemctl_calls(), restart_sequence());
    assert_eq!(site.result()["ok"], serde_json::json!(true));
}

#[test]
fn a_version_of_another_contract_that_does_not_start_stays_current() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.2.0", 2, "0.1.0", Channel::Stable);
    site.break_the_start_of(&["0.2.0"]);
    assert_eq!(site.ask("0.2.0"), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.1.0")));
    assert_eq!(site.systemctl_calls(), failed_restart_sequence());
    let error = site.told_failure("0.2.0");
    assert!(error.contains("it stays the current version"), "{error}");
    assert!(error.contains("crosses a contract boundary"), "{error}");
}

#[test]
fn a_return_that_fails_too_names_both_errors_and_leaves_the_former_version_current() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    site.break_the_start_of(&["0.1.0", "0.2.0"]);
    assert_eq!(site.ask("0.2.0"), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
    assert_eq!(site.previous(), None);
    let error = site.told_failure("0.2.0");
    assert!(error.contains("Job for 0.2.0 failed."), "{error}");
    assert!(error.contains("the return to 0.1.0 failed too"), "{error}");
    assert!(error.contains("Job for 0.1.0 failed."), "{error}");
}

#[test]
fn a_version_without_an_enabled_product_is_refused_by_hand_and_by_a_request_but_not_as_a_return() {
    let site = Site::new();
    site.install_current("0.1.0", 1);
    let listed = site.path("listed");
    let earlier = site.binary_of("0.1.0");
    fs::write(
        &earlier,
        format!("#!/bin/sh\nexec cat '{}'\n", listed.display()),
    )
    .unwrap();
    fs::set_permissions(&earlier, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        site.path("config.yaml"),
        format!("data_dir: {}\n", site.path("lib").display()),
    )
    .unwrap();
    let lacks = "dns\tenabled\t0.1.0\nvm\tenabled\tnot carried by this binary\n";
    fs::write(&listed, lacks).unwrap();
    site.publish("0.1.0", 1, "0.0.1", Channel::Stable);
    site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
    let working = fs::read_to_string(site.path("systemctl")).unwrap();
    site.break_the_start_of(&["0.2.0"]);
    assert_eq!(site.ask("0.2.0"), ExitCode::FAILURE);
    assert_eq!(site.current(), site.binary_of("0.1.0"));

    fs::write(site.path("systemctl"), working).unwrap();
    assert_eq!(site.ask("0.2.0"), ExitCode::SUCCESS);
    site.clear_systemctl_calls();
    assert_eq!(site.rollback(None), ExitCode::FAILURE);
    assert_eq!(site.ask("0.1.0"), ExitCode::FAILURE);
    let error = site.told_failure("0.1.0");
    assert!(
        error.contains("0.1.0 does not carry vm") && error.ends_with("keel product disable vm"),
        "{error}"
    );
    assert_eq!(site.current(), site.binary_of("0.2.0"));
    assert_eq!(site.previous(), Some(site.binary_of("0.1.0")));
    assert!(site.systemctl_calls().is_empty());

    fs::remove_file(&listed).unwrap();
    assert_eq!(site.rollback(None), ExitCode::SUCCESS);
    assert_eq!(site.rollback(None), ExitCode::SUCCESS);
    fs::write(&listed, "dns\tenabled\t0.1.0\n").unwrap();
    assert_eq!(site.rollback(None), ExitCode::SUCCESS);
    assert_eq!(site.current(), site.binary_of("0.1.0"));
}

#[test]
fn a_finished_installation_and_a_request_down_return_and_a_rollback_by_hand_does_not() {
    let updated = |broken: &str| {
        let site = Site::new();
        site.install_current("0.1.0", 1);
        site.publish("0.1.0", 1, "0.0.1", Channel::Stable);
        site.publish("0.2.0", 1, "0.1.0", Channel::Stable);
        assert_eq!(site.ask("0.2.0"), ExitCode::SUCCESS);
        site.break_the_start_of(&[broken]);
        site
    };

    let finished = updated("0.2.0");
    assert_eq!(finished.ask("0.2.0"), ExitCode::FAILURE);
    assert_eq!(finished.current(), finished.binary_of("0.1.0"));
    assert_eq!(finished.previous(), None);

    let down = updated("0.1.0");
    assert_eq!(down.ask("0.1.0"), ExitCode::FAILURE);
    assert_eq!(down.current(), down.binary_of("0.2.0"));
    assert_eq!(down.previous(), Some(down.binary_of("0.1.0")));
    let error = down.told_failure("0.1.0");
    assert!(error.ends_with("the server is back on 0.2.0"), "{error}");

    let by_hand = updated("0.1.0");
    assert_eq!(by_hand.rollback(None), ExitCode::FAILURE);
    assert_eq!(by_hand.current(), by_hand.binary_of("0.1.0"));
    assert_eq!(by_hand.previous(), Some(by_hand.binary_of("0.2.0")));
}

fn serve_directory(root: PathBuf) -> (SocketAddr, tokio::sync::oneshot::Sender<()>) {
    use axum::Router;
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{StatusCode, Uri};
    use axum::response::Response;

    async fn file(State(root): State<PathBuf>, uri: Uri) -> Response {
        let relative = uri.path().trim_start_matches("/keel/");
        match tokio::fs::read(root.join(relative)).await {
            Ok(bytes) => Response::new(Body::from(bytes)),
            Err(_) => Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::empty())
                .unwrap(),
        }
    }

    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            addr_tx.send(listener.local_addr().unwrap()).unwrap();
            let app = Router::new().fallback(file).with_state(root);
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = stop_rx.await;
                })
                .await
                .unwrap();
        });
    });
    (addr_rx.recv().unwrap(), stop_tx)
}
