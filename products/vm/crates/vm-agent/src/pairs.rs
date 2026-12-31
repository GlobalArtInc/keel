use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;
use nix::sched::{CloneFlags, unshare};
use nix::unistd::{Pid, gettid};

use crate::errors::{IO, UNAVAILABLE};
use crate::mac::Mac;
use crate::neighbours::Question;
use crate::programs::run;

const IP: &str = "/usr/sbin/ip";
const BRIDGE: &str = "/usr/sbin/bridge";
const LIMIT: Duration = Duration::from_secs(1);
const FORWARDING: &str = "3";
const UNTIL_IT_FORWARDS: Duration = Duration::from_millis(500);
const LOOK_AGAIN: Duration = Duration::from_millis(2);

pub(crate) const PREFIX: &str = "vmprobe";

pub(crate) struct Pair<'a> {
    bridge: &'a str,
    vlan: Option<u16>,
    port: String,
    port_mac: Mac,
    pub(crate) end: String,
    pub(crate) mac: Mac,
    pub(crate) asked: BTreeSet<IpAddr>,
}

struct Joined<'a>(&'a [Pair<'a>]);

pub(crate) fn apart<T: Send>(
    pairs: &[Pair<'_>],
    work: impl FnOnce(&[Pair<'_>]) -> Result<T, AgentOpError> + Send,
) -> Result<T, AgentOpError> {
    thread::scope(|scope| {
        let (born, birth) = mpsc::channel();
        let (ready, readiness) = mpsc::channel();
        let working = scope.spawn(move || {
            unshare(CloneFlags::CLONE_NEWNET)
                .map_err(|errno| failed("a network of its own", errno))?;
            without_ipv6("default")?;
            born.send(gettid()).map_err(halfway)?;
            readiness.recv().map_err(halfway)?;
            let ends = pairs
                .iter()
                .map(|pair| format!("link set dev {} up\n", pair.end));
            batch(IP, &ends.collect::<String>())?;
            for pair in pairs {
                pair.forwards()?;
            }
            work(pairs)
        });
        let done = || working.join().unwrap_or_else(|_| Err(halfway("a panic")));
        let Ok(thread) = birth.recv() else {
            return done();
        };
        let joined = Joined::to_the_bridges(pairs, thread)?;
        ready.send(()).map_err(halfway)?;
        let done = done();
        drop(joined);
        done
    })
}

impl<'a> Pair<'a> {
    pub(crate) fn for_all(questions: &'a [Question]) -> Vec<Self> {
        let mut networks = BTreeMap::<_, BTreeSet<IpAddr>>::new();
        for question in questions {
            let network = (question.bridge.as_str(), question.vlan, question.from);
            networks
                .entry(network)
                .or_default()
                .insert(question.address);
        }
        let networks = networks.into_iter().enumerate();
        networks
            .map(|(place, ((bridge, vlan, from), asked))| {
                let [a, b, c, d] = rand::random();
                Self {
                    bridge,
                    vlan,
                    port: format!("{PREFIX}{a:02x}{b:02x}{c:02x}{d:02x}"),
                    port_mac: Mac::new([0xfe, 0xff, a, b, c, d]),
                    end: format!("ask{place}"),
                    mac: from.unwrap_or_else(nobody),
                    asked,
                }
            })
            .collect()
    }

    fn creation(&self, thread: Pid) -> Result<String, AgentOpError> {
        let bridge = self.bridge;
        let mtu = fs::read_to_string(interface(bridge).join("mtu"))
            .map_err(|error| failed(&format!("the MTU of the bridge {bridge}"), error))?;
        let mtu: u32 = mtu
            .trim()
            .parse()
            .map_err(|error| failed(&format!("the MTU of the bridge {bridge}"), error))?;
        let Self {
            port,
            port_mac,
            end,
            mac,
            ..
        } = self;
        Ok(format!(
            "link add name {port} mtu {mtu} address {port_mac} master {bridge} type veth peer name {end} mtu {mtu} address {mac} netns {thread}\n"
        ))
    }

    fn membership(&self) -> String {
        let port = &self.port;
        self.vlan.map_or_else(String::new, |vlan| {
            format!(
                "vlan del dev {port} vid 1-4094\nvlan add dev {port} vid {vlan} pvid untagged\n"
            )
        })
    }

    fn forwards(&self) -> Result<(), AgentOpError> {
        let state = interface(&self.port).join("brport/state");
        let begun = Instant::now();
        loop {
            let found = fs::read_to_string(&state)
                .map_err(|error| failed("the state of the port of the question", error))?;
            if found.trim() == FORWARDING {
                return Ok(());
            }
            if begun.elapsed() >= UNTIL_IT_FORWARDS {
                let bridge = self.bridge;
                return Err(AgentOpError::new(
                    UNAVAILABLE,
                    format!(
                        "the bridge {bridge} is down or keeps a new port waiting, so nobody can be asked: ip link set dev {bridge} up type bridge stp_state 0"
                    ),
                ));
            }
            thread::sleep(LOOK_AGAIN);
        }
    }
}

impl<'a> Joined<'a> {
    fn to_the_bridges(pairs: &'a [Pair<'a>], thread: Pid) -> Result<Self, AgentOpError> {
        let joined = Self(pairs);
        let created = pairs.iter().map(|pair| pair.creation(thread));
        batch(IP, &created.collect::<Result<String, _>>()?)?;
        for pair in pairs {
            without_ipv6(&pair.port)?;
        }
        let members: String = pairs.iter().map(Pair::membership).collect();
        if !members.is_empty() {
            batch(BRIDGE, &members)?;
        }
        let up = pairs
            .iter()
            .map(|pair| format!("link set dev {} up\n", pair.port));
        batch(IP, &up.collect::<String>())?;
        Ok(joined)
    }
}

impl Drop for Joined<'_> {
    fn drop(&mut self) {
        let left = self.0.iter().filter(|pair| interface(&pair.port).exists());
        let left: String = left
            .map(|pair| format!("link del dev {}\n", pair.port))
            .collect();
        if left.is_empty() {
            return;
        }
        if let Err(error) = batch(IP, &left)
            && self.0.iter().any(|pair| interface(&pair.port).exists())
        {
            tracing::warn!(%error, "the pair of a question goes with its network and not at once");
        }
    }
}

fn nobody() -> Mac {
    let [first, rest @ ..]: [u8; 6] = rand::random();
    let [b, c, d, e, f] = rest;
    Mac::new([first & 0xfc | 0x02, b, c, d, e, f])
}

fn batch(program: &str, script: &str) -> Result<(), AgentOpError> {
    let ended = run(program, &["-batch", "-"], script, LIMIT)?;
    if ended.success {
        Ok(())
    } else {
        Err(failed(program, ended.complaint()))
    }
}

fn without_ipv6(interface: &str) -> Result<(), AgentOpError> {
    let switch = format!("/proc/sys/net/ipv6/conf/{interface}/disable_ipv6");
    match fs::write(switch, "1") {
        Err(error) if !no_ipv6_at_all(&error) => Err(failed("IPv6 of the pair", error)),
        _ => Ok(()),
    }
}

fn no_ipv6_at_all(error: &io::Error) -> bool {
    error.kind() == ErrorKind::NotFound && !PathBuf::from("/proc/sys/net/ipv6").exists()
}

fn interface(name: &str) -> PathBuf {
    PathBuf::from("/sys/class/net").join(name)
}

fn halfway(error: impl std::fmt::Display) -> AgentOpError {
    failed("the question was left halfway", error)
}

fn failed(what: &str, error: impl std::fmt::Display) -> AgentOpError {
    AgentOpError::new(IO, format!("{what}: {error}"))
}
