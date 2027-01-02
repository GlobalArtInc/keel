use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use keel::prelude::*;
use keel_dns_zones::api::Following;
use keel_system::audit::api::Flush;
use keel_system::cron::ERROR_RUNNING;
use keel_system::cron::api::{Outcome, Scheduler};
use keel_system::notify::POLL_JOB;
use keel_testkit::{Builder, CallOptions, Harness, Reply, Who, tokio};

use crate::named::Named;

pub(crate) const PATIENCE: Duration = Duration::from_secs(20);
pub(crate) const NAMESERVER: &str = "ns1.example.net";
pub(crate) const FAILED: &str = "dns.zone.failed";
pub(crate) const LIST: &str = "keel-secondaries";

pub(crate) struct Site {
    dir: tempfile::TempDir,
    named: Named,
}

#[derive(Clone, Copy)]
pub(crate) enum Echo {
    Off,
    Lines,
    Keys,
}

impl Site {
    pub(crate) fn new() -> Self {
        let now = SystemTime::UNIX_EPOCH
            .elapsed()
            .expect("the clock")
            .as_secs();
        if 86_400 - now % 86_400 <= 60 {
            std::thread::sleep(Duration::from_secs(61));
        }
        let dir = tempfile::tempdir().expect("a temporary directory");
        for sub in ["zones", "named", "bin"] {
            fs::create_dir(dir.path().join(sub)).expect("a directory of the site");
        }
        let site = Self {
            dir,
            named: Named::start(),
        };
        fs::write(site.path("owner"), "").expect("a file of the test user");
        let owner = fs::metadata(site.path("owner")).expect("the file of the test user");
        let (uid, gid) = (owner.uid(), owner.gid());
        fs::write(
            site.path("passwd"),
            format!("root:x:{uid}:{gid}:root:/root:/bin/sh\n"),
        )
        .expect("the passwd of the site");
        fs::write(site.path("group"), format!("bind:x:{gid}:\n")).expect("the group of the site");
        site.stub(
            "getent",
            &format!(
                "db=$1; shift\n[ \"${{1:-}}\" = -- ] && shift\necho \"$db $*\" >> {calls}\ncase $db in passwd) file={root}/passwd;; group) file={root}/group;; *) exit 1;; esac\nif [ $# -eq 0 ]; then cat \"$file\"; exit 0; fi\nline=$(awk -F: -v k=\"$1\" '$1 == k || $3 == k' \"$file\")\n[ -n \"$line\" ] || exit 2\nprintf '%s\\n' \"$line\"",
                calls = site.path("getent.calls").display(),
                root = site.dir.path().display(),
            ),
        );
        site.stub(
            "named-checkconf",
            &format!(
                "echo \"$@\" >> {calls}\nif [ -f {leak} ]; then cat {named}/keel-dns-key-*.conf >&2; exit 1; fi\nif [ -f {lines} ]; then for f in {named}/keel-dns-primary-*.conf; do printf '%s: %s\\n' \"$f\" \"$(tr '\\n' ' ' < \"$f\")\" >&2; done; exit 1; fi\nif [ -f {keys} ]; then grep -h secret {named}/keel-dns-primary-*.conf >&2; exit 1; fi\nif [ -f {flag} ]; then echo \"zone kept.example/IN: loaded serial 1\"; echo \"zone broken.example/IN: the zone of the test is broken\" >&2; exit 1; fi\nif [ -f {refuse} ]; then refused=0; while IFS= read -r file; do if grep -qF \"$file\" {named}/keel-dns-zones.conf; then echo \"$file:1: the test refuses this file\" >&2; refused=1; fi; done < {refuse}; [ $refused -eq 0 ] || exit 1; fi\nif [ -f {stubborn} ]; then echo \"the test refuses the configuration\" >&2; exit 1; fi\nif [ -f {strict} ]; then sed -n 's/^include \"\\(.*\\)\";$/\\1/p' {named}/keel-dns-zones.conf 2>/dev/null | while IFS= read -r f; do [ -f \"$f\" ] || {{ echo \"{named}/keel-dns-zones.conf: open: $f: file not found\" >&2; exit 1; }}; done || exit 1; fi\n{zones}\nexit 0",
                calls = site.path("named-checkconf.calls").display(),
                leak = site.path("leak").display(),
                lines = site.path("echo-lines").display(),
                keys = site.path("echo-keys").display(),
                named = site.path("named").display(),
                flag = site.path("broken").display(),
                refuse = site.path("refuse").display(),
                stubborn = site.path("stubborn").display(),
                strict = site.path("strict").display(),
                zones = zones_checked(&site.path("named").join("keel-dns-zones.conf")),
            ),
        );
        site.stub(
            "dpkg-query",
            "for name in bind9 bind9-utils bind9-dnsutils; do printf '%s\\tii \\t1:9.20.11-4+deb13u1\\n' \"$name\"; done",
        );
        site.stub(
            "systemctl",
            &format!(
                "echo \"$@\" >> {calls}\ncase $1 in\n  show) state=active; boot=enabled; if [ -f {stopped} ]; then state=inactive; boot=disabled; fi; if [ -f {crashed} ]; then state=failed; fi; printf 'LoadState=loaded\\nActiveState=%s\\nUnitFileState=%s\\n' $state $boot;;\n  reload) if [ -f {stopped} ]; then echo \"$2.service is not active, cannot reload.\" >&2; exit 1; fi; if [ -f {crashed} ]; then echo \"$2.service is not active, cannot reload.\" >&2; exit 1; fi;;\n  disable) : > {stopped};;\n  enable) rm -f {stopped};;\nesac\nexit 0",
                calls = site.path("systemctl.calls").display(),
                stopped = site.path("named.stopped").display(),
                crashed = site.path("named.crashed").display(),
            ),
        );
        site
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn stub(&self, name: &str, body: &str) {
        let path = self.path("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("the stub");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("the stub mode");
    }

    fn policy(&self) -> String {
        let bin = self.path("bin");
        format!(
            "policy:
  file_roots: {{ zones: {zones}, named: {named} }}
  services: [named]
  checks: {{ named.check: [\"{bin}/named-checkconf\", \"-z\"] }}
  products:
    dns: {{ drop_in_prefix: keel-dns- }}
  tools: {{ systemctl: {bin}/systemctl, getent: {bin}/getent, dpkg_query: {bin}/dpkg-query }}
",
            zones = self.path("zones").display(),
            named = self.path("named").display(),
            bin = bin.display(),
        )
    }

    fn section(&self, nameserver: &str) -> Value {
        json!({
            "zones_dir": self.path("zones").display().to_string(),
            "include_dir": self.path("named").display().to_string(),
            "nameserver": nameserver,
            "hostmaster": "hostmaster.example.net",
            "query_address": self.named.address(),
        })
    }

    pub(crate) fn named(&self) -> &Named {
        &self.named
    }

    pub(crate) fn zone_file(&self, zone: &str) -> PathBuf {
        self.path("zones").join(format!("keel-dns-{zone}.zone"))
    }

    pub(crate) fn include(&self, zone: &str) -> PathBuf {
        self.path("named").join(format!("keel-dns-{zone}.conf"))
    }

    pub(crate) fn key_file(&self, key: &str) -> PathBuf {
        let id = key.strip_prefix("keel-").expect("a key name");
        self.path("named").join(format!("keel-dns-key-{id}.conf"))
    }

    pub(crate) fn index(&self) -> String {
        fs::read_to_string(self.path("named").join("keel-dns-zones.conf")).unwrap_or_default()
    }

    pub(crate) fn index_of(&self, servers: &[(&str, &[&str])], zones: &[&str]) -> String {
        let mut index = String::new();
        for (key, _) in servers {
            index.push_str(&format!("include \"{}\";\n", self.key_file(key).display()));
        }
        let acl: String = if servers.is_empty() {
            "none; ".to_owned()
        } else {
            servers
                .iter()
                .map(|(key, _)| format!("key \"{key}\"; "))
                .collect()
        };
        let notify: String = servers
            .iter()
            .flat_map(|(key, addresses)| {
                addresses
                    .iter()
                    .map(move |address| format!("{address} key \"{key}\"; "))
            })
            .collect();
        index.push_str(&format!(
            "acl \"{LIST}\" {{ {acl}}};\nprimaries \"{LIST}\" {{ {notify}}};\n"
        ));
        for zone in zones {
            index.push_str(&format!("include \"{}\";\n", self.include(zone).display()));
        }
        index
    }

    pub(crate) fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    pub(crate) fn leak_keys(&self, leak: bool) {
        let flag = self.path("leak");
        if leak {
            fs::write(flag, "").expect("the flag");
        } else {
            fs::remove_file(flag).expect("the flag is removed");
        }
    }

    pub(crate) fn echo(&self, echo: Echo) {
        for (flag, on) in [
            ("echo-lines", matches!(echo, Echo::Lines)),
            ("echo-keys", matches!(echo, Echo::Keys)),
        ] {
            let path = self.path(flag);
            if on {
                fs::write(path, "").expect("the flag");
            } else if path.exists() {
                fs::remove_file(path).expect("the flag is removed");
            }
        }
    }

    pub(crate) fn refuse_while_included(&self, files: &[&Path]) {
        let lines: String = files
            .iter()
            .map(|file| format!("{}\n", file.display()))
            .collect();
        fs::write(self.path("refuse"), lines).expect("the flag");
    }

    pub(crate) fn refuse_naming_nobody(&self) {
        fs::write(self.path("stubborn"), "").expect("the flag");
    }

    pub(crate) fn check_includes(&self) {
        fs::write(self.path("strict"), "").expect("the flag");
    }

    pub(crate) fn empty(&self) {
        for sub in ["zones", "named"] {
            fs::remove_dir_all(self.path(sub)).expect("a directory of the site is removed");
            fs::create_dir(self.path(sub)).expect("a directory of the site");
        }
    }

    pub(crate) fn crash(&self, crashed: bool) {
        let flag = self.path("named.crashed");
        if crashed {
            fs::write(flag, "").expect("the flag");
        } else {
            fs::remove_file(flag).expect("the flag is removed");
        }
    }

    pub(crate) fn fail_checks(&self, broken: bool) {
        let flag = self.path("broken");
        if broken {
            fs::write(flag, "").expect("the flag");
        } else {
            fs::remove_file(flag).expect("the flag is removed");
        }
    }
}

fn zones_checked(index: &Path) -> String {
    r#"refused=0
for include in $(sed -n 's/^include "\(.*\)";$/\1/p' INDEX 2>/dev/null); do
  file=$(sed -n 's/^ *file "\(.*\.zone\)";$/\1/p' "$include" 2>/dev/null)
  [ -f "$file" ] || continue
  name=$(basename "$file" .zone)
  name=${name#keel-dns-}
  reason=
  if grep -qE '^[^ ]*_[^ ]* [0-9]+ IN (A|AAAA|MX) ' "$file" && ! grep -qxF '    check-names warn;' "$include"; then
    reason='bad owner name (check-names)'
  fi
  grep -qF 'refused by the test' "$file" && reason='refused by the test'
  if [ -n "$reason" ]; then
    echo "zone $name/IN: not loaded due to errors."
    echo "_default/$name/IN: $reason" >&2
    refused=1
  else
    echo "zone $name/IN: loaded serial 1"
  fi
done
[ $refused -eq 0 ] || exit 1"#
        .replace("INDEX", &index.display().to_string())
}

pub(crate) async fn dns(site: &Site) -> Harness {
    composed(site).boot().await
}

pub(crate) fn composed(site: &Site) -> Builder {
    serving_as(site, NAMESERVER)
}

pub(crate) fn serving_as(site: &Site, nameserver: &str) -> Builder {
    Harness::new()
        .product(&keel_dns::MANIFEST)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::stats::MODULE)
        .section("dns", site.section(nameserver))
        .agent(&site.policy())
}

pub(crate) fn peered(builder: Builder) -> Builder {
    builder
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::audit::MODULE)
        .module(&keel_system::webhooks::MODULE)
        .module(&keel_system::peers::MODULE)
}

pub(crate) fn follow(harness: &Harness, on: bool) {
    let Some(following) = harness.registry().services().get::<Following>() else {
        return;
    };
    if on {
        following.resume();
    } else {
        following.pause();
    }
}

pub(crate) fn data(reply: &Reply) -> &Value {
    reply
        .data()
        .unwrap_or_else(|| panic!("a result was expected, got {:?}", reply.error()))
}

pub(crate) async fn create(harness: &Harness, who: Who, name: &str) -> String {
    let reply = harness
        .call(who, "dns.zone.create", json!({ "name": name }))
        .await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

pub(crate) async fn audited(site: &Site) -> Harness {
    composed(site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await
}

pub(crate) async fn traced(
    harness: &Harness,
    assistant: &Principal,
    request: &str,
    func: &str,
    params: Value,
) -> Value {
    let options = CallOptions {
        request_id: Some(request.to_owned()),
        ..CallOptions::default()
    };
    let reply = harness.call_with(assistant, func, params, options).await;
    data(&reply).clone()
}

pub(crate) async fn unmarked(harness: &Harness, request: &str) -> Vec<String> {
    harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides the flush")
        .flush()
        .await
        .expect("the audit is written");
    harness.unmarked(request).await
}

pub(crate) async fn rows(harness: &Harness, sql: &str) -> Vec<String> {
    harness.database().rows(sql).await
}

pub(crate) async fn eventually<F>(what: &str, mut done: F)
where
    F: AsyncFnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what} did not happen within {PATIENCE:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub(crate) async fn zone_file_has(site: &Site, zone: &str, lines: &[String]) {
    eventually(
        &format!("the zone file of {zone} with {lines:?}"),
        async || {
            fs::read_to_string(site.zone_file(zone))
                .is_ok_and(|file| lines.iter().all(|line| file.lines().any(|at| at == line)))
        },
    )
    .await;
}

pub(crate) async fn state_becomes(harness: &Harness, id: &str, state: &str) {
    let sql = format!("SELECT state FROM dns_zone WHERE id = '{id}'");
    eventually(&format!("the zone {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

pub(crate) async fn tick_ends(harness: &Harness, wanted: Outcome) {
    eventually(&format!("a tick that ends {wanted:?}"), async || {
        harness
            .clock()
            .advance(keel::sdk::chrono::Duration::minutes(3));
        job_ends(harness, "dns.secondary.tick").await == wanted
    })
    .await;
}

pub(crate) async fn run_poll(harness: &Harness) {
    run_job(harness, POLL_JOB).await;
}

pub(crate) async fn run_job(harness: &Harness, job: &str) {
    assert_eq!(job_ends(harness, job).await, Outcome::Ok, "{job}");
}

pub(crate) async fn job_ends(harness: &Harness, job: &str) -> Outcome {
    let scheduler = harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the cron module provides the scheduler");
    eventually("the leader takes the lock", async || scheduler.is_leader()).await;
    let started = loop {
        match scheduler.run_now(job).await {
            Ok(started) => break started,
            Err(error) if error.key() == ERROR_RUNNING => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("{job} did not start: {error:?}"),
        }
    };
    tokio::time::timeout(PATIENCE, scheduler.wait(started.run))
        .await
        .expect("the job ends in time")
        .expect("the outcome is read")
}

pub(crate) fn names(reply: &Reply) -> Vec<String> {
    data(reply)["data"]
        .as_array()
        .expect("a page")
        .iter()
        .map(|row| row["name"].as_str().expect("a name").to_owned())
        .collect()
}
