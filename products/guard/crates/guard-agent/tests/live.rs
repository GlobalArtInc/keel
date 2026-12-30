#![cfg(target_os = "linux")]

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::num::{NonZeroU16, NonZeroU32};
use std::process::Command;
use std::thread;
use std::time::Duration;

use keel_guard_agent::{Arrival, Change, Changed, Guard, Keep, Machine, Party, Why};
use keel_guard_rules::rules::Rules;
use keel_guard_rules::table::{Times, VersionId};
use nix::sched::{CloneFlags, setns};
use serde_json::json;

const PANEL: &str = "192.0.2.1:1500";
const CLOSED: &str = "192.0.2.1:1502";
const ANSWER: Duration = Duration::from_secs(2);

fn dial(address: &str) -> std::io::Result<TcpStream> {
    let address: SocketAddr = address.parse().unwrap();
    thread::spawn(move || {
        let client = File::open("/run/netns/client").unwrap();
        setns(client, CloneFlags::CLONE_NEWNET).unwrap();
        let stream = TcpStream::connect_timeout(&address, ANSWER)?;
        stream.set_read_timeout(Some(ANSWER))?;
        Ok(stream)
    })
    .join()
    .unwrap()
}

fn arrival(stream: &TcpStream) -> Option<Arrival> {
    Some(Arrival {
        peer: stream.local_addr().unwrap(),
        forwarded: None,
    })
}

fn rules(services: &[&str]) -> Rules {
    let rules = services
        .iter()
        .map(|name| json!({ "id": name, "what": { "service": name }, "from": "everyone" }));
    serde_json::from_value(rules.collect()).unwrap()
}

fn change(id: &str, services: &[&str], stream: &TcpStream) -> Change {
    Change {
        id: VersionId::new(id).unwrap(),
        over: None,
        rules: rules(services),
        arrival: arrival(stream),
        accept: BTreeSet::from([Party::Panel]),
    }
}

fn keep(id: &str, stream: &TcpStream) -> Keep {
    Keep {
        id: VersionId::new(id).unwrap(),
        arrival: arrival(stream),
    }
}

fn nft(arguments: &[&str]) {
    assert!(
        Command::new("nft")
            .args(arguments)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
#[ignore = "needs root on Debian 13, see live.sh of keel-guard-rules"]
fn the_agent_turns_the_firewall_on_keeps_it_and_turns_it_off_on_a_real_server() {
    let seconds = |number| NonZeroU32::new(number).unwrap();
    let times = Times {
        trial: seconds(8),
        grace: seconds(1),
        ..Times::default()
    };
    let guard =
        Guard::new(Machine::default(), BTreeSet::new()).timed(times, Duration::from_secs(5));
    let old = dial(PANEL).unwrap();
    let look = guard.look(arrival(&old)).unwrap();
    println!("{look:?}");
    assert!(look.is_proven && !look.is_on && look.problems.is_empty());
    assert!(look.conflicts.is_empty());
    let numbers =
        |ports: &BTreeSet<NonZeroU16>| Vec::from_iter(ports.iter().map(ToString::to_string));
    assert_eq!(numbers(&look.ssh), ["22"]);
    assert_eq!(numbers(&look.panel), ["1500"]);
    assert!(dial(CLOSED).is_ok());

    let locked = guard.change(&change("a", &["panel"], &old)).unwrap_err();
    assert_eq!(locked.key(), "guard.refused.locks_out");
    let on = change("a", &["panel", "ssh"], &old);
    let mut unaware = on.clone();
    unaware.accept.clear();
    let locked = guard.change(&unaware).unwrap_err();
    assert_eq!(
        locked.params()["who"],
        "panel",
        "no card leads to the client"
    );
    assert_eq!(guard.change(&on).unwrap(), Changed::Trial { left: 8 });
    assert!(dial(CLOSED).is_err());
    let early = guard.keep(&keep("a", &old)).unwrap_err();
    assert_eq!(early.key(), "guard.refused.not_entered");
    let early = guard
        .keep_from_seat(std::process::id(), |_| true)
        .unwrap_err();
    assert_eq!(early.key(), "guard.refused.not_entered");
    thread::sleep(Duration::from_secs(9));
    assert!(dial(CLOSED).is_ok(), "the kernel went back by itself");
    assert_eq!(guard.tend().rolled_back, Some(Why::Expired));

    let old = dial(PANEL).unwrap();
    assert!(guard.change(&change("b", &["panel", "ssh"], &old)).is_ok());
    let new = dial(PANEL).unwrap();
    let trial = guard.look(arrival(&new)).unwrap().trial.unwrap();
    assert!(trial.entered && trial.left <= 8);
    assert!(!guard.look(arrival(&old)).unwrap().trial.unwrap().entered);
    assert!(guard.keep(&keep("b", &new)).unwrap().is_loaded);
    assert!(dial(CLOSED).is_err());
    let (mut talking, mut heard) = (new, [0; 4]);
    talking.write_all(b"GET / HTTP/1.0\r\n\r\n").unwrap();
    talking.read_exact(&mut heard).unwrap();
    assert_eq!(&heard, b"HTTP");

    nft(&["flush", "ruleset"]);
    assert!(dial(CLOSED).is_ok());
    let tended = guard.tend();
    assert!(
        tended.was_restored && tended.problems.is_empty(),
        "{tended:?}"
    );
    assert!(dial(CLOSED).is_err());
    nft(&["add table inet other"]);
    nft(&["add chain inet other input { type filter hook input priority 10; }"]);
    nft(&["add rule inet other input tcp dport 1503 drop"]);
    let last = dial(PANEL).unwrap();
    let mut beside = change("last", &["panel", "ssh", "web"], &last);
    beside.over = guard.look(None).unwrap().current;
    let beside = guard.change(&beside).unwrap_err();
    assert_eq!(beside.key(), "guard.refused.conflict");
    guard.off().unwrap();
    assert!(dial(CLOSED).is_ok());
    assert!(!guard.look(None).unwrap().is_on);
}
