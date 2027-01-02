use std::collections::BTreeSet;
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel_guard_agent::{Machine, Seat, System};
use keel_guard_rules::loaded::{Phase, Table};
use keel_guard_rules::rules::{PortRange, Protocol};
use tempfile::TempDir;

const HEAD: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";
const SSHD: &str = "usr/sbin/sshd";
const SYSTEMCTL: &str = "usr/bin/systemctl";
const NFT: &str = "usr/sbin/nft";
const SETTINGS: &str =
    "echo port 22; echo 'listenaddress [::]:22'; echo 'listenaddress 0.0.0.0:2222'";
const QUIET: &str = r#"case "$*" in
  'is-active firewalld.service') echo inactive; exit 4 ;;
  'is-enabled firewalld.service') echo not-found; exit 4 ;;
  'show ssh.socket --property=ActiveState,Listen') echo 'Listen=[::]:2022 (Stream)'; echo ActiveState=inactive ;;
  *) exit 9 ;;
esac"#;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Tree {
    base: TempDir,
}

fn turn() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Tree {
    fn new() -> Self {
        let tree = Self {
            base: tempfile::tempdir().unwrap(),
        };
        for table in ["tcp", "tcp6", "udp", "udp6"] {
            tree.put(&format!("proc/net/{table}"), HEAD);
        }
        tree.put("proc/net/route", "Iface\tDestination\tGateway\n");
        tree.put("proc/sys/net/ipv4/ip_local_port_range", "32768\t60999\n");
        fs::create_dir_all(tree.at("sys/class/net")).unwrap();
        tree.program(SYSTEMCTL, QUIET);
        tree
    }

    fn at(&self, path: &str) -> std::path::PathBuf {
        self.base.path().join(path)
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn link(&self, path: &str, target: impl AsRef<std::path::Path>) {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(target, path).unwrap();
    }

    fn program(&self, path: &str, script: &str) {
        self.put(path, &format!("#!/bin/sh\n{script}\n"));
        fs::set_permissions(self.at(path), Permissions::from_mode(0o755)).unwrap();
    }

    fn sockets(&self, table: &str, lines: &[&str]) {
        let lines = lines.iter().map(|line| {
            let parts: Vec<&str> = line.split(' ').collect();
            let [local, peer, state, inode] = parts[..] else {
                panic!("{line}")
            };
            format!("   0: {local} {peer} {state} 00000000:00000000 00:00000000 00000000     0        0 {inode} 1\n")
        });
        self.put(
            &format!("proc/net/{table}"),
            &(HEAD.to_owned() + &lines.collect::<String>()),
        );
    }

    fn process(&self, pid: u32, parent: u32, user: u32, group: &str, exe: &str, inodes: &[u32]) {
        let name = exe.rsplit('/').next().unwrap();
        let status =
            format!("Name:\t{name}\nPPid:\t{parent}\nUid:\t{user}\t{user}\t{user}\t{user}\n");
        self.put(&format!("proc/{pid}/status"), &status);
        self.put(&format!("proc/{pid}/cgroup"), &format!("0::{group}\n"));
        self.put(&format!("proc/{pid}/environ"), "PATH=/usr/bin\0");
        self.link(&format!("proc/{pid}/exe"), exe);
        fs::create_dir_all(self.at(&format!("proc/{pid}/fd"))).unwrap();
        for inode in inodes {
            self.link(
                &format!("proc/{pid}/fd/{inode}"),
                format!("socket:[{inode}]"),
            );
        }
    }

    fn sshd(&self, pid: u32, user: u32, inode: u32) {
        let exe = self.at(SSHD);
        self.process(
            pid,
            1,
            user,
            "/system.slice/ssh.service",
            exe.to_str().unwrap(),
            &[inode],
        );
    }

    fn terminal(&self, pid: u32, number: i32) {
        self.put(
            &format!("proc/{pid}/stat"),
            &format!("{pid} (a) b) S 1 1 1 {number} 1 0 0\n"),
        );
    }

    fn machine(&self) -> Machine {
        Machine::under(self.base.path())
    }
}

fn numbers(ports: &BTreeSet<std::num::NonZeroU16>) -> Vec<u16> {
    ports.iter().map(|port| port.get()).collect()
}

#[test]
fn listeners_connections_and_their_owners_are_read_from_proc() {
    let _turn = turn();
    let tree = Tree::new();
    tree.program(SSHD, SETTINGS);
    tree.sockets(
        "tcp",
        &[
            "00000000:0016 00000000:0000 0A 100",
            "00000000:05DC 00000000:0000 0A 101",
            "00000000:1F90 00000000:0000 0A 103",
            "0100007F:1F91 00000000:0000 0A 104",
            "00000000:1538 00000000:0000 0A 105",
            "00000000:270F 00000000:0000 0A 106",
            "00000000:07E6 00000000:0000 0A 107",
            "010200C0:05DC 0A6433C6:C350 01 108",
            "010200C0:05DC 0B6433C6:C351 06 0",
        ],
    );
    tree.sockets(
        "tcp6",
        &[
            "00000000000000000000000000000000:05DD 00000000000000000000000000000000:0000 0A 102",
            "0000000000000000FFFF0000010200C0:0016 0000000000000000FFFF0000146433C6:9C40 01 109",
        ],
    );
    tree.sockets(
        "udp",
        &[
            "00000000:9C40 00000000:0000 07 110",
            "00000000:CA6C 00000000:0000 07 111",
            "0100007F:0035 00000000:0000 07 112",
        ],
    );
    let config = "listen: 0.0.0.0:1500\nlog: { level: info }\ncluster: { listen: '[::]:1501' }\n";
    tree.put("etc/keel/config.yaml", config);
    tree.sshd(10, 0, 100);
    tree.process(
        20,
        1,
        990,
        "/system.slice/keel.service",
        "/opt/keel/bin/keel",
        &[101, 102, 108],
    );
    tree.process(
        30,
        1,
        0,
        "/system.slice/docker.service",
        "/usr/sbin/docker-proxy",
        &[103, 104],
    );
    tree.process(
        40,
        1,
        1000,
        "/user.slice",
        "/home/person/docker-proxy",
        &[105, 110],
    );
    let fake = "/user.slice/user-1000.slice/user@1000.service/app.slice/keel.service";
    tree.process(50, 1, 1000, fake, "/opt/keel/bin/keel", &[106]);
    tree.sshd(60, 1000, 107);
    tree.put("proc/20/fd/3", "not a link");

    let facts = tree.machine().facts().unwrap();
    assert!(facts.ssh.is_installed && facts.ssh.is_running);
    assert_eq!(numbers(&facts.ssh.ports), [22, 2222]);
    assert_eq!(numbers(&facts.panel), [1500]);
    assert_eq!(numbers(&facts.nodes), [1501]);
    let connections: Vec<_> = facts
        .connections
        .iter()
        .map(|one| (one.port, one.peer.to_string()))
        .collect();
    let peers = [(1500, "198.51.100.10:50000"), (22, "198.51.100.20:40000")];
    assert_eq!(
        connections,
        peers.map(|(port, peer)| (port, peer.to_owned()))
    );
    let of_containers: Vec<_> = facts
        .listeners
        .iter()
        .filter(|one| one.is_container)
        .map(|one| (one.port.get(), one.address.is_loopback()))
        .collect();
    assert_eq!(of_containers, [(8080, false), (8081, true)]);
    let datagrams: Vec<_> = facts
        .listeners
        .iter()
        .filter(|one| one.protocol == Protocol::Udp)
        .map(|one| (one.port.get(), one.is_own_request))
        .collect();
    assert_eq!(datagrams, [(40000, true), (51820, false), (53, false)]);
    let first = &facts.listeners[0];
    assert_eq!(first.program.as_deref(), Some("sshd"));
    assert_eq!(first.unit.as_deref(), Some("ssh.service"));
    assert!(
        facts
            .interfaces
            .iter()
            .any(|one| one.network.addr().is_loopback())
    );

    tree.put("etc/keel/config.yaml", "cluster: { listen: nowhere }\n");
    assert!(tree.machine().facts().is_err());
    fs::remove_file(tree.at("etc/keel/config.yaml")).unwrap();
    assert!(tree.machine().facts().is_err());
}

#[test]
fn the_port_for_other_servers_held_by_another_program_is_not_the_one_of_the_panel() {
    let _turn = turn();
    let tree = Tree::new();
    tree.put("etc/keel/config.yaml", "listen: 0.0.0.0:1500\n");
    tree.sockets(
        "tcp",
        &[
            "00000000:05DC 00000000:0000 0A 101",
            "00000000:05DD 00000000:0000 0A 102",
        ],
    );
    let keel = "/opt/keel/bin/keel";
    tree.process(20, 1, 990, "/system.slice/keel.service", keel, &[101]);
    tree.process(30, 1, 1000, "/user.slice", keel, &[102]);

    let facts = tree.machine().facts().unwrap();
    assert_eq!(numbers(&facts.panel), [1500]);
    assert!(facts.nodes.is_empty());
}

#[test]
fn a_program_is_named_by_what_it_is_and_not_by_the_file_alone() {
    let _turn = turn();
    let tree = Tree::new();
    tree.put("etc/keel/config.yaml", "listen: 0.0.0.0:1500\n");
    let faked = "/user.slice/user-1000.slice/user@1000.service/app.slice/postfix.service";
    let programs = [
        (
            "master",
            "/system.slice/system-postfix.slice/postfix@-.service",
            "/usr/lib/postfix/sbin/master",
            "postfix",
        ),
        (
            "master",
            "/system.slice/postfix.service",
            "/usr/lib/postfix/sbin/master",
            "postfix",
        ),
        (
            "postfix_exporte",
            "/system.slice/postfix_exporter.service",
            "/usr/bin/postfix_exporter",
            "postfix_exporter",
        ),
        ("master", faked, "/home/person/master", "master"),
        (
            "current",
            "/system.slice/keel.service",
            "/opt/keel/versions/1.2.0/keel",
            "keel",
        ),
        (
            "current",
            "/system.slice/keel.service",
            "/opt/keel/versions/1.1.0/keel (deleted)",
            "keel",
        ),
        (
            "current",
            "/system.slice/shop.service",
            "/srv/shop/keel",
            "current",
        ),
        (
            "systemd-network",
            "/system.slice/systemd-networkd.service",
            "/usr/lib/systemd/systemd-networkd",
            "systemd-networkd",
        ),
        (
            "systemd-resolve",
            "/system.slice/systemd-resolved.service",
            "/usr/lib/systemd/systemd-resolved (deleted)",
            "systemd-resolved",
        ),
        (
            "redis-server",
            "/system.slice/redis-server.service",
            "/usr/bin/redis-check-rdb",
            "redis-server",
        ),
        (
            "gunicorn: maste",
            "/system.slice/shop.service",
            "/usr/bin/python3.13",
            "gunicorn: maste",
        ),
    ];
    let lines: Vec<String> = (100..)
        .zip(&programs)
        .map(|(inode, _)| format!("00000000:{:04X} 00000000:0000 0A {inode}", 8000 + inode))
        .collect();
    tree.sockets("tcp", &Vec::from_iter(lines.iter().map(String::as_str)));
    for (number, (name, group, exe, _)) in (100..).zip(&programs) {
        tree.process(number, 1, 990, group, exe, &[number]);
        let status = format!("Name:\t{name}\nPPid:\t1\nUid:\t990\t990\t990\t990\n");
        tree.put(&format!("proc/{number}/status"), &status);
    }

    let listeners = tree.machine().facts().unwrap().listeners;
    let named: Vec<_> = listeners
        .iter()
        .map(|one| one.program.as_deref().unwrap())
        .collect();
    assert_eq!(named, programs.map(|(.., expected)| expected));
}

#[test]
fn what_is_broken_in_proc_is_an_error_and_a_process_that_ended_is_not() {
    let _turn = turn();
    let tree = Tree::new();
    fs::create_dir_all(tree.at("proc/77")).unwrap();
    assert!(tree.machine().facts().is_ok());
    tree.put("proc/77/status", "Name:\tx\n");
    tree.put("proc/77/cgroup", "0::/\n");
    assert!(tree.machine().facts().is_err());
    fs::remove_dir_all(tree.at("proc/77")).unwrap();

    tree.process(78, 1, 1000, "/user.slice", "/usr/bin/x", &[]);
    fs::write(
        tree.at("proc/78/status"),
        b"Name:\t\xd0\nPPid:\t1\nUid:\t1000\t1000\n",
    )
    .unwrap();
    fs::write(tree.at("proc/78/cgroup"), b"0::/\xd0\n").unwrap();
    assert!(tree.machine().facts().is_ok(), "a name is any bytes");

    tree.put("proc/78/fd/3", "not a link, as a name that is too long");
    fs::remove_file(tree.at("proc/78/cgroup")).unwrap();
    fs::create_dir(tree.at("proc/78/cgroup")).unwrap();
    tree.sockets("tcp", &["00000000:1F90 00000000:0000 0A 200"]);
    tree.link("proc/78/fd/4", "socket:[200]");
    let listeners = tree.machine().facts().unwrap().listeners;
    assert!(listeners[0].program.is_some() && listeners[0].unit.is_none());

    let closed = tree.at("closed");
    fs::create_dir(&closed).unwrap();
    fs::set_permissions(&closed, Permissions::from_mode(0o000)).unwrap();
    let exe = closed.join("program");
    if fs::metadata(&exe).is_err_and(|error| error.kind() == ErrorKind::PermissionDenied) {
        tree.process(79, 1, 1000, "/user.slice", exe.to_str().unwrap(), &[]);
        assert!(
            tree.machine().facts().is_ok(),
            "a disk of a person hides it"
        );
        fs::remove_dir_all(tree.at("proc/79")).unwrap();
        tree.process(79, 1, 0, "/system.slice", exe.to_str().unwrap(), &[]);
        assert!(tree.machine().facts().is_err());
        fs::remove_dir_all(tree.at("proc/79")).unwrap();
    }
    for (table, text) in [
        ("udp6", "head\nnonsense\n"),
        ("tcp", "head\n 0: 00:1 00:1 0A\n"),
    ] {
        tree.put(&format!("proc/net/{table}"), text);
        assert!(tree.machine().facts().is_err(), "{table}");
        tree.put(&format!("proc/net/{table}"), HEAD);
    }
    fs::remove_file(tree.at("proc/net/tcp6")).unwrap();
    assert!(tree.machine().facts().is_ok());
    fs::remove_file(tree.at("proc/net/tcp")).unwrap();
    assert!(tree.machine().facts().is_err());
}

#[test]
fn a_port_of_ssh_comes_from_the_process_the_socket_unit_and_the_settings() {
    let _turn = turn();
    let ssh = |tree: &Tree| {
        let ssh = tree.machine().facts().unwrap().ssh;
        (ssh.is_installed, ssh.is_running, numbers(&ssh.ports))
    };
    let tree = Tree::new();
    assert_eq!(ssh(&tree), (false, false, vec![]));
    tree.program(
        SSHD,
        "echo 'Missing privilege separation directory' >&2; exit 255",
    );
    assert_eq!(ssh(&tree), (true, false, vec![]));
    let active = QUIET.replace("ActiveState=inactive", "ActiveState=active");
    tree.program(SYSTEMCTL, &active);
    assert_eq!(ssh(&tree), (true, true, vec![2022]));
    tree.program(SYSTEMCTL, "exit 1");
    assert!(tree.machine().facts().is_err());

    tree.program(SYSTEMCTL, QUIET);
    tree.sockets("tcp", &["00000000:0016 00000000:0000 0A 100"]);
    let replaced = "/usr/sbin/sshd (deleted)";
    tree.process(10, 1, 0, "/system.slice/ssh.service", replaced, &[100]);
    assert_eq!(ssh(&tree), (true, true, vec![22]));
    tree.put("proc/10/cgroup", "0::/machine.slice/container.scope\n");
    assert_eq!(ssh(&tree), (true, false, vec![]));
    tree.program(SSHD, "echo port 2200");
    assert_eq!(ssh(&tree), (true, false, vec![2200]));
}

#[test]
fn dropbear_is_ssh_too() {
    let _turn = turn();
    let tree = Tree::new();
    let ssh = || tree.machine().facts().unwrap().ssh;
    tree.put("usr/sbin/dropbear", "");
    assert!(ssh().is_installed && !ssh().is_running && ssh().ports.is_empty());
    let exe = tree.at("usr/sbin/dropbear");
    let group = "/system.slice/dropbear.service";
    tree.process(10, 1, 0, group, exe.to_str().unwrap(), &[100]);
    assert!(ssh().is_running && ssh().is_unheard);
    tree.sockets("tcp", &["00000000:08AE 00000000:0000 0A 100"]);
    assert!(ssh().is_running && !ssh().is_unheard);
    assert_eq!(numbers(&ssh().ports), [2222]);
    tree.put(
        "proc/10/status",
        "Name:\tdropbear\nPPid:\t1\nUid:\t1000\t1000\n",
    );
    assert!(!ssh().is_running && ssh().ports.is_empty());
}

#[test]
fn a_route_says_whether_a_card_or_a_tunnel_leads_there() {
    let _turn = turn();
    let tree = Tree::new();
    let make = |path: &str| fs::create_dir_all(tree.at(&format!("sys/class/net/{path}"))).unwrap();
    for path in [
        "eth0/device",
        "wg0",
        "br0/lower_eth0",
        "vxlan0/lower_eth0",
        "br1/lower_vxlan0",
    ] {
        make(path);
    }
    tree.put(
        "sys/class/net/vxlan0/uevent",
        "DEVTYPE=vxlan\nINTERFACE=vxlan0\n",
    );
    let line = |name: &str, address: &str, flags: &str, mask: &str| {
        format!("{name}\t{address}\t00000000\t{flags}\t0\t0\t0\t{mask}\t0\t0\t0\n")
    };
    let table = [
        "Iface\tDestination\n".to_owned(),
        line("eth0", "00000000", "0003", "00000000"),
        line("wg0", "006433C6", "0001", "00FFFFFF"),
        line("br0", "000200C0", "0001", "00FFFFFF"),
        line("br1", "007100CB", "0001", "00FFFFFF"),
        line("*", "007100CB", "0201", "00FFFFFF"),
        line("gone0", "010200C0", "0005", "FFFFFFFF"),
    ];
    tree.put("proc/net/route", &table.concat());
    let zeros = "0".repeat(32);
    let counts = "00000400 00000001 00000000";
    let net = "20010db8000100000000000000000000";
    let table = [
        format!("{net} 30 {zeros} 00 {zeros} {counts} 00000001      wg0\n"),
        format!("{zeros} 00 {zeros} 00 {zeros} {counts} 00000003     eth0\n"),
        format!("{zeros} 00 {zeros} 00 {zeros} ffffffff 00000001 00000000 00200200       lo\n"),
    ];
    tree.put("proc/net/ipv6_route", &table.concat());
    let routes = tree.machine().facts().unwrap().routes;
    let routes: Vec<_> = routes
        .iter()
        .map(|route| (route.network.to_string(), route.is_card))
        .collect();
    let expected = [
        ("0.0.0.0/0", true),
        ("198.51.100.0/24", false),
        ("192.0.2.0/24", true),
        ("203.0.113.0/24", false),
        ("192.0.2.1/32", false),
        ("2001:db8:1::/48", false),
        ("::/0", true),
    ];
    assert_eq!(
        routes,
        expected.map(|(network, is_card)| (network.to_owned(), is_card))
    );
    tree.put("proc/net/route", "head\neth0 nonsense\n");
    assert!(tree.machine().facts().is_err());
}

#[test]
fn a_bridge_leads_outside_through_a_card_a_bond_or_the_default_route() {
    let _turn = turn();
    let tree = Tree::new();
    let port = |bridge: &str, port: &str| {
        fs::create_dir_all(tree.at(&format!("sys/class/net/{bridge}/bridge"))).unwrap();
        fs::create_dir_all(tree.at(&format!("sys/class/net/{bridge}/brif/{port}"))).unwrap();
        fs::create_dir_all(tree.at(&format!("sys/class/net/{port}"))).unwrap();
    };
    for (bridge, holds) in [
        ("inner", "veth1"),
        ("carded", "eth0"),
        ("bonded", "bond0"),
        ("tagged", "bond0.7"),
        ("routed4", "veth2"),
        ("routed6", "veth3"),
    ] {
        port(bridge, holds);
    }
    fs::create_dir_all(tree.at("sys/class/net/eth0/device")).unwrap();
    fs::create_dir_all(tree.at("sys/class/net/bond0/bonding")).unwrap();
    fs::create_dir_all(tree.at("sys/class/net/bond0.7/lower_bond0")).unwrap();
    let routes = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
                  routed4\t00000000\t0202000A\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
                  inner\t0002000A\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n";
    tree.put("proc/net/route", routes);
    let zeros = "0".repeat(32);
    let via = "fe800000000000000000000000000002";
    let rest = "00000064 00000003 00000000 00400003";
    let routes = format!("{zeros} 00 {zeros} 00 {via} {rest}  routed6\n");
    tree.put("proc/net/ipv6_route", &routes);
    let bridges = tree.machine().facts().unwrap().bridges;
    assert_eq!(Vec::from_iter(bridges.inner), ["inner"]);
    let outside = ["bonded", "carded", "routed4", "routed6", "tagged"];
    assert_eq!(Vec::from_iter(bridges.uplinks), outside);
}

#[test]
fn ftp_needs_the_helper_only_without_a_passive_range() {
    let _turn = turn();
    let tree = Tree::new();
    let range = PortRange::new(40000, 40100).ok();
    for (settings, passive, helper, is_encrypted) in [
        ("listen=YES\n", None, true, false),
        ("pasv_enable=NO\n", None, false, false),
        ("ssl_enable=YES\n#pasv_min_port=1\n", None, true, true),
        (
            "pasv_min_port=40000\npasv_max_port=40100\n",
            range,
            false,
            false,
        ),
        ("pasv_min_port=40000\n", None, true, false),
        (
            "pasv_min_port=40100\npasv_max_port=40000\n",
            None,
            true,
            false,
        ),
    ] {
        tree.put("etc/vsftpd.conf", settings);
        let facts = tree.machine().facts().unwrap();
        assert_eq!(
            (facts.ftp.passive, facts.ftp.helper),
            (passive, helper),
            "{settings}"
        );
        assert_eq!(facts.is_ftp_encrypted, is_encrypted, "{settings}");
    }
}

#[test]
fn another_firewall_is_seen_by_its_settings_and_its_unit() {
    let _turn = turn();
    let tree = Tree::new();
    let signs = || {
        let signs = tree.machine().signs().unwrap();
        (signs.ufw, signs.firewalld, signs.old_tables)
    };
    assert_eq!(signs(), (false, false, false));
    tree.put("etc/ufw/ufw.conf", "# ENABLED=yes\nENABLED=no\n");
    tree.put("proc/net/ip_tables_names", "nat\n");
    assert_eq!(signs(), (false, false, false));
    tree.put("etc/ufw/ufw.conf", "ENABLED=yes\n");
    assert_eq!(signs(), (true, false, false));
    tree.put("etc/ufw/ufw.conf", "ENABLED=no\n");
    tree.put("proc/net/ip6_tables_names", "nat\nfilter\n");
    assert_eq!(signs(), (false, false, true));
    fs::remove_file(tree.at("proc/net/ip6_tables_names")).unwrap();
    for (from, to) in [
        ("echo inactive", "echo active"),
        ("echo not-found", "echo enabled"),
    ] {
        tree.program(SYSTEMCTL, &QUIET.replace(from, to));
        assert_eq!(signs(), (false, true, false), "{to}");
    }
    for (from, to) in [("echo inactive", "echo unheard"), ("echo not-found", ":")] {
        tree.program(SYSTEMCTL, &QUIET.replace(from, to));
        assert!(tree.machine().signs().is_err(), "{to}");
    }
}

#[test]
fn nft_is_asked_and_only_its_word_about_our_table_means_there_is_none() {
    let _turn = turn();
    let tree = Tree::new();
    let table = || tree.machine().table();
    assert!(table().is_err(), "nft is not installed");
    let absent = "echo 'Error: No such file or directory\nlist table inet keel_guard' >&2; exit 1";
    tree.program(NFT, absent);
    assert_eq!(table().unwrap(), Table::Absent);
    for broken in [
        "echo 'Error: No such file or directory' >&2; exit 1",
        "echo 'Error: Could not process rule: keel_guard' >&2; exit 1",
        "echo half of an ans",
    ] {
        tree.program(NFT, broken);
        assert!(table().is_err(), "{broken}");
    }
    let kept = include_str!("../../guard-rules/tests/fixtures/kept.json");
    tree.put("kept.json", kept);
    tree.program(
        NFT,
        &format!("exec cat '{}'", tree.at("kept.json").display()),
    );
    let loaded = table().unwrap();
    assert!(matches!(
        loaded,
        Table::Loaded {
            phase: Phase::Confirmed,
            ..
        }
    ));

    tree.program(NFT, "echo \"$*\" >>\"$0.asked\"; cat >>\"$0.given\"");
    tree.machine().check("one;").unwrap();
    tree.machine().load("two;").unwrap();
    let read = |name: &str| fs::read_to_string(tree.at(NFT).with_extension(name)).unwrap();
    assert_eq!(read("asked"), "-c -f -\n-f -\n");
    assert_eq!(read("given"), "one;two;");
    tree.program(
        NFT,
        "cat >/dev/null; echo 'Error: syntax error' >&2; exit 1",
    );
    let refused = tree.machine().load("three;").unwrap_err();
    assert!(refused.contains("syntax error"), "{refused}");
}

#[test]
fn a_system_that_does_not_name_itself_is_not_known() {
    let _turn = turn();
    let tree = Tree::new();
    assert!(tree.machine().release().is_err());
    let debian = "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nVERSION_ID=\"13\"\nID=debian\n";
    tree.put("usr/lib/os-release", debian);
    let release = tree.machine().release().unwrap();
    assert!(release.is_proven());
    assert_eq!(release.name, "Debian GNU/Linux 13 (trixie)");
    tree.put(
        "etc/os-release",
        "ID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"13\"\n",
    );
    assert!(!tree.machine().release().unwrap().is_proven());
}

const CONSOLE: i32 = (1 << 8) | 3;
const WINDOW: i32 = (136 << 8) | 5;
const LOGINCTL: &str = "usr/bin/loginctl";
const LOCAL: &str = "'TTY=tty1' 'Remote=no'";

fn logged_in(properties: &str) -> Tree {
    let tree = Tree::new();
    let session = "/user.slice/user-0.slice/session-3.scope";
    tree.process(103, 102, 0, session, "/opt/keel/bin/keel", &[]);
    tree.process(102, 101, 0, session, "/usr/bin/bash", &[]);
    tree.process(101, 1, 0, session, "/usr/bin/login", &[]);
    tree.terminal(101, 0);
    for pid in [102, 103] {
        tree.terminal(pid, CONSOLE);
    }
    tree.link("dev/tty1", "/dev/null");
    tree.program(
        LOGINCTL,
        &format!(
            r#"echo "$*" >"$0.asked"
for property in {properties}; do
  for asked; do
    if [ "$asked" = "--property=${{property%%=*}}" ]; then echo "$property"; fi
  done
done"#
        ),
    );
    tree
}

#[test]
fn a_seat_is_a_connection_of_ssh_or_the_console_itself() {
    let _turn = turn();
    let seat = |tree: &Tree| tree.machine().seat(103);
    let console = Seat::Console {
        terminal: "tty1".to_owned(),
    };
    let tree = logged_in(LOCAL);
    assert_eq!(seat(&tree).unwrap(), console);
    assert_eq!(
        fs::read_to_string(tree.at(LOGINCTL).with_extension("asked")).unwrap(),
        "show-session 3 --property=Remote --property=TTY\n"
    );

    let connection = |text: &str| format!("LANG=C\0SSH_CONNECTION={text}\0TERM=x\0");
    tree.put(
        "proc/102/environ",
        &connection("198.51.100.7 40000 192.0.2.1 22"),
    );
    let by_ssh = Seat::Ssh {
        peer: "198.51.100.7:40000".parse().unwrap(),
        port: 22,
    };
    assert_eq!(seat(&tree).unwrap(), by_ssh);
    tree.put(
        "proc/102/environ",
        &connection("fe80::7%eth0 40000 fe80::1%eth0 22"),
    );
    assert!(matches!(seat(&tree).unwrap(), Seat::Ssh { peer, .. } if peer.is_ipv6()));
    tree.put("proc/102/environ", &connection("somewhere"));
    assert!(seat(&tree).is_err());

    for properties in [
        "'TTY=tty1' 'Remote=yes'",
        "'TTY=tty1' 'Remote='",
        "'TTY=tty1' 'Remote=No'",
        "'TTY=tty1'",
        "'TTY=pts/5' 'Remote=no'",
        "'TTY=' 'Remote=no'",
        "'Remote=no'",
        "",
    ] {
        assert!(seat(&logged_in(properties)).is_err(), "{properties}");
    }
    let failing = logged_in(LOCAL);
    failing.program(LOGINCTL, "echo TTY=tty1; echo Remote=no; exit 1");
    assert!(seat(&failing).is_err());
    let gone = logged_in(LOCAL);
    fs::remove_dir_all(gone.at("proc/101")).unwrap();
    assert!(seat(&gone).is_err());
    let service = logged_in(LOCAL);
    service.put("proc/103/cgroup", "0::/system.slice/cron.service\n");
    assert!(seat(&service).is_err());
}

#[test]
fn a_window_of_a_multiplexer_is_no_console_and_the_one_of_sudo_is() {
    let _turn = turn();
    for (between, users, is_console) in [
        ("/usr/bin/tmux", "0 0 0 0", false),
        ("/usr/bin/sudo", "0 0 0 0", true),
        ("/usr/bin/sudo", "1000 0 0 0", true),
        ("/usr/bin/sudo", "1000 1000 1000 1000", false),
        ("/usr/bin/sudo", "0 1000 0 1000", false),
        ("/home/person/sudo", "1000 0 0 0", false),
        ("/usr/bin/su", "1000 0 0 0", false),
    ] {
        let tree = logged_in(LOCAL);
        tree.terminal(103, WINDOW);
        fs::remove_dir_all(tree.at("proc/102")).unwrap();
        let session = "/user.slice/user-0.slice/session-3.scope";
        tree.process(102, 101, 0, session, between, &[]);
        tree.put(
            "proc/102/status",
            &format!("Name:\tbetween\nPPid:\t101\nUid:\t{users}\n"),
        );
        tree.terminal(102, CONSOLE);
        assert_eq!(
            tree.machine().seat(103).is_ok(),
            is_console,
            "{between} {users}"
        );
    }
}
