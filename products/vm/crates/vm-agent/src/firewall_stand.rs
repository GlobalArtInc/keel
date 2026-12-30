use std::env;
use std::fs;
use std::net::{IpAddr, UdpSocket};
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;
use nix::errno::Errno;
use nix::sched::{CloneFlags, CpuSet, sched_setaffinity, unshare};
use nix::sys::socket::{MsgFlags, recv, send};
use nix::unistd::{Pid, gettid};

use crate::bridges::LinuxBridges;
use crate::firewall::tests::rules;
use crate::firewall::{MachineRules, interface_name};
use crate::mac::Mac;
use crate::neighbours::{Answer, Question};
use crate::nft::{LOADING, Nft};
use crate::ops::net::{Bridges, Firewall, Neighbours};
use crate::packets::PacketSockets;
use crate::packets::linux::listening;
use crate::pairs::PREFIX;

const FRAMES: &str = include_str!("firewall_stand.frames");
const NODE: &str = "needs Linux, root, nft and iproute2; makes network namespaces of its own";
const FIRST: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
const SECOND: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA2";
const THIRD: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA3";
const GUEST: [&str; 2] = ["guest", "own4"];
const NEIGHBOUR: [&str; 2] = ["other", "other4"];
const ONLY_V4: [&str; 2] = ["bare", "bare4"];
const OUTSIDE: [&str; 2] = ["far", "far4"];
const PEER: [&str; 2] = ["525400aa0008", "c0000262"];
const FREE: [&str; 2] = ["192.0.2.10", "2001:db8::10"];
const TAKEN: [&str; 2] = ["192.0.2.20", "2001:db8::20"];
const MANY: u16 = 1000;
const ASKS_UNTIL_KILLED: &str = "KEEL_STAND_ASKS";
const PATIENCE: Duration = Duration::from_secs(10);

static MARKS: AtomicU16 = AtomicU16::new(0);

struct Port {
    socket: OwnedFd,
    names: [&'static str; 2],
}

fn tool(line: &str) -> String {
    let mut words = line.split(' ');
    let ended = Command::new(words.next().unwrap()).args(words).output();
    let ended = ended.unwrap_or_else(|error| panic!("{line}: {error}; {NODE}"));
    let complaint = String::from_utf8_lossy(&ended.stderr);
    assert!(ended.status.success(), "{line}: {complaint}");
    String::from_utf8(ended.stdout).unwrap()
}

fn on_a_node(work: fn()) {
    let node = thread::spawn(move || {
        let mut one = CpuSet::new();
        one.set(0).unwrap();
        sched_setaffinity(Pid::from_raw(0), &one).unwrap();
        unshare(CloneFlags::CLONE_NEWNET | CloneFlags::CLONE_NEWNS).expect(NODE);
        tool("mount --make-rprivate /");
        tool("mount -t sysfs sysfs /sys");
        tool("ip link add name br0 type bridge vlan_filtering 1 mcast_snooping 0");
        tool("ip link set dev br0 up");
        work();
    });
    node.join().unwrap();
}

fn attach(name: &str, names: [&'static str; 2], vlan: u16, addresses: [&str; 2]) -> Port {
    let (born, birth) = mpsc::channel();
    let (linked, link) = mpsc::channel::<()>();
    let mac = Mac::new(frame(names[0]).try_into().unwrap());
    let addresses = addresses.map(str::to_owned);
    let guest = thread::spawn(move || {
        unshare(CloneFlags::CLONE_NEWNET).unwrap();
        born.send(gettid()).unwrap();
        link.recv().unwrap();
        tool(&format!("ip link set dev eth0 address {mac} up"));
        for address in addresses.iter().filter(|address| !address.is_empty()) {
            let (length, flag) = if address.contains(':') {
                (64, " nodad")
            } else {
                (24, "")
            };
            tool(&format!("ip address add {address}/{length} dev eth0{flag}"));
        }
        listening("eth0").unwrap()
    });
    let guest_thread = birth.recv().unwrap();
    tool(&format!(
        "ip link add name {name} mtu 9000 type veth peer name eth0 mtu 9000 netns {guest_thread}"
    ));
    tool(&format!("ip link set dev {name} master br0"));
    tool(&format!("bridge vlan del dev {name} vid 1"));
    tool(&format!(
        "bridge vlan add dev {name} vid {vlan} pvid untagged"
    ));
    linked.send(()).unwrap();
    let socket = guest.join().unwrap();
    tool(&format!("ip link set dev {name} up"));
    Port { socket, names }
}

fn tap(machine: &str) -> String {
    interface_name(machine.parse::<Id>().unwrap().into(), 0)
}

fn put_up(rules: &MachineRules) {
    let nobody_else = || Ok(Vec::new());
    Nft::default().apply(rules, &nobody_else).unwrap();
}

fn both() -> [MachineRules; 2] {
    let second = |spec: &mut Value| {
        spec["interfaces"][0]["mac"] = json!("52:54:00:aa:00:02");
        spec["interfaces"][0]["addresses"] = json!(TAKEN);
    };
    [rules(FIRST, 1, |_| {}), rules(SECOND, 1, second)]
}

fn with_v4_alone() -> MachineRules {
    rules(THIRD, 1, |spec| {
        spec["interfaces"][0]["mac"] = json!("52:54:00:aa:00:03");
        spec["interfaces"][0]["addresses"] = json!(["192.0.2.30"]);
    })
}

fn one_of_many(place: u16) -> MachineRules {
    let [high, low] = place.to_be_bytes();
    rules(&format!("01ARZ3NDEKTSV4RRFFQ69G{place:04}"), 1, |spec| {
        let card = &mut spec["interfaces"][0];
        card["mac"] = json!(format!("52:54:00:{high:02x}:{low:02x}:01"));
        card["addresses"] = json!([format!("10.0.{high}.{low}"), format!("2001:db8::{place:x}")]);
    })
}

fn cases() -> impl Iterator<Item = [&'static str; 3]> {
    FRAMES.lines().map(|line| {
        let fields: Vec<&str> = line.split('|').map(str::trim).collect();
        fields.try_into().unwrap()
    })
}

fn of_the_table(what: &str) -> &'static str {
    cases().find(|[_, known, _]| *known == what).unwrap()[2]
}

fn frame(text: &str) -> Vec<u8> {
    let digits = text.split_whitespace().map(|word| {
        let mut words = cases().filter(|[kind, ..]| *kind == "word");
        words
            .find(|[_, known, _]| *known == word)
            .map_or(word, |[.., digits]| digits)
    });
    let digits: String = digits.collect();
    let bytes = (0..digits.len()).step_by(2);
    bytes
        .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).unwrap())
        .collect()
}

fn eventually(what: &str, holds: impl Fn() -> bool) {
    let begun = Instant::now();
    while !holds() {
        assert!(begun.elapsed() < PATIENCE, "{what}");
        thread::sleep(Duration::from_millis(1));
    }
}

impl Port {
    fn say(&self, frame: &[u8]) {
        send(self.socket.as_raw_fd(), frame, MsgFlags::empty()).unwrap();
    }

    fn next(&self) -> Option<Vec<u8>> {
        let mut frame = [0; 2048];
        match recv(self.socket.as_raw_fd(), &mut frame, MsgFlags::MSG_DONTWAIT) {
            Ok(read) => Some(frame[..read].to_vec()),
            Err(Errno::EAGAIN) => None,
            Err(errno) => panic!("{errno}"),
        }
    }

    fn mark(&self) -> Vec<u8> {
        let ([mac, address], number) = (self.names, MARKS.fetch_add(1, Ordering::Relaxed));
        frame(&format!(
            "all {mac} 0806 000108000604 0001 {mac} {address} 000000000000 c612{number:04x}"
        ))
    }

    fn meets(&self, other: &Port) {
        eventually("the ports of the bridge do not reach each other", || {
            let mark = self.mark();
            self.say(&mark);
            thread::sleep(Duration::from_millis(5));
            std::iter::from_fn(|| other.next()).any(|heard| heard == mark)
        });
    }

    fn gets(&self, from: &Port, frames: &str) -> bool {
        let (said, seen) = frames.split_once(" > ").unwrap_or((frames, frames));
        from.say(&frame(said));
        self.hears_until_a_mark_of(from).contains(&frame(seen))
    }

    fn hears_until_a_mark_of(&self, allowed: &Port) -> Vec<Vec<u8>> {
        let mark = allowed.mark();
        allowed.say(&mark);
        let (begun, mut heard) = (Instant::now(), Vec::new());
        while begun.elapsed() < PATIENCE {
            match self.next() {
                Some(frame) if frame == mark => return heard,
                Some(frame) => heard.push(frame),
                None => thread::sleep(Duration::from_millis(1)),
            }
        }
        panic!("a frame that is allowed did not come through");
    }
}

#[test]
#[ignore = "needs Linux, root, nft and iproute2; makes network namespaces of its own"]
fn a_guest_speaks_as_itself_alone_and_hears_what_is_for_it() {
    on_a_node(|| {
        LinuxBridges::new("/").close("br0").unwrap();
        for machine in both().iter().chain([&with_v4_alone()]) {
            put_up(machine);
        }
        let guest = attach(&tap(FIRST), GUEST, 120, [""; 2]);
        let neighbour = attach(&tap(SECOND), NEIGHBOUR, 120, [""; 2]);
        let only_v4 = attach(&tap(THIRD), ONLY_V4, 120, [""; 2]);
        let outside = attach("uplink", OUTSIDE, 120, [""; 2]);
        let peer = attach("peer", PEER, 120, [""; 2]);
        for port in [&guest, &neighbour, &only_v4, &peer] {
            port.meets(&outside);
        }
        guest.meets(&neighbour);
        for [verdict, what, frames] in cases() {
            let gets = |from: &Port, to: &Port| to.gets(from, frames);
            match verdict {
                "word" | "strange" | "honest" | "halves" => {}
                "passes" => assert!(gets(&guest, &outside), "{what} is held back"),
                "never" => {
                    assert!(gets(&peer, &outside), "{what} is lost without the rules");
                    assert!(!gets(&guest, &outside), "{what} passes");
                    neighbour.hears_until_a_mark_of(&peer);
                    assert!(!gets(&guest, &neighbour), "{what} reaches the neighbour");
                }
                "reaches" => assert!(gets(&outside, &guest), "{what} is kept from the guest"),
                "misses" => {
                    assert!(gets(&outside, &peer), "{what} is lost without the rules");
                    assert!(!gets(&outside, &guest), "{what} reaches the guest");
                }
                "refused" => assert!(!gets(&outside, &guest), "{what} reaches the guest"),
                "hears4" => assert!(gets(&outside, &only_v4), "{what} is kept from the guest"),
                "deaf4" => assert!(!gets(&outside, &only_v4), "{what} reaches a guest of IPv4"),
                _ => panic!("{verdict}"),
            }
        }
        neighbour.meets(&outside);

        tool("ip link set dev br0 type bridge vlan_filtering 0");
        let rests = [
            "the rest of TCP that looks like mail",
            "the rest of TCP over IPv6 with a label that looks like mail",
        ];
        let rests = rests.map(|what| frame(of_the_table(what)));
        for said in [guest.mark()].into_iter().chain(rests) {
            guest.say(&said);
            assert!(!outside.hears_until_a_mark_of(&peer).contains(&said));
        }
    });
}

#[test]
#[ignore = "needs Linux, root, nft and iproute2; makes network namespaces of its own"]
fn the_rules_stand_until_they_are_lost_and_nobody_elses_table_is_touched() {
    on_a_node(|| {
        for line in [
            "add table inet other",
            "add chain inet other input { type filter hook input priority 0; policy accept; }",
            "add rule inet other input tcp dport 22 accept",
            "add table bridge other",
            "add chain bridge other first { type filter hook prerouting priority -350; policy accept; }",
            "add rule bridge other first accept",
            "add chain bridge other tracked { type filter hook prerouting priority 0; policy accept; }",
            "add rule bridge other tracked ct state new accept",
        ] {
            tool(&format!("nft {line}"));
        }
        let others = || tool("nft list table inet other") + &tool("nft list table bridge other");
        let before = others();
        let ([first, second], nft) = (both(), Nft::default());
        assert!(!nft.applied(&first).unwrap());
        nft.remove(first.machine()).unwrap();
        for machine in [&first, &second, &first] {
            put_up(machine);
            assert!(nft.applied(machine).unwrap());
        }
        assert!(nft.applied(&second).unwrap());
        assert!(!nft.applied(&rules(FIRST, 2, |_| {})).unwrap());
        let own = tap(FIRST);
        let asleep = "nft add table bridge keel_vm { flags dormant; }";
        for loss in [
            &["nft flush table bridge keel_vm"][..],
            &["nft delete table bridge keel_vm"],
            &["nft flush chain bridge keel_vm guarding"],
            &["nft flush chain bridge keel_vm rerouting"],
            &[asleep],
            &["nft delete table bridge keel_vm", asleep],
            &[&format!(
                "nft delete element bridge keel_vm guards {{ {own} }}"
            )],
        ] {
            for line in loss {
                tool(line);
            }
            assert!(!nft.applied(&first).unwrap(), "{loss:?}");
            nft.apply(&first, &|| Ok(vec![second.clone()])).unwrap();
            for machine in [&first, &second] {
                assert!(nft.applied(machine).unwrap(), "{loss:?}");
            }
        }

        tool("nft delete table bridge keel_vm");
        let newer = rules(SECOND, 2, |_| {});
        let (reading, read) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| {
                let others = move || {
                    reading.send(()).unwrap();
                    thread::sleep(Duration::from_millis(300));
                    Ok(vec![second.clone()])
                };
                nft.apply(&first, &others).unwrap();
            });
            read.recv().unwrap();
            nft.apply(&newer, &|| Ok(vec![first.clone()])).unwrap();
        });
        assert!(nft.applied(&newer).unwrap() && nft.applied(&first).unwrap());
        put_up(&both()[1]);

        let guest = attach(&own, GUEST, 120, [""; 2]);
        let neighbour = attach(&tap(SECOND), NEIGHBOUR, 120, [""; 2]);
        let outside = attach("uplink", OUTSIDE, 120, [""; 2]);
        let peer = attach("peer", PEER, 120, [""; 2]);
        for port in [&guest, &neighbour, &peer] {
            port.meets(&outside);
        }
        let parts = |number: &str, sums: [&str; 2], from: &str, data: &str| {
            let from = format!("all {from} 0800 4500");
            let head = "other4 far4 0fa0 0035 0018 0000 0000000000000000";
            [
                frame(&format!(
                    "{from} 0024 {number} 2000 4011 {} {head}",
                    sums[0]
                )),
                frame(&format!(
                    "{from} 001c {number} 0002 4011 {} other4 far4 {data}",
                    sums[1]
                )),
            ]
        };
        let (forged, honest) = ("6576696c6576696c", "686f6e6573742121");
        for (liar, number, sums, glued) in [
            (&peer, "0007", ["d64a", "f650"], true),
            (&guest, "0008", ["d649", "f64f"], false),
        ] {
            let [begin, end] = parts(number, sums, "other", honest);
            let [_, lie] = parts(number, sums, liar.names[0], forged);
            neighbour.say(&begin);
            liar.say(&lie);
            neighbour.say(&end);
            let heard = outside.hears_until_a_mark_of(&neighbour);
            let told = |data: &str| heard.iter().any(|heard| heard.ends_with(&frame(data)));
            assert_eq!((told(forged), told(honest)), (glued, !glued), "{number}");
        }

        nft.remove(first.machine()).unwrap();
        assert!(!nft.applied(&first).unwrap());
        assert!(nft.applied(&both()[1]).unwrap());
        let mark = guest.mark();
        guest.say(&mark);
        assert!(!outside.hears_until_a_mark_of(&neighbour).contains(&mark));
        assert!(!tool("nft list table bridge keel_vm").contains(&own));
        assert_eq!(others(), before);
    });
}

fn what_the_node_knows() -> String {
    [
        "-4 route show table all",
        "-6 route show table all",
        "address show",
        "neigh show",
    ]
    .map(|of| tool(&format!("ip {of}")))
    .concat()
}

fn everything_forbidden() -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    for [verdict, _, text] in cases() {
        let said = frame(text.split(" > ").next().unwrap());
        let groups = match verdict {
            "never" => 0,
            "strange" => 0x30,
            "honest" => 0x10,
            _ => continue,
        };
        frames.extend((0..groups).map(|group| {
            let mut said = said.clone();
            said[..6].copy_from_slice(&[0x01, 0x80, 0xc2, 0, 0, group]);
            said
        }));
        if verdict != "honest" {
            frames.push(said);
        }
    }
    frames
}

#[test]
#[ignore = "needs Linux, root, nft and iproute2; makes network namespaces of its own"]
fn the_node_takes_nothing_from_a_guest_once_the_bridge_is_closed() {
    on_a_node(|| {
        for (option, value) in [
            ("ipv4/conf/all/rp_filter", "0"),
            ("ipv4/conf/default/rp_filter", "0"),
            ("ipv4/conf/br0/rp_filter", "0"),
            ("ipv6/conf/default/accept_ra", "1"),
            ("ipv6/conf/default/accept_dad", "0"),
            ("ipv6/conf/br0/accept_ra", "1"),
            ("ipv6/conf/br0/accept_dad", "0"),
        ] {
            fs::write(format!("/proc/sys/net/{option}"), value).unwrap();
        }
        for line in [
            "ip link add name mgmt type dummy",
            "ip link set dev mgmt up",
            "ip address add 198.51.100.1/24 dev mgmt",
            "ip address add 2001:db8:ffff::1/64 dev mgmt",
            "ip route add default dev mgmt",
            "bridge vlan add dev br0 vid 120 pvid untagged self",
        ] {
            tool(line);
        }
        put_up(&both()[0]);
        let guest = attach(&tap(FIRST), GUEST, 120, [""; 2]);
        let outside = attach("uplink", OUTSIDE, 120, [""; 2]);
        guest.meets(&outside);
        eventually("the node does not speak IPv6 on every interface", || {
            let known = tool("ip -6 address show");
            known.matches("inet6 fe80::").count() == 4 && !known.contains("tentative")
        });
        let service = UdpSocket::bind("0.0.0.0:53").unwrap();
        service.set_nonblocking(true).unwrap();
        let taken = || std::iter::from_fn(|| service.recv(&mut [0; 64]).ok()).count();
        let forbidden = everything_forbidden();
        let says_all = || {
            for said in &forbidden {
                guest.say(said);
            }
            guest.meets(&outside);
            let learned = tool("bridge fdb show br br0").contains("52:54:00:aa:00:77");
            (what_the_node_knows(), taken(), learned)
        };

        let bridges = LinuxBridges::new("/");
        let before = what_the_node_knows();
        bridges.close("br0").unwrap();
        assert_eq!(says_all(), (before, 0, false));

        let mask = "/sys/class/net/br0/bridge/group_fwd_mask";
        fs::write(mask, "0x8").unwrap();
        let (known, taken_in, learned) = says_all();
        for trace in [
            "default via fe80::1 ",
            "2001:db8:bad:",
            "203.0.113.5 dev keel",
        ] {
            assert!(known.contains(trace), "{trace} is not in\n{known}");
        }
        assert_eq!((taken_in, learned), (2, true));

        bridges.close("br0").unwrap();
        assert_eq!(fs::read_to_string(mask).unwrap().trim(), "0x4008");
        assert_eq!(says_all().1, 0);
        for [verdict, _, text] in cases() {
            if verdict == "honest" {
                guest.say(&frame(text));
            }
        }
        guest.meets(&outside);
        assert_eq!(taken(), 1);
        assert!(what_the_node_knows().contains("192.0.2.10 dev br0"));

        tool("ip link set dev br0 type bridge stp_state 1");
        assert_eq!(
            bridges.close("br0").unwrap_err().key(),
            "host.error.unavailable"
        );
    });
}

#[test]
#[ignore = "needs Linux, root, nft and iproute2; makes network namespaces of its own"]
fn two_guests_do_not_make_together_what_neither_may_say() {
    on_a_node(|| {
        for (option, value) in [
            ("default/accept_dad", "0"),
            ("br0/accept_dad", "0"),
            ("br0/accept_ra", "1"),
            ("br0/suppress_frag_ndisc", "0"),
        ] {
            fs::write(format!("/proc/sys/net/ipv6/conf/{option}"), value).unwrap();
        }
        tool("bridge vlan add dev br0 vid 120 pvid untagged self");
        for machine in &both() {
            put_up(machine);
        }
        let guest = attach(&tap(FIRST), GUEST, 120, [""; 2]);
        let neighbour = attach(&tap(SECOND), NEIGHBOUR, 120, [""; 2]);
        let peer = attach("peer", PEER, 120, [""; 2]);
        let outside = attach("uplink", OUTSIDE, 120, [""; 2]);
        for port in [&guest, &neighbour, &peer] {
            port.meets(&outside);
        }
        for [_, what, frames] in cases().filter(|[verdict, ..]| *verdict == "halves") {
            let (begin, end) = frames.split_once(" > ").unwrap();
            let learned_from = |ports: [&Port; 2]| {
                for (port, half) in ports.into_iter().zip([begin, end]) {
                    let mut said = frame(half);
                    said[6..12].copy_from_slice(&frame(port.names[0]));
                    port.say(&said);
                    port.meets(&outside);
                }
                tool("ip -6 route show default")
            };
            assert_eq!(learned_from([&guest, &neighbour]), "", "{what}");
            assert_eq!(learned_from([&neighbour, &guest]), "", "{what}");
            let lost = format!("{what} is lost without the rules");
            assert!(learned_from([&peer; 2]).contains("via fe80::"), "{lost}");
        }
    });
}

#[test]
#[ignore = "needs Linux, root, nft and iproute2; makes network namespaces of its own"]
fn a_node_full_of_machines_changes_all_their_rules_long_before_the_limit() {
    on_a_node(|| {
        let machines: Vec<_> = (0..MANY).map(one_of_many).collect();
        let (first, others) = machines.split_first().unwrap();
        let (nft, others) = (Nft::default(), || Ok(others.to_vec()));
        nft.apply(first, &others).unwrap();
        tool("nft flush chain bridge keel_vm guarding");
        let begun = Instant::now();
        nft.apply(first, &others).unwrap();
        let took = begun.elapsed();
        assert!(took < LOADING / 2, "{took:?}");
        assert!(nft.applied(&machines[usize::from(MANY) - 1]).unwrap());
    });
}

#[test]
#[ignore = "needs Linux, root, nft and iproute2; makes network namespaces of its own"]
fn a_question_finds_the_guest_where_the_bridge_sends_a_group_only_to_who_reported_it() {
    on_a_node(|| {
        put_up(&both()[0]);
        let guest = attach(&tap(FIRST), GUEST, 120, [""; 2]);
        let outside = attach("uplink", OUTSIDE, 120, [""; 2]);
        let peer = attach("peer", PEER, 120, [""; 2]);
        eventually("the bridge has no address to ask from", || {
            let known = tool("ip -6 address show dev br0");
            known.contains("inet6 fe80::") && !known.contains("tentative")
        });
        for option in [
            "mcast_snooping 1",
            "mcast_query_response_interval 10",
            "mcast_querier 1",
        ] {
            tool(&format!("ip link set dev br0 type bridge {option}"));
        }
        for port in [&guest, &peer] {
            port.meets(&outside);
        }
        let question = of_the_table("a question about it");
        eventually("the bridge floods the groups", || {
            !peer.gets(&outside, question)
        });
        while guest.next().is_some() {}
        assert!(!guest.gets(&outside, question));
        guest.say(&frame(of_the_table("a report from any link-local")));
        guest.meets(&outside);
        assert!(guest.gets(&outside, question));
        assert!(!peer.gets(&outside, question));
    });
}

fn ask(vlan: Option<u16>, addresses: &[&str]) -> Result<Vec<Answer>, AgentOpError> {
    ask_as(&[None], vlan, addresses)
}

fn ask_as(
    cards: &[Option<Mac>],
    vlan: Option<u16>,
    addresses: &[&str],
) -> Result<Vec<Answer>, AgentOpError> {
    let questions = cards.iter().flat_map(|from| {
        addresses.iter().map(|address| Question {
            bridge: "br0".to_owned(),
            vlan,
            from: *from,
            address: address.parse().unwrap(),
        })
    });
    let begun = Instant::now();
    let answers = PacketSockets.ask(&questions.collect::<Vec<_>>());
    assert!(
        begun.elapsed() < Duration::from_millis(1700),
        "{:?}",
        begun.elapsed()
    );
    answers
}

fn pairs() -> usize {
    let interfaces = fs::read_dir("/sys/class/net").unwrap();
    let names = interfaces.map(|found| found.unwrap().file_name());
    names
        .filter(|name| name.to_string_lossy().starts_with(PREFIX))
        .count()
}

#[test]
#[ignore = "needs Linux, root, nft and iproute2; makes network namespaces of its own"]
fn a_taken_address_is_answered_for_and_a_free_one_is_free_fifty_times() {
    if env::var_os(ASKS_UNTIL_KILLED).is_some() {
        ask(Some(120), &FREE).unwrap();
        return;
    }
    on_a_node(|| {
        put_up(&both()[1]);
        let guest = attach(&tap(SECOND), NEIGHBOUR, 120, TAKEN);
        let outside = attach("uplink", OUTSIDE, 120, [""; 2]);
        let _of_another_vlan = attach("stranger", PEER, 130, FREE);
        guest.meets(&outside);
        let taken = TAKEN.map(|address| Answer {
            address: address.parse::<IpAddr>().unwrap(),
            mac: Mac::of_card("52:54:00:aa:00:02").unwrap(),
        });
        assert_eq!(
            ask(Some(120), &[TAKEN[0], TAKEN[1], FREE[0]]).unwrap(),
            taken
        );
        assert_eq!(ask(Some(130), &FREE).unwrap().len(), 2);
        assert_eq!(ask(None, &[TAKEN, FREE].concat()).unwrap(), []);

        while outside.next().is_some() {}
        let cards = ["guest", "bare"].map(|card| Mac::new(frame(card).try_into().unwrap()));
        assert_eq!(ask_as(&cards.map(Some), Some(120), &TAKEN).unwrap(), taken);
        let heard: Vec<_> = std::iter::from_fn(|| outside.next()).collect();
        for card in cards {
            let own = heard.iter().filter(|frame| frame[6..12] == card.bytes());
            assert_eq!(own.count(), 3 * TAKEN.len());
        }

        for _ in 0..50 {
            assert_eq!(ask(Some(120), &FREE).unwrap(), []);
        }
        let port = Mac::of_card(tool("cat /sys/class/net/uplink/address").trim()).unwrap();
        let mut known = [GUEST, NEIGHBOUR, OUTSIDE]
            .map(|[mac, _]| frame(mac))
            .to_vec();
        known.push(port.bytes().to_vec());
        let heard = std::iter::from_fn(|| outside.next());
        let of_the_pair = heard.filter(|frame| !known.contains(&frame[6..12].to_vec()));
        assert_eq!(of_the_pair.count(), 50 * 3 * FREE.len());

        let face =
            || ["address", "mtu"].map(|of| fs::read(format!("/sys/class/net/br0/{of}")).unwrap());
        let (before, mut most) = (face(), 0);
        thread::scope(|scope| {
            let asking =
                [TAKEN, FREE, TAKEN, FREE].map(|asked| scope.spawn(move || ask(Some(120), &asked)));
            while !asking.iter().all(thread::ScopedJoinHandle::is_finished) {
                assert_eq!(face(), before);
                most = most.max(pairs());
                thread::sleep(Duration::from_millis(1));
            }
            let answers = asking.map(|asked| asked.join().unwrap().unwrap().len());
            assert_eq!(answers, [2, 0, 2, 0]);
        });
        assert_eq!((most, pairs()), (4, 0));

        let mut killed = Command::new(env::current_exe().unwrap())
            .args(["--ignored", "a_free_one_is_free_fifty_times"])
            .env(ASKS_UNTIL_KILLED, "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        eventually("the question is not asked", || pairs() == 1);
        killed.kill().unwrap();
        killed.wait().unwrap();
        eventually("a pair outlives its agent", || pairs() == 0);

        tool("ip address add 198.51.100.1/24 dev br0");
        assert_eq!(ask(None, &["198.51.100.1"]).unwrap().len(), 1);
        for (change, back) in [
            ("br0 type bridge stp_state 1", "br0 type bridge stp_state 0"),
            ("br0 down", "br0 up"),
        ] {
            tool(&format!("ip link set dev {change}"));
            assert_eq!(
                ask(Some(120), &TAKEN).unwrap_err().key(),
                "host.error.unavailable"
            );
            tool(&format!("ip link set dev {back}"));
        }
        assert_eq!(pairs(), 0);
    });
}
