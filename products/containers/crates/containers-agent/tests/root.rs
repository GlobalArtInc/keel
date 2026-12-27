use std::fs::{self, Permissions};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::{PermissionsExt, chown};
use std::path::Path;
use std::time::{Duration, Instant};

use keel_containers_agent::{
    Error, Folders, Host, Inside, Machine, Program, Programs, Remap, Store, System,
};
use keel_containers_rules::names::{AdoptedName, Folder, Name};
use keel_containers_rules::policy::Policy;
use keel_containers_rules::ports::{Port, Protocol, Published, TABLE, Taken};
use serde_json::{Value, json};

const STRANGER: u32 = 1000;

fn make(path: &Path, mode: u32) {
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

fn policy(mut section: Value) -> Policy {
    section["site_users"] = json!({ "from": 100_000, "to": 165_535 });
    Policy::parse(&section).unwrap()
}

#[test]
#[ignore = "needs root"]
fn a_folder_belongs_to_the_number_the_container_runs_under() {
    let temporary = tempfile::tempdir().unwrap();
    let top = temporary.path().canonicalize().unwrap();
    let store = Store::open(&top.join("state"), 0).unwrap();
    let lock = store
        .lock(Instant::now() + Duration::from_secs(10))
        .unwrap();
    make(&top.join("srv"), 0o755);
    let (host, policy) = (Host::new(top, 0), policy(json!({})));
    let folders = Folders::new(&store, &host, &policy);
    let shop = AdoptedName::new("shop").unwrap();
    let inside = Inside { uid: 999, gid: 998 };
    let remap = Remap {
        uid: 231_072,
        gid: 300_000,
    };
    for (folder, remap, uid, gid) in [
        ("plain", None, 999, 998),
        ("moved", Some(remap), 232_071, 300_998),
    ] {
        let folder = Name::new(folder).unwrap();
        let made = folders
            .ensure(&lock, &shop, &folder, inside, remap)
            .unwrap();
        assert_eq!((made.uid, made.gid, made.mode), (uid, gid, 0o750));
        let other = Inside { uid: 1, gid: 1 };
        let found = folders.ensure(&lock, &shop, &folder, other, None).unwrap();
        assert_eq!((found.uid, found.gid, found.made), (uid, gid, false));
    }
}

#[test]
#[ignore = "needs root"]
fn a_directory_of_a_stranger_is_neither_a_state_nor_a_way_to_a_folder() {
    let temporary = tempfile::tempdir().unwrap();
    let top = temporary.path().canonicalize().unwrap();
    let state = top.join("state");
    make(&state, 0o700);
    chown(&state, Some(STRANGER), None).unwrap();
    let refused = Store::open(&state, 0);
    assert!(matches!(refused, Err(Error::Open { uid: STRANGER, .. })));

    let base = top.join("server");
    for (path, mode) in [
        ("", 0o755),
        ("opt", 0o755),
        ("opt/app", 0o700),
        ("opt/app/data", 0o755),
    ] {
        make(&base.join(path), mode);
    }
    chown(base.join("opt/app"), Some(STRANGER), None).unwrap();
    let policy = policy(json!({ "folders": { "app": "/opt/app/data" } }));
    let host = Host::new(base, 0);
    let store = Store::open(&top.join("other"), 0).unwrap();
    let refused = Folders::new(&store, &host, &policy).resolve(&Folder {
        stack: None,
        folder: Name::new("app").unwrap(),
    });
    let Err(Error::Open { command, .. }) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(
        command.as_deref(),
        Some("chown root:root /opt/app && chmod go-w /opt/app")
    );
}

#[test]
#[ignore = "needs root"]
fn the_kernel_takes_the_table_and_a_new_one_replaces_it_whole() {
    let policy = policy(json!({
        "site_address": "10.20.0.5",
        "panel_addresses": ["10.20.0.1", "10.20.0.2", "fd00::1"],
    }));
    let port = |address: &str, protocol: &str| -> Published {
        let port: Port = serde_json::from_value(json!({
            "address": address, "server_port": 18080, "container_port": 80, "protocol": protocol,
        }))
        .unwrap();
        port.published(&policy)
    };
    let nft = |args: &[&str]| Programs::default().run(Program::Nft, args, None).unwrap();
    let machine = Machine::new(policy.clone(), "/");
    assert!(!machine.has_guards().unwrap());
    machine
        .guard_ports(&[port("10.20.0.5", "tcp"), port("10.20.0.5", "udp")], &[])
        .unwrap();
    assert!(machine.has_guards().unwrap());
    machine
        .guard_ports(&[port("10.20.0.5", "udp")], &[])
        .unwrap();
    let kept = nft(&["list", "table", "inet", TABLE]).whole().unwrap().out;
    assert_eq!(kept.matches("udp dport 18080").count(), 2, "{kept}");
    assert!(!kept.contains("tcp dport 18080"), "{kept}");
    assert!(kept.contains("127.0.0.0/8"), "{kept}");

    let here = Ipv4Addr::LOCALHOST;
    let listener = TcpListener::bind((here, 0)).unwrap();
    let place = listener.local_addr().unwrap();
    let closed = [IpAddr::V4(here), IpAddr::V6(Ipv6Addr::LOCALHOST)].map(|address| {
        [Protocol::Tcp, Protocol::Udp].map(|protocol| Taken {
            address,
            port: place.port(),
            protocol,
        })
    });
    let ear = UdpSocket::bind(place).unwrap();
    ear.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mouth = UdpSocket::bind((here, 0)).unwrap();
    let mut live = TcpStream::connect(place).unwrap();
    let (mut accepted, _) = listener.accept().unwrap();
    machine.guard_ports(&[], closed.as_flattened()).unwrap();
    let kept = nft(&["list", "table", "inet", TABLE]).whole().unwrap().out;
    assert_eq!(kept.matches("reject").count(), 2, "{kept}");
    let refused = TcpStream::connect(place).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::ConnectionRefused);
    mouth.send_to(b"heard", place).unwrap();
    assert_eq!(ear.recv(&mut [0; 8]).unwrap(), 5);
    live.write_all(b"the live one goes on").unwrap();
    drop(live);
    let mut said = String::new();
    accepted.read_to_string(&mut said).unwrap();
    assert_eq!(said, "the live one goes on");

    for _ in 0..2 {
        machine.close_ports(&[], closed.as_flattened()).unwrap();
        drop(TcpStream::connect(place).unwrap());
    }
    machine.close_ports(closed.as_flattened(), &[]).unwrap();
    let elsewhere = Taken {
        port: 1024,
        ..closed[0][0]
    };
    machine.close_ports(&[], &[elsewhere]).unwrap();
    let kept = nft(&["list", "table", "inet", TABLE]).whole().unwrap().out;
    assert_eq!(kept.matches("reject").count(), 2, "{kept}");
    let refused = TcpStream::connect(place).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::ConnectionRefused);

    for gone in [
        ["flush", "chain", "inet", TABLE, "closed"],
        ["delete", "chain", "inet", TABLE, "closed"],
        ["delete", "set", "inet", TABLE, "closed_ip"],
        ["delete", "set", "inet", TABLE, "closed_ip6"],
    ] {
        assert!(nft(&gone).is_success(), "{gone:?}");
    }
    drop(TcpStream::connect(place).unwrap());
    machine.close_ports(closed.as_flattened(), &[]).unwrap();
    let refused = TcpStream::connect(place).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::ConnectionRefused);
    machine.close_ports(&[], closed.as_flattened()).unwrap();
    drop(TcpStream::connect(place).unwrap());

    machine.guard_ports(&[], &[]).unwrap();
    drop(TcpStream::connect(place).unwrap());
    assert!(nft(&["delete", "table", "inet", TABLE]).is_success());
}
