use std::fs::{self, OpenOptions, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use keel_containers_agent::{Machine, System};
use keel_containers_engine::Kind;
use keel_containers_rules::policy::Policy;
use keel_containers_rules::ports::{Port, Protocol, Published, Taken, closing, table};
use nix::sys::stat::Mode;
use nix::unistd::mkfifo;
use serde_json::json;

const HEAD: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt\n";

fn put(base: &Path, path: &str, text: &str) {
    let path = base.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_machine_feeds_the_table_to_nft_and_reads_the_listeners_of_the_kernel() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path();
    let nft = "#!/bin/sh\necho \"$*\" >>\"${0%/*}/asked\"\ncat >\"${0%/*}/given\"\n";
    let failing = "#!/bin/sh\necho 'Error: syntax error' >&2\nexit 1\n";
    let absent = "#!/bin/sh\necho 'Error: No such file or directory' >&2\nexit 1\n";
    let ending = "#!/bin/sh\n[ \"$1\" = is-active ] && echo deactivating || echo running\nexit 1\n";
    put(base, "usr/bin/systemctl", ending);
    put(base, "whole/usr/bin/systemctl", "#!/bin/sh\necho active\n");
    for (place, nft) in [("whole", nft), ("failing", failing), ("absent", absent)] {
        put(base, &format!("{place}/usr/sbin/nft"), nft);
    }
    let no_unit =
        "Failed to get unit file state for podman-restart.service: No such file or directory";
    let no_bus = "Failed to connect to bus: No such file or directory";
    let restarts = [
        ("on", "enabled", "", Some(true)),
        ("off", "disabled", "", Some(false)),
        ("no-unit", "", no_unit, Some(false)),
        ("no-bus", "", no_bus, None),
        ("new-word", "indirect", "", None),
    ];
    for (place, out, err, _) in restarts {
        let script = format!(
            "#!/bin/sh\n[ \"$*\" = 'is-enabled podman-restart.service' ] || exit 9\necho '{out}'\necho '{err}' >&2\nexit 1\n"
        );
        put(base, &format!("{place}/usr/bin/systemctl"), &script);
    }
    let raising = [
        ("raising", "ActiveState=activating\nJob=77", Some(true)),
        ("queued", "ActiveState=inactive\nJob=77", Some(true)),
        ("raised", "ActiveState=active", Some(false)),
        ("unused", "ActiveState=inactive", Some(false)),
        ("silent", "", None),
    ];
    for (place, out, _) in raising {
        let script = format!(
            "#!/bin/sh\n[ \"$*\" = 'show --property=ActiveState,Job podman-restart.service' ] && echo '{out}'\n"
        );
        put(base, &format!("{place}/usr/bin/systemctl"), &script);
    }
    let later = "#!/bin/sh\n[ \"$*\" = '--no-block try-restart keel-podman.service' ]\n";
    put(base, "later/usr/bin/systemctl", later);
    let policy = json!({
        "site_address": "10.20.0.5", "panel_addresses": ["10.20.0.1"],
        "site_users": { "from": 100_000, "to": 165_535 },
    });
    let policy = Policy::parse(&policy).unwrap();
    let port = json!({ "server_port": 18080, "container_port": 80, "protocol": "tcp" });
    let port: Port = serde_json::from_value(port).unwrap();
    let ports: [Published; 1] = [port.published(&policy)];
    let machine = |place: &str| Machine::new(policy.clone(), base.join(place));

    let read = |name: &str| fs::read_to_string(base.join("whole/usr/sbin").join(name)).unwrap();
    machine("whole").guard_ports(&ports, &[]).unwrap();
    assert_eq!(read("given"), table(&ports, &[], &policy));
    assert!(machine("whole").has_guards().unwrap());
    assert_eq!(read("asked"), "-f -\nlist table inet keel_containers\n");
    let closed = [Taken::from(&ports[0])];
    let lifted = [Taken {
        port: 18081,
        ..closed[0]
    }];
    machine("whole").close_ports(&closed, &lifted).unwrap();
    assert_eq!(read("given"), closing(&closed, &lifted));
    let refused = machine("failing").guard_ports(&ports, &[]).unwrap_err();
    assert!(refused.contains("syntax error"), "{refused}");
    assert!(machine("failing").has_guards().is_err());
    assert!(!machine("absent").has_guards().unwrap());
    assert!(machine("nowhere").guard_ports(&ports, &[]).is_err());
    assert!(machine("").is_going_down(Kind::Docker).unwrap());
    assert!(!machine("").is_engine_on(Kind::Docker).unwrap());
    assert!(machine("whole").is_engine_on(Kind::Docker).unwrap());
    assert!(machine("nowhere").is_engine_on(Kind::Docker).is_err());
    assert!(machine("no-bus").is_engine_on(Kind::Docker).is_err());
    machine("later").refresh_engine(Kind::Podman).unwrap();
    for (place, .., expected) in restarts {
        assert_eq!(machine(place).restarts_at_boot().ok(), expected, "{place}");
    }
    for (place, _, expected) in raising {
        assert_eq!(machine(place).is_podman_raising().ok(), expected, "{place}");
    }

    let interfaces = machine("").interfaces().unwrap();
    assert!(interfaces.iter().any(|one| one.address.is_loopback()));
    assert!(interfaces.iter().all(|one| !one.name.is_empty()));

    let line = |port: &str, state: &str| format!("   0: 0100007F:{port} 00000000:0000 {state} 0\n");
    let six = "   0: 00000000000000000000000000000000:0050 0:0000 0A 0\n";
    let tcp = [HEAD, &line("1F90", "0A"), &line("1F91", "01")].concat();
    put(base, "proc/net/tcp", &tcp);
    assert!(machine("").busy_ports().is_err());
    put(base, "proc/net/udp", &[HEAD, &line("0035", "07")].concat());
    put(base, "proc/net/tcp6", &[HEAD, six].concat());
    let busy = machine("").busy_ports().unwrap().listening;
    let busy = busy
        .iter()
        .map(|one| (one.address.to_string(), one.port, one.protocol));
    let (tcp, udp) = (Protocol::Tcp, Protocol::Udp);
    let expected = [
        ("127.0.0.1", 8080, tcp),
        ("::", 80, tcp),
        ("127.0.0.1", 53, udp),
    ];
    let expected = expected.map(|(address, port, protocol)| (address.to_owned(), port, protocol));
    assert_eq!(Vec::from_iter(busy), expected);
    put(base, "proc/net/udp6", &[HEAD, "nonsense\n"].concat());
    assert!(machine("").busy_ports().is_err());
}

#[test]
fn a_profile_goes_to_the_parser_and_the_revision_of_the_policy_is_read_without_waiting() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path();
    let revision = "sys/kernel/security/apparmor/revision";
    let parser = "#!/bin/sh\necho \"$*\" >\"${0%/*}/asked\"\ncat >\"${0%/*}/given\"\n";
    let failing = "#!/bin/sh\necho 'AppArmor parser error at line 1' >&2\nexit 1\n";
    for (place, script, text) in [
        ("whole", parser, Some("17\n")),
        ("failing", failing, Some("words\n")),
        ("quiet", parser, None),
        ("off", parser, None),
    ] {
        put(base, &format!("{place}/usr/sbin/apparmor_parser"), script);
        if let Some(text) = text {
            put(base, &format!("{place}/{revision}"), text);
        }
    }
    put(base, &format!("without-parser/{revision}"), "17\n");
    let quiet = base.join("quiet").join(revision);
    fs::create_dir_all(quiet.parent().unwrap()).unwrap();
    mkfifo(&quiet, Mode::S_IRWXU).unwrap();
    let _kept_open = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&quiet)
        .unwrap();
    let policy = json!({ "site_users": { "from": 100_000, "to": 165_535 } });
    let policy = Policy::parse(&policy).unwrap();
    let machine = |place: &str| Machine::new(policy.clone(), base.join(place));

    for (place, expected) in [
        ("whole", Some(17)),
        ("quiet", Some(0)),
        ("off", None),
        ("without-parser", None),
    ] {
        assert_eq!(
            machine(place).policy_revision().unwrap(),
            expected,
            "{place}"
        );
    }
    let refused = machine("failing").policy_revision().unwrap_err();
    assert!(refused.contains("is no revision"), "{refused}");

    machine("whole").load_profile("profile one {}\n").unwrap();
    let read = |name: &str| fs::read_to_string(base.join("whole/usr/sbin").join(name)).unwrap();
    assert_eq!(read("asked"), "-Kr\n");
    assert_eq!(read("given"), "profile one {}\n");
    let refused = machine("failing").load_profile("profile").unwrap_err();
    assert!(refused.contains("parser error at line 1"), "{refused}");
    assert!(machine("without-parser").load_profile("profile").is_err());
}
