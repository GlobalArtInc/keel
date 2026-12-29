#![cfg(target_os = "linux")]

mod support;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read, Result, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use keel_guard_rules::reach::verdict;
use keel_guard_rules::rules::{Protocol, Version};
use keel_guard_rules::table::{Entry, Times, Trial, VersionId, confirmed};
use nix::sched::{CloneFlags, setns};
use serde_json::{Value, json};
use socket2::{Domain, Socket, Type};
use support::{full, port, seconds, server, service, small, version, version_on};

const KERNEL: &str = "6.12.";

const SSH: u16 = 22;
const PANEL: u16 = 1500;
const CLOSED: u16 = 8081;
const FRIENDS: u16 = 8082;
const ADDED: u16 = 8083;
const PUBLISHED: u16 = 8090;
const DATAGRAMS: [u16; 3] = [8050, 8095, 8443];

const TRIAL: u32 = 16;
const GRACE: u32 = 4;
const UNANSWERED: Duration = Duration::from_millis(700);
const ANSWER: Duration = Duration::from_secs(3);

const SERVER: [IpAddr; 2] = [v4(1), v6(1)];
const ADMIN: [IpAddr; 2] = [v4(10), v6(0x10)];
const FRIEND: [IpAddr; 2] = [v4(20), v6(0x20)];

const fn v4(last: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(192, 0, 2, last))
}

const fn v6(last: u16) -> IpAddr {
    IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, last))
}

struct Stand {
    server: String,
    client: String,
}

fn command(program: &str, arguments: &[&str], input: &str) -> String {
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "{program} {arguments:?}: {}\n{input}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn within<T: Send>(namespace: &str, job: impl FnOnce() -> T + Send) -> T {
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let namespace = File::open(format!("/run/netns/{namespace}")).unwrap();
            setns(namespace, CloneFlags::CLONE_NEWNET).unwrap();
            job()
        });
        worker.join().unwrap()
    })
}

fn echo(mut stream: TcpStream) {
    let mut heard = [0; 64];
    while let Ok(length @ 1..) = stream.read(&mut heard) {
        if stream.write_all(&heard[..length]).is_err() {
            break;
        }
    }
}

fn serve(listener: TcpListener, answer: fn(TcpStream)) {
    thread::spawn(move || {
        for stream in listener.incoming() {
            let stream = stream.unwrap();
            thread::spawn(move || answer(stream));
        }
    });
}

fn ftp(mut stream: TcpStream) {
    stream.write_all(b"220 ready\r\n").unwrap();
    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
    while let Some(Ok(_)) = lines.next() {
        let data = TcpListener::bind("[::]:0").unwrap();
        let number = data.local_addr().unwrap().port();
        serve(data, echo);
        let reply = match stream.local_addr().unwrap().ip().to_canonical() {
            IpAddr::V4(address) => {
                let [a, b, c, d] = address.octets();
                let [high, low] = number.to_be_bytes();
                format!("227 Entering Passive Mode ({a},{b},{c},{d},{high},{low}).\r\n")
            }
            IpAddr::V6(_) => format!("229 Entering Extended Passive Mode (|||{number}|)\r\n"),
        };
        stream.write_all(reply.as_bytes()).unwrap();
    }
}

impl Stand {
    fn new(name: &str, bridged: bool) -> Self {
        let release = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
        println!("{name}: Linux {}", release.trim());
        assert!(release.starts_with(KERNEL), "not the kernel of Debian 13");
        let stand = Self {
            server: format!("{name}-server"),
            client: format!("{name}-client"),
        };
        let (server, client) = (stand.server.as_str(), stand.client.as_str());
        let ip = |line: &str| {
            command("ip", &line.split_whitespace().collect::<Vec<_>>(), "");
        };
        ip(&format!("netns add {server}"));
        ip(&format!("netns add {client}"));
        ip(&format!(
            "-n {server} link add eth0 type veth peer name eth0 netns {client}"
        ));
        let mut holder = "eth0";
        if bridged {
            holder = "br0";
            ip(&format!(
                "-n {server} link add br0 type bridge forward_delay 0"
            ));
            ip(&format!("-n {server} link set eth0 master br0"));
            ip(&format!("-n {server} link set br0 up"));
        }
        for (namespace, device, addresses) in [
            (server, holder, &[SERVER][..]),
            (client, "eth0", &[ADMIN, FRIEND][..]),
        ] {
            ip(&format!("-n {namespace} link set lo up"));
            ip(&format!("-n {namespace} link set eth0 up"));
            for [v4, v6] in addresses {
                ip(&format!("-n {namespace} addr add {v4}/24 dev {device}"));
                ip(&format!(
                    "-n {namespace} addr add {v6}/64 dev {device} nodad"
                ));
            }
        }
        for port in [SSH, PANEL, CLOSED, FRIENDS, ADDED, PUBLISHED] {
            stand.listen(port, echo);
        }
        stand.listen(21, ftp);
        for port in DATAGRAMS {
            stand.answer_datagrams(port);
        }
        for source in ADMIN.into_iter().chain(FRIEND) {
            let answered = (0..20).any(|_| stand.dial(source, SSH).is_ok());
            assert!(answered, "{source} never reached the server");
        }
        stand
    }

    fn listen(&self, port: u16, answer: fn(TcpStream)) {
        within(&self.server, || {
            serve(
                TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)).unwrap(),
                answer,
            );
        });
    }

    fn answer_datagrams(&self, port: u16) {
        let socket = within(&self.server, || {
            UdpSocket::bind((Ipv6Addr::UNSPECIFIED, port)).unwrap()
        });
        thread::spawn(move || {
            let mut heard = [0; 64];
            loop {
                let (length, peer) = socket.recv_from(&mut heard).unwrap();
                socket.send_to(&heard[..length], peer).unwrap();
            }
        });
    }

    fn is_answered(&self, source: IpAddr, port: u16) -> bool {
        let server = SERVER[usize::from(source.is_ipv6())];
        let socket = within(&self.client, || UdpSocket::bind((source, 0)).unwrap());
        socket.set_read_timeout(Some(UNANSWERED)).unwrap();
        socket.connect((server, port)).unwrap();
        socket.send(b"ping").unwrap();
        match socket.recv(&mut [0; 4]) {
            Ok(length) => length == 4,
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(error) => panic!("{source} to {port}: {error}"),
        }
    }

    fn dial(&self, source: IpAddr, port: u16) -> Result<TcpStream> {
        let (domain, server) = if source.is_ipv4() {
            (Domain::IPV4, SERVER[0])
        } else {
            (Domain::IPV6, SERVER[1])
        };
        let socket = within(&self.client, || {
            Socket::new(domain, Type::STREAM, None).unwrap()
        });
        socket.bind(&SocketAddr::new(source, 0).into())?;
        socket.connect_timeout(&SocketAddr::new(server, port).into(), UNANSWERED)?;
        let stream = TcpStream::from(socket);
        stream.set_read_timeout(Some(ANSWER))?;
        Ok(stream)
    }

    fn reaches(&self, source: IpAddr, port: u16) -> bool {
        match self.dial(source, port) {
            Ok(mut stream) => {
                talk(&mut stream).unwrap();
                true
            }
            Err(error) if error.kind() == ErrorKind::TimedOut => false,
            Err(error) => panic!("{source} to {port}: {error}"),
        }
    }

    fn nft(&self, arguments: &[&str], input: &str) -> String {
        within(&self.server, || command("nft", arguments, input))
    }

    fn load(&self, text: &str) {
        self.nft(&["-c", "-f", "-"], text);
        self.nft(&["-f", "-"], text);
    }

    fn opened(&self, set: &str) -> Vec<(IpAddr, u16, u16)> {
        let listed = self.nft(&["-j", "list", "set", "inet", "keel_guard", set], "");
        let listed: Value = serde_json::from_str(&listed).unwrap();
        let elements = &listed["nftables"][1]["set"]["elem"];
        elements
            .as_array()
            .into_iter()
            .flatten()
            .map(|element| serde_json::from_value(element["elem"]["val"]["concat"].clone()))
            .map(std::result::Result::unwrap)
            .collect()
    }
}

fn talk(stream: &mut TcpStream) -> Result<()> {
    let mut answer = [0; 4];
    stream.write_all(b"ping")?;
    stream.read_exact(&mut answer)?;
    assert_eq!(&answer, b"ping");
    Ok(())
}

fn passive(control: &mut TcpStream) -> u16 {
    control.write_all(b"PASV\r\n").unwrap();
    let mut heard = String::new();
    let mut byte = [0];
    while !(heard.contains(").\r\n") || heard.contains("|)\r\n")) {
        control.read_exact(&mut byte).unwrap();
        heard.push(char::from(byte[0]));
    }
    let numbers: Vec<u16> = heard
        .rsplit('(')
        .next()
        .unwrap()
        .split(|sign: char| !sign.is_ascii_digit())
        .filter_map(|number| number.parse().ok())
        .collect();
    match numbers[..] {
        [_, _, _, _, high, low] => high * 256 + low,
        [number] => number,
        _ => panic!("{heard}"),
    }
}

struct Clock(Instant);

impl Clock {
    fn at(&self, moment: Duration) {
        let left = moment.checked_sub(self.0.elapsed());
        thread::sleep(left.expect("this machine is too slow for the times of the test"));
    }

    fn just_before_the_end(&self) {
        self.at(Duration::from_secs(u64::from(TRIAL) - 5));
    }

    fn assert_the_trial_was_on(&self) {
        assert!(
            self.0.elapsed() < Duration::from_secs(TRIAL.into()),
            "the checks outlasted the trial"
        );
    }
}

fn after_the_end(loaded: &Clock) {
    loaded.at(Duration::from_secs(TRIAL.into()) + Duration::from_millis(200));
}

fn times() -> Times {
    Times {
        trial: seconds(TRIAL),
        grace: seconds(GRACE),
        ..Times::default()
    }
}

fn id(text: &str) -> VersionId {
    VersionId::new(text).unwrap()
}

fn open_to(number: u16, from: Value) -> Value {
    support::ports(&format!("port-{number}"), "tcp", &[(number, number)], from)
}

fn everyone() -> Value {
    json!("everyone")
}

fn alone(pair: [IpAddr; 2]) -> Value {
    let [v4, v6] = pair;
    json!({ "only": [format!("{v4}/32"), format!("{v6}/128")] })
}

fn with_access(rules: impl IntoIterator<Item = Value>) -> Version {
    let access = ["ssh", "panel"].map(|name| service(name, everyone()));
    version(access.into_iter().chain(rules).collect(), &[])
}

fn turning_on(name: &str, entered: usize) {
    let stand = Stand::new(name, false);
    let mut old_panel = ADMIN.map(|admin| stand.dial(admin, PANEL).unwrap());
    let mut other_panel = stand.dial(FRIEND[entered], PANEL).unwrap();
    let mut old_ssh = ADMIN.map(|admin| stand.dial(admin, SSH).unwrap());
    let new = version(
        vec![
            service("panel", everyone()),
            service("ssh", alone(ADMIN)),
            open_to(FRIENDS, alone(FRIEND)),
        ],
        &[],
    );
    let text = Trial {
        id: &id("on1"),
        old: None,
        new: &new,
        entry: Some(Entry {
            address: ADMIN[entered],
            port: port(PANEL),
        }),
        times: times(),
    }
    .text()
    .unwrap();
    for source in ADMIN {
        assert!(stand.reaches(source, CLOSED), "{source}");
    }

    let began = Clock(Instant::now());
    stand.load(&text);
    let loaded = Clock(Instant::now());
    for stream in old_panel.iter_mut().chain(&mut old_ssh) {
        talk(stream).expect("the old connections live through the grace");
    }
    for friend in FRIEND {
        assert!(!stand.reaches(friend, SSH), "{friend}");
    }
    let mut new_panel = ADMIN.map(|admin| stand.dial(admin, PANEL).unwrap());
    let new_ssh = ADMIN.map(|admin| stand.dial(admin, SSH).unwrap());
    for (place, set) in ["opened4", "opened6"].into_iter().enumerate() {
        let wanted = [(&new_panel[place], PANEL), (&new_ssh[place], SSH)]
            .map(|(stream, to)| (ADMIN[place], stream.local_addr().unwrap().port(), to));
        let opened = stand.opened(set);
        assert_eq!(
            BTreeSet::from_iter(opened),
            BTreeSet::from(wanted),
            "{set} holds the new connections and no refused one"
        );
    }
    for place in [0, 1] {
        assert!(!stand.reaches(ADMIN[place], FRIENDS));
        assert!(stand.reaches(FRIEND[place], FRIENDS));
    }

    loaded.at(Duration::from_secs(u64::from(GRACE)) + Duration::from_millis(500));
    let reset = talk(&mut old_panel[entered]).expect_err("the old connection is reset");
    assert_eq!(reset.kind(), ErrorKind::ConnectionReset);
    talk(&mut old_panel[1 - entered]).expect("the other family is not the entry");
    talk(&mut other_panel).expect("another address is not the entry");
    for stream in new_panel.iter_mut().chain(&mut old_ssh) {
        talk(stream).expect("new connections and SSH are left alone");
    }

    began.just_before_the_end();
    for source in ADMIN {
        assert!(!stand.reaches(source, CLOSED), "{source}");
    }
    began.assert_the_trial_was_on();
    after_the_end(&loaded);
    for source in ADMIN {
        assert!(stand.reaches(source, CLOSED), "{source}");
        assert!(stand.reaches(source, FRIENDS), "{source}");
    }
    for stream in new_panel.iter_mut().chain(&mut old_ssh) {
        talk(stream).expect("the rollback breaks no connection");
    }
}

#[test]
#[ignore = "needs a live kernel, see live.sh"]
fn turning_on_from_ipv4_is_rolled_back_by_the_kernel() {
    turning_on("on4", 0);
}

#[test]
#[ignore = "needs a live kernel, see live.sh"]
fn turning_on_from_ipv6_is_rolled_back_by_the_kernel() {
    turning_on("on6", 1);
}

fn assert_open(stand: &Stand, expected: [(u16, bool); 3]) {
    for (number, open) in expected {
        for source in ADMIN {
            assert_eq!(stand.reaches(source, number), open, "{source} to {number}");
        }
    }
}

#[test]
#[ignore = "needs a live kernel, see live.sh"]
fn a_change_is_rolled_back_to_the_former_rules() {
    let stand = Stand::new("change", false);
    let old = with_access([open_to(CLOSED, everyone()), open_to(FRIENDS, alone(FRIEND))]);
    let new = with_access([open_to(ADDED, everyone())]);
    let former = [(CLOSED, true), (FRIENDS, false), (ADDED, false)];
    stand.load(&confirmed(&id("a"), &old));
    assert_open(&stand, former);
    let mut held = ADMIN.map(|admin| stand.dial(admin, CLOSED).unwrap());
    let text = Trial {
        id: &id("b"),
        old: Some(&old),
        new: &new,
        entry: None,
        times: times(),
    }
    .text()
    .unwrap();

    let began = Clock(Instant::now());
    stand.load(&text);
    let loaded = Clock(Instant::now());
    began.just_before_the_end();
    assert_open(&stand, [(CLOSED, false), (FRIENDS, false), (ADDED, true)]);
    held.iter_mut()
        .for_each(|stream| talk(stream).expect("a connection of a closed port lives on"));
    began.assert_the_trial_was_on();
    after_the_end(&loaded);
    assert_open(&stand, former);
    for friend in FRIEND {
        assert!(stand.reaches(friend, FRIENDS), "{friend}");
    }
    held.iter_mut()
        .for_each(|stream| talk(stream).expect("the rollback breaks no connection"));
}

#[test]
#[ignore = "needs a live kernel, see live.sh"]
fn a_confirmed_table_replaces_the_trial() {
    let stand = Stand::new("keep", false);
    let old = with_access([open_to(CLOSED, everyone())]);
    let new = with_access([open_to(ADDED, everyone())]);
    let kept = id("b");
    let trial = Trial {
        id: &kept,
        old: Some(&old),
        new: &new,
        entry: None,
        times: times(),
    };
    stand.load(&trial.text().unwrap());
    let loaded = Clock(Instant::now());
    stand.load(&confirmed(&kept, &new));
    let listed = stand.nft(&["list", "table", "inet", "keel_guard"], "");
    assert!(listed.contains("chain version_b {"), "{listed}");
    for gone in ["trial", "grace", "opened", "chain next", "chain taken"] {
        assert!(!listed.contains(gone), "{gone} in {listed}");
    }
    after_the_end(&loaded);
    assert_open(&stand, [(CLOSED, false), (FRIENDS, false), (ADDED, true)]);
}

#[test]
#[ignore = "needs a live kernel, see live.sh"]
fn a_passive_transfer_of_ftp_passes_without_a_range() {
    let stand = Stand::new("ftp", false);
    let rules = with_access([service("ftp", everyone())]);
    let kept = id("b");
    let trial = Trial {
        id: &kept,
        old: None,
        new: &rules,
        entry: None,
        times: Times::default(),
    };
    for text in [trial.text().unwrap(), confirmed(&kept, &rules)] {
        stand.load(&text);
        for admin in ADMIN {
            let mut control = stand.dial(admin, 21).unwrap();
            let data = passive(&mut control);
            assert!(stand.reaches(admin, data), "{admin} to {data}");
            assert!(!stand.reaches(admin, CLOSED), "{admin}");
        }
    }
}

#[test]
#[ignore = "needs a live kernel, see live.sh"]
fn a_new_uplink_is_filtered_until_the_rollback() {
    let stand = Stand::new("bridge", true);
    let rules = || vec![service("ssh", everyone()), service("panel", everyone())];
    let old = version_on(server(), rules(), &[], &[]);
    let new = version_on(server(), rules(), &[], &["br0"]);
    let mut old_panel = stand.dial(ADMIN[0], PANEL).unwrap();
    let trial = |new| {
        Trial {
            id: &id("b"),
            old: Some(&old),
            new,
            entry: Some(Entry {
                address: ADMIN[0],
                port: port(PANEL),
            }),
            times: times(),
        }
        .text()
        .unwrap()
    };

    stand.load(&trial(&old));
    let mut new_panel = stand.dial(ADMIN[0], PANEL).unwrap();
    let from = new_panel.local_addr().unwrap();
    assert_eq!(
        stand.opened("opened4"),
        [(from.ip(), from.port(), PANEL)],
        "a connection over an unfiltered bridge is recorded too"
    );
    assert!(stand.reaches(ADMIN[0], CLOSED));
    thread::sleep(Duration::from_secs(GRACE.into()));
    talk(&mut new_panel).expect("the new connection is left alone");
    talk(&mut old_panel).expect_err("the old connection is reset");

    stand.load(&confirmed(&id("a"), &old));
    for admin in ADMIN {
        assert!(stand.reaches(admin, CLOSED), "{admin}");
    }
    let began = Clock(Instant::now());
    stand.load(&trial(&new));
    let loaded = Clock(Instant::now());
    began.just_before_the_end();
    for admin in ADMIN {
        assert!(!stand.reaches(admin, CLOSED), "{admin}");
        assert!(stand.reaches(admin, SSH), "{admin}");
    }
    began.assert_the_trial_was_on();
    after_the_end(&loaded);
    for admin in ADMIN {
        assert!(stand.reaches(admin, CLOSED), "{admin}");
    }
    stand.load(&confirmed(&id("b"), &new));
    for admin in ADMIN {
        assert!(!stand.reaches(admin, CLOSED), "{admin}");
    }
}

#[test]
#[ignore = "needs a live kernel, see live.sh"]
fn the_kernel_decides_as_the_verdict_does() {
    let stand = Stand::new("full", false);
    let (full, small) = (full(), small());
    let trial = |old| {
        Trial {
            id: &id("b"),
            old,
            new: &full,
            entry: Some(Entry {
                address: ADMIN[1],
                port: port(PANEL),
            }),
            times: Times::default(),
        }
        .text()
        .unwrap()
    };
    let mut answers = BTreeSet::new();
    for text in [trial(None), trial(Some(&small)), confirmed(&id("b"), &full)] {
        stand.load(&text);
        for source in ADMIN.into_iter().chain(FRIEND) {
            for number in [SSH, PANEL, CLOSED, FRIENDS, ADDED, PUBLISHED] {
                let open = verdict(&full, Protocol::Tcp, number, source);
                assert_eq!(
                    stand.reaches(source, number),
                    open,
                    "{source} to tcp {number}"
                );
                answers.insert((Protocol::Tcp, open));
            }
            for number in DATAGRAMS {
                let open = verdict(&full, Protocol::Udp, number, source);
                assert_eq!(
                    stand.is_answered(source, number),
                    open,
                    "{source} to udp {number}"
                );
                answers.insert((Protocol::Udp, open));
            }
        }
    }
    assert_eq!(
        answers.len(),
        4,
        "both answers were seen for both protocols"
    );
    let back_to_full = Trial {
        id: &id("c"),
        old: Some(&full),
        new: &small,
        entry: None,
        times: Times::default(),
    };
    stand.load(&back_to_full.text().unwrap());
}
