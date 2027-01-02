use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::preview::previewed;
use super::{Desk, OP_INSTALL, OP_LIST, OP_PREVIEW, OP_PROGRESS, OP_REMOVE, execute, serve};
use crate::policy::Policy;
use crate::protocol::{Actor, Failure, Request};
use crate::stub::write_tool;

const PACKAGES: [&str; 7] = [
    "podman",
    "catatonit",
    "crun",
    "netavark",
    "aardvark-dns",
    "uidmap",
    "nftables",
];
const SHIPPED: &str =
    "  software: { allow: [nginx, php, vsftpd, mariadb, postgresql, bind, postfix, dovecot] }\n";
const CHECK: &str = "keel containers setup --check --json";
const CLOSE: &str = "keel containers setup --close-storage";
const SETUP: &str = "keel containers setup";
const REFUSED: &str = "the policy is not laid out the way this command can change";

const APT_GET: &str = r#"#!/bin/sh
verb=$1; mode=real; names=
shift
while [ $# -gt 0 ]; do
  case $1 in
    -o) shift ;;
    --simulate) mode=plan ;;
    --print-uris) mode=size ;;
    -*) ;;
    *) names="$names $1" ;;
  esac
  shift
done
echo "apt-get $verb $mode" >> ROOT/calls
if [ $verb = update ]; then
  if [ -f ROOT/fresh.json ]; then cp ROOT/fresh.json ROOT/check.json; fi
  [ -f ROOT/offline ] && echo "W: Failed to fetch http://deb.example.org/InRelease  Temporary failure resolving 'deb.example.org'" >&2
  exit 0
fi
if [ $mode = plan ]; then
  if [ -f ROOT/listless ]; then echo "E: Unable to locate package podman" >&2; exit 100; fi
  for name in $names conmon; do echo "Inst $name (5.4.2 Debian:13 [all])"; done
  exit 0
fi
if [ $mode = size ]; then
  [ -f ROOT/sizeless ] && exit 100
  echo "Need to get 31.0 kB of archives."
  echo "After this operation, 118 kB of additional disk space will be used."
  exit 0
fi
if [ -f ROOT/offline ]; then
  echo "E: Failed to fetch http://deb.example.org/podman.deb  Could not connect to deb.example.org:80" >&2
  exit 100
fi
for name in $names; do printf '%s\tii \t5.4.2\n' $name >> ROOT/packages; done
cp ROOT/installed.json ROOT/check.json
"#;
const KEEL: &str = r#"#!/bin/sh
echo "keel $*" >> ROOT/calls
case "$*" in
  *" --check --json")
    if [ -f ROOT/commandless ]; then echo "error: unrecognized subcommand 'containers'" >&2; exit 2; fi
    [ -f ROOT/slow ] && sleep 30
    cat ROOT/check.json ;;
  "containers setup --close-storage" | "panel setup mail --before-packages")
    if [ -f ROOT/open ]; then echo "error: the storage of Podman is not closed" >&2; exit 1; fi ;;
  "containers setup" | *" --turn-on")
    if [ -f ROOT/broken ]; then echo "error: the new policy is not taken" >&2; exit 1; fi
    [ -f ROOT/unproven ] || cp ROOT/done.json ROOT/check.json ;;
  *) exit 64 ;;
esac
"#;
const SYSTEMD_RUN: &str =
    "#!/bin/sh\necho systemd-run >> ROOT/calls\necho ActiveState=active > ROOT/unit\n";

struct Server {
    dir: TempDir,
    desk: Desk,
}

fn told(found: &[&str], packages: &[&str], changes: &[&str], refusal: Value) -> String {
    json!({
        "engine": "podman",
        "found": found,
        "packages": packages,
        "changes": changes,
        "refusal": refusal,
        "separateIds": true,
    })
    .to_string()
}

fn key(answer: Result<Value, Failure>) -> String {
    answer.unwrap_err().key
}

impl Server {
    fn new() -> Self {
        let server = Self {
            dir: tempfile::tempdir().unwrap(),
            desk: Desk::default(),
        };
        let left = ["write the section", "start keel-containers.service"];
        let whole = [&["install podman"][..], &left[..]].concat();
        server.set("check.json", &told(&[], &PACKAGES, &whole, Value::Null));
        server.set(
            "installed.json",
            &told(&["podman"], &[], &left, Value::Null),
        );
        server.set("done.json", &told(&["podman"], &[], &[], Value::Null));
        for (name, text) in [
            ("packages", ""),
            ("calls", ""),
            ("unit", "ActiveState=inactive\n"),
            (
                "etc/os-release",
                "NAME=Debian\nID=debian\nVERSION_ID=\"13\"\n",
            ),
        ] {
            server.set(name, text);
        }
        for (name, body) in [
            ("apt-get", APT_GET),
            ("keel", KEEL),
            ("systemd-run", SYSTEMD_RUN),
            ("dpkg", "#!/bin/sh\necho dpkg >> ROOT/calls\n"),
            ("dpkg-query", "#!/bin/sh\ncat ROOT/packages\n"),
            ("systemctl", "#!/bin/sh\ncat ROOT/unit\n"),
        ] {
            let root = server.dir.path().display().to_string();
            write_tool(&server.path(name), &body.replace("ROOT", &root));
        }
        server
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn set(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn policy(&self, tail: &str) -> Policy {
        let root = self.dir.path().display();
        Policy::parse(&format!(
            "policy:\n{tail}  tools: {{ apt_get: {root}/apt-get, dpkg: {root}/dpkg, dpkg_query: {root}/dpkg-query, systemctl: {root}/systemctl, systemd_run: {root}/systemd-run, keel: {root}/keel, software_dir: {root}/jobs, system_root: {root} }}\n"
        ))
        .unwrap()
    }

    fn ask(&self, tail: &str, op: &str, args: Value) -> Result<Value, Failure> {
        let request = Request {
            id: 1,
            op: op.to_owned(),
            actor: Actor {
                login: "alice".to_owned(),
                level: "admin".to_owned(),
            },
            request_id: "r".to_owned(),
            product: "containers".to_owned(),
            node: None,
            args,
        };
        execute(&self.policy(tail), &self.desk, None, &request).unwrap()
    }

    fn install(&self) -> Result<String, Failure> {
        let answer = self.ask(SHIPPED, OP_INSTALL, json!({ "program": "containers" }))?;
        Ok(answer["job"].as_str().unwrap().to_owned())
    }

    fn preview(&self, tail: &str) -> Value {
        let args = json!({ "program": "containers" });
        self.ask(tail, OP_PREVIEW, args).unwrap()
    }

    fn progress(&self, job: &str) -> Value {
        let args = json!({ "job": job });
        self.ask(SHIPPED, OP_PROGRESS, args).unwrap()
    }

    fn work(&self, tail: &str, job: &str) -> Value {
        serve(&self.policy(tail), job);
        self.set("unit", "ActiveState=inactive\n");
        self.progress(job)
    }

    fn run(&self) -> Value {
        let job = self.install().unwrap();
        self.work(SHIPPED, &job)
    }

    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.path("calls")).unwrap();
        self.set("calls", "");
        calls.lines().map(str::to_owned).collect()
    }

    fn installed(&self) -> usize {
        let packages = fs::read_to_string(self.path("packages")).unwrap();
        packages.lines().count()
    }
}

#[test]
fn the_check_goes_first_then_the_packages_then_the_command_and_a_repeat_installs_nothing() {
    let server = Server::new();
    let done = server.run();
    assert_eq!(
        (&done["state"], &done["error"]),
        (&json!("done"), &Value::Null)
    );
    assert_eq!(
        server.calls(),
        [
            "systemd-run",
            CHECK,
            "dpkg",
            "apt-get update real",
            CHECK,
            "apt-get install plan",
            "apt-get install size",
            CLOSE,
            "apt-get install plan",
            "apt-get install real",
            SETUP,
            CHECK,
        ]
    );
    assert_eq!(server.installed(), PACKAGES.len());

    assert_eq!(server.run()["state"], "done");
    assert_eq!(server.calls(), ["systemd-run", CHECK, "dpkg", SETUP, CHECK]);
}

#[test]
fn a_policy_that_does_not_allow_containers_stops_everything_before_the_first_change() {
    let server = Server::new();
    let args = json!({ "program": "containers" });
    let denied = SHIPPED.replace(" }", ", deny: [containers] }");
    let changed = SHIPPED.replace("nginx, ", "");
    let shortened = "  packages: { allow: [nginx, podman] }\n".to_owned();
    for tail in [&denied, &changed, &shortened] {
        assert_eq!(
            key(server.ask(tail, OP_INSTALL, args.clone())),
            "host.error.policy",
            "{tail}"
        );
        let seen = server.preview(tail);
        assert_eq!(
            (&seen["allowed"], &seen["packages"], &seen["facts"]),
            (&json!(false), &json!([]), &Value::Null),
            "{tail}"
        );
    }
    let missing = &server.preview(&denied)["missing"];
    assert_eq!(
        *missing,
        json!({ "key": "software.deny", "add": [], "remove": ["containers"] })
    );
    assert_eq!(server.calls(), Vec::<String>::new());

    let job = server.install().unwrap();
    let ended = server.work(&denied, &job);
    assert_eq!(ended["error"]["key"], "host.error.policy");
    assert_eq!(server.calls(), ["systemd-run"]);
}

#[test]
fn a_request_carries_the_name_of_the_program_and_nothing_else() {
    let server = Server::new();
    for (field, value) in [
        ("packages", json!(["podman"])),
        ("path", json!("/tmp/keel")),
        ("shared_ids", json!("accept")),
        ("engine", json!("docker")),
        ("modules", json!(["podman"])),
        ("port", json!(5433)),
    ] {
        let args = json!({ "program": "containers", field: value });
        for op in [OP_INSTALL, OP_PREVIEW] {
            let answer = server.ask(SHIPPED, op, args.clone());
            assert_eq!(key(answer), "host.error.args", "{op} {field}");
        }
    }
    let removal = server.ask(SHIPPED, OP_REMOVE, json!({ "program": "containers" }));
    assert_eq!(key(removal), "host.error.unsupported");
    assert_eq!(server.calls(), Vec::<String>::new());
}

#[test]
fn what_the_check_refuses_or_names_from_outside_the_recipe_ends_the_job_untouched() {
    let server = Server::new();
    let refusal = json!({ "key": "policy_layout", "detail": REFUSED });
    for (check, expected) in [
        (told(&[], &[], &[], refusal), "host.error.policy"),
        (
            told(
                &[],
                &["podman", "openssh-server"],
                &["install"],
                Value::Null,
            ),
            "host.error.conflict",
        ),
        ("{}".to_owned(), "host.error.exec_failed"),
    ] {
        server.set("check.json", &check);
        let seen = server.preview(SHIPPED);
        assert_ne!(seen["refusal"], Value::Null, "{check}");
        assert_eq!(server.calls(), [CHECK]);
        assert_eq!(server.run()["error"]["key"], expected, "{check}");
        assert_eq!(server.calls(), ["systemd-run", CHECK]);
    }
}

#[test]
fn what_the_check_refuses_only_after_the_lists_are_fresh_ends_the_job_before_any_package() {
    let server = Server::new();
    let refusal = json!({ "key": "php_version", "detail": "stands for php8.5-fpm" });
    server.set("fresh.json", &told(&[], &PACKAGES, &["install"], refusal));
    let error = &server.run()["error"];
    assert_eq!(
        *error,
        json!({ "key": "host.error.foreign", "detail": "stands for php8.5-fpm" })
    );
    assert_eq!(
        server.calls(),
        ["systemd-run", CHECK, "dpkg", "apt-get update real", CHECK]
    );
    assert_eq!(server.installed(), 0);
}

#[test]
fn a_check_that_names_fewer_packages_once_the_lists_are_fresh_takes_none_from_the_job() {
    let server = Server::new();
    let (first, second) = PACKAGES.split_at(PACKAGES.len() - 1);
    server.set("check.json", &told(&[], first, &["install"], Value::Null));
    server.set(
        "fresh.json",
        &told(&["podman"], second, &["install"], Value::Null),
    );
    assert_eq!(server.run()["state"], "done");
    assert_eq!(server.installed(), PACKAGES.len());
}

#[test]
fn a_job_that_failed_at_any_step_is_finished_by_a_repeat_that_installs_nothing_twice() {
    for (fault, expected, installed) in [
        ("commandless", "host.error.unsupported", 0),
        ("offline", "host.error.download", 0),
        ("open", "host.error.exec_failed", 0),
        ("broken", "host.error.exec_failed", PACKAGES.len()),
        ("unproven", "host.error.exec_failed", PACKAGES.len()),
    ] {
        let server = Server::new();
        server.set(fault, "");
        let failed = server.run();
        assert_eq!(failed["state"], "failed", "{fault}");
        assert_eq!(failed["error"]["key"], expected, "{fault}");
        assert_eq!(server.installed(), installed, "{fault}");
        fs::remove_file(server.path(fault)).unwrap();
        assert_eq!(server.run()["state"], "done", "{fault}");
        assert_eq!(server.installed(), PACKAGES.len(), "{fault}");
    }
}

#[test]
fn a_plan_that_fails_on_lists_that_were_not_refreshed_is_a_failed_download() {
    let server = Server::new();
    server.set("listless", "");
    assert_eq!(server.run()["error"]["key"], "host.error.exec_failed");
    server.set("offline", "");
    let error = &server.run()["error"];
    assert_eq!(error["key"], "host.error.download");
    let detail = error["detail"].as_str().unwrap();
    assert!(
        detail.contains("Unable to locate package podman"),
        "{detail}"
    );
}

#[test]
fn two_requests_make_one_job_and_an_agent_that_started_again_follows_it() {
    let mut server = Server::new();
    let job = server.install().unwrap();
    let busy = server.install().unwrap_err();
    assert_eq!(busy.key, "host.error.busy");
    assert!(busy.detail.contains(&job), "{}", busy.detail);
    assert_eq!(server.calls(), ["systemd-run"]);
    server.desk = Desk::default();
    assert_eq!(server.progress(&job)["state"], "running");
    assert_eq!(server.work(SHIPPED, &job)["state"], "done");
}

#[test]
fn a_preview_tells_what_comes_and_goes_without_what_is_not_known() {
    let server = Server::new();
    let seen = server.preview(SHIPPED);
    assert_eq!(
        (&seen["state"], &seen["allowed"], &seen["refusal"]),
        (&json!("absent"), &json!(true), &Value::Null)
    );
    assert_eq!(
        seen["system"],
        json!({ "id": "debian", "version": "13", "fits": true })
    );
    assert_eq!(
        (&seen["download"], &seen["disk"]),
        (&json!(31_000), &json!(118_000))
    );
    let packages = seen["packages"].as_array().unwrap();
    assert_eq!(packages.len(), PACKAGES.len() + 1);
    assert_eq!(packages[0], json!({ "name": "podman", "version": "5.4.2" }));
    assert_eq!(seen["facts"]["separateIds"], true);

    server.set("sizeless", "");
    let seen = server.preview(SHIPPED);
    assert_eq!(seen["packages"].as_array().unwrap().len(), packages.len());
    server.set("listless", "");
    let bare = server.preview(SHIPPED);
    assert_eq!(
        bare["packages"][0],
        json!({ "name": "podman", "version": null })
    );
    for seen in [&seen, &bare] {
        for unknown in ["download", "disk", "refusal"] {
            assert_eq!(seen[unknown], Value::Null, "{unknown}");
        }
    }

    server.set("check.json", &told(&["podman"], &[], &[], Value::Null));
    let seen = server.preview(SHIPPED);
    assert_eq!(
        (&seen["state"], &seen["download"]),
        (&json!("installed"), &json!(0))
    );
    let changes = server.calls();
    assert!(
        !changes.iter().any(|call| call.ends_with("real")),
        "{changes:?}"
    );
}

#[test]
fn a_preview_passes_the_refusal_on_and_a_check_that_takes_too_long_is_not_one() {
    let server = Server::new();
    let refusal = json!({ "key": "two_engines", "detail": "choose one" });
    server.set("check.json", &told(&["docker"], &[], &[], refusal.clone()));
    let seen = server.preview(SHIPPED);
    assert_eq!(
        (&seen["refusal"], &seen["state"]),
        (&refusal, &json!("partial"))
    );

    server.set("packages", "podman\tii \t5.4.2\n");
    let looks_whole =
        format!("{SHIPPED}  products: {{ containers: {{ classes: {{ containers: {{}} }} }} }}\n");
    server.set("commandless", "");
    let seen = server.preview(&looks_whole);
    assert_eq!(seen["refusal"]["key"], "host.error.unsupported");
    assert_eq!(seen["state"], "partial");
    fs::remove_file(server.path("commandless")).unwrap();

    server.set("slow", "");
    let limit = Duration::from_secs(3);
    let seen = previewed(&server.policy(&looks_whole), "containers", limit).unwrap();
    assert_eq!(seen["state"], "partial");
    for unknown in ["facts", "refusal", "download", "disk"] {
        assert_eq!(seen[unknown], Value::Null, "{unknown}");
    }
}

#[test]
fn a_whole_bind_is_partial_until_the_index_of_the_zones_is_there_and_its_configuration_is_kept() {
    let server = Server::new();
    let conf = "etc/bind/named.conf";
    let own = "zone \"own.example\" { type primary; file \"own\"; };\n";
    server.set(conf, own);
    let state = |tail: &str| {
        let list = server.ask(tail, OP_LIST, json!({})).unwrap();
        let programs = list["programs"].as_array().unwrap();
        let bind = programs.iter().find(|program| program["id"] == "bind");
        bind.unwrap()["state"].clone()
    };
    let index = "etc/bind/keel/keel-dns-zones.conf";
    server.set(index, "");
    assert_eq!(state(SHIPPED), "absent");

    let whole = ["bind9", "bind9-utils", "bind9-dnsutils", ""].join("\tii \t1:9.20.11\n");
    server.set("packages", &whole);
    assert_eq!(state(SHIPPED), "installed");
    fs::remove_file(server.path(index)).unwrap();
    assert_eq!(state(SHIPPED), "partial");
    let denied = server.ask("", OP_PREVIEW, json!({ "program": "bind" }));
    assert_eq!(denied.unwrap()["state"], "partial");

    server.set("elsewhere/keel-dns-zones.conf", "");
    let elsewhere = server.path("elsewhere");
    let moved = format!("  file_roots: {{ named: {} }}\n", elsewhere.display());
    assert_eq!(state(&moved), "installed");
    fs::remove_dir(server.path("etc/bind/keel")).unwrap();
    server.set("etc/bind/keel", "");
    assert_eq!(state(SHIPPED), "installed");
    assert_eq!(fs::read_to_string(server.path(conf)).unwrap(), own);
    assert_eq!(server.calls(), Vec::<String>::new());
}

#[test]
fn a_whole_mail_is_partial_until_its_setup_has_left_a_mark_of_each_part() {
    let server = Server::new();
    let seen = || {
        let args = json!({ "program": "mail" });
        let denied = server.ask("", OP_PREVIEW, args).unwrap();
        let list = server.ask(SHIPPED, OP_LIST, json!({})).unwrap();
        let programs = list["programs"].as_array().unwrap().clone();
        let mail = programs.into_iter().find(|program| program["id"] == "mail");
        [mail.unwrap()["state"].clone(), denied["state"].clone()]
    };
    let servers = [
        "postfix",
        "dovecot-core",
        "dovecot-imapd",
        "dovecot-lmtpd",
        "",
    ]
    .join("\tii \t3.10.5\n");
    for signer in ["", "rspamd\tii \t3.12.1\n"] {
        server.set("packages", &(servers.clone() + signer));
        assert_eq!(seen(), ["partial", "partial"], "{signer}");
    }
    server.set("etc/keel-mail-filter/rspamd.conf", "");
    let [client, sends, keeps] =
        ["ready", "sends", "keeps-entries"].map(|mark| format!("etc/keel-webmail/{mark}"));
    for mark in [&client, &sends, &keeps] {
        server.set(mark, "");
    }
    assert_eq!(seen(), ["partial", "partial"], "the setup was cut short");
    for signer in ["ready", "own-filter"] {
        let signer = format!("etc/keel-mail-filter/{signer}");
        server.set(&signer, "");
        assert_eq!(seen(), ["partial", "partial"], "no mark of the sending");
        for sending in ["submission-ready", "own-submission"] {
            let sending = format!("etc/postfix/keel/{sending}");
            server.set(&sending, "");
            assert_eq!(seen(), ["installed", "installed"], "{signer} {sending}");
            let without_client = match cfg!(feature = "webmail") {
                true => "partial",
                false => "installed",
            };
            for (mark, others) in [
                (&client, &["turned-off"][..]),
                (&sends, &["reads-only", "turned-off"][..]),
                (&keeps, &["turned-off"][..]),
            ] {
                fs::remove_file(server.path(mark)).unwrap();
                assert_eq!(seen(), [without_client; 2], "{mark} is not there");
                for other in others {
                    let other = format!("etc/keel-webmail/{other}");
                    server.set(&other, "");
                    assert_eq!(seen(), ["installed", "installed"], "{other}");
                    fs::remove_file(server.path(&other)).unwrap();
                }
                server.set(mark, "");
            }
            fs::remove_file(server.path(&signer)).unwrap();
            assert_eq!(seen(), ["partial", "partial"], "{sending}");
            server.set(&signer, "");
            fs::remove_file(server.path(&sending)).unwrap();
        }
        fs::remove_file(server.path(&signer)).unwrap();
    }
}

#[test]
fn bind_vsftpd_mail_and_web_are_set_up_by_the_commands_of_their_products_and_nothing_else() {
    for (program, command, packages, before) in [
        ("bind", "dns setup", &["bind9", "bind9-utils"][..], false),
        ("vsftpd", "panel setup ftp", &["vsftpd"][..], false),
        (
            "mail",
            "panel setup mail",
            &["postfix", "dovecot-core"][..],
            true,
        ),
        ("web", "panel setup web", &["nginx", "php-fpm"][..], false),
    ] {
        let server = Server::new();
        let check = format!("keel {command} --turn-on --check --json");
        let refusal = json!({ "key": "own_named_conf", "detail": "changed by hand" });
        server.set("check.json", &told(&[], &[], &[], refusal));
        let run = || {
            let args = json!({ "program": program });
            let answer = server.ask(SHIPPED, OP_INSTALL, args).unwrap();
            server.work(SHIPPED, answer["job"].as_str().unwrap())
        };
        assert_eq!(run()["error"]["key"], "host.error.foreign", "{program}");
        assert_eq!(server.calls(), ["systemd-run", check.as_str()]);

        server.set(
            "check.json",
            &told(&[], packages, &["install"], Value::Null),
        );
        assert_eq!(run()["state"], "done", "{program}");
        let calls = server.calls();
        let of_keel: Vec<&str> = calls
            .iter()
            .filter(|call| call.starts_with("keel") || call.ends_with("install real"))
            .map(String::as_str)
            .collect();
        let first = format!("keel {command} --before-packages");
        let setup = format!("keel {command} --turn-on");
        let mut expected = vec![check.as_str(), check.as_str()];
        expected.extend(before.then_some(first.as_str()));
        expected.extend(["apt-get install real", setup.as_str(), check.as_str()]);
        assert_eq!(of_keel, expected, "{program}");
        assert_eq!(server.installed(), packages.len(), "{program}");
        let removal = server.ask(SHIPPED, OP_REMOVE, json!({ "program": program }));
        assert_eq!(key(removal), "host.error.unsupported", "{program}");
    }
}
