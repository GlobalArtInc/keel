use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use keel::prelude::*;
use keel::setup::Setup;

use super::key::Key;
use super::people::{People, Person};
use crate::rules;

const SSHD: &str = "sshd";
const SS: &str = "ss";
const SYSTEMCTL: &str = "systemctl";
const SOCKET: &str = "ssh.socket";
const RUNS: &str = "run/sshd";
const FOR_A_QUESTION: Duration = Duration::from_secs(10);
const FOR_A_GREETING: Duration = Duration::from_secs(2);
const GREETING_MAX: u64 = 255;
const CONNECTION: &str = "host=192.0.2.1,addr=192.0.2.1,laddr=192.0.2.2,lport=22";

pub(super) struct Sshd<'a, 's> {
    pub(super) base: &'a Path,
    pub(super) setup: &'a Setup<'s>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(super) enum Rules {
    Ours,
    Changed,
    Absent,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(super) struct Login {
    pub(super) open: Option<bool>,
    pub(super) closed_by: Vec<String>,
    pub(super) unknown: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(super) struct HostKey {
    kind: String,
    fingerprint: String,
}

impl Sshd<'_, '_> {
    pub(super) fn rules(&self) -> Result<Rules, String> {
        let path = self.base.join(rules::DROP_IN.trim_start_matches('/'));
        match fs::read(&path) {
            Ok(text) if rules::is_of_keel(&text) => Ok(Rules::Ours),
            Ok(_) => Ok(Rules::Changed),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Rules::Absent),
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    }

    pub(super) fn overrules(&self, name: &str, has_shell: bool) -> Result<Option<String>, String> {
        let answer = self.answer(name)?;
        let ours = rules::for_the_account(has_shell);
        Ok(rules::overruled(&answer, &ours).map(|keyword| said(&answer, keyword).join(", ")))
    }

    pub(super) fn login(&self, people: &People, person: &Person) -> Login {
        let name = &person.name;
        let closed = |by: Vec<String>| Login {
            open: Some(false),
            closed_by: by,
            unknown: None,
        };
        if people.is_member(rules::CLIENTS, name) != Some(true) {
            return Login {
                unknown: Some(format!("{name} is not in the group {}", rules::CLIENTS)),
                ..Login::default()
            };
        }
        let answer = match self.answer(name) {
            Ok(answer) => answer,
            Err(why) => {
                return Login {
                    unknown: Some(why),
                    ..Login::default()
                };
            }
        };
        let has_shell = people.is_member(rules::SHELL, name) == Some(true);
        let ours = rules::for_the_account(has_shell);
        if let Some(keyword) = rules::overruled(&answer, &ours) {
            return closed(said(&answer, keyword));
        }
        let groups = people.groups_of(person);
        match rules::shut_by(&answer, name, &groups, rules::is_likely_from) {
            Some(list) => closed(said(&answer, list)),
            None => Login {
                open: Some(true),
                ..Login::default()
            },
        }
    }

    pub(super) fn listens(&self) -> Result<Vec<String>, String> {
        if !self.setup.has(SS) {
            return Err(format!("{SS} is not on this server"));
        }
        let lines = self.asked(SS, &["-H", "-l", "-t", "-n", "-p"])?;
        let of_the_socket = self.of_the_socket()?;
        let mut addresses = Vec::new();
        for line in lines.lines() {
            let mut words = line.split_whitespace();
            let address = words.find(|word| word.contains(':'));
            let Some(address) = address.map(str::to_owned) else {
                continue;
            };
            let is_of_sshd = line.contains("(\"sshd\",");
            let in_full = address.replace("*:", "[::]:");
            let is_of_systemd = line.contains("pid=1,")
                && (of_the_socket.contains(&address) || of_the_socket.contains(&in_full));
            if (is_of_sshd || is_of_systemd) && !addresses.contains(&address) {
                addresses.push(address);
            }
        }
        Ok(addresses)
    }

    pub(super) fn host_keys(&self) -> Result<Vec<HostKey>, String> {
        let answer = self.settings(&["-T"])?;
        let mut keys = Vec::new();
        for path in answer
            .lines()
            .filter_map(|line| line.strip_prefix("hostkey /"))
        {
            let path = self.base.join(format!("{path}.pub"));
            let text = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("{}: {error}", path.display())),
            };
            let key = Key::read(&text).map_err(|why| format!("{}: {why}", path.display()))?;
            keys.push(HostKey {
                kind: key.kind().to_owned(),
                fingerprint: key.fingerprint(),
            });
        }
        match keys.is_empty() {
            true => Err("sshd names no host key with a public half beside it".to_owned()),
            false => Ok(keys),
        }
    }

    fn answer(&self, name: &str) -> Result<String, String> {
        self.settings(&["-T", "-C", &format!("user={name},{CONNECTION}")])
    }

    fn settings(&self, args: &[&str]) -> Result<String, String> {
        if !self.base.join(RUNS).is_dir() {
            self.of_the_socket()?
                .iter()
                .filter_map(|address| within_reach(address))
                .for_each(|address| greeted(&address));
        }
        self.asked(SSHD, args)
    }

    fn of_the_socket(&self) -> Result<Vec<String>, String> {
        let args = [
            "show",
            SOCKET,
            "--property=ActiveState",
            "--property=Listen",
        ];
        let shown = self.asked(SYSTEMCTL, &args)?;
        if !shown.lines().any(|line| line == "ActiveState=active") {
            return Ok(Vec::new());
        }
        let listens = shown
            .lines()
            .map(|line| line.strip_prefix("Listen=").unwrap_or(line))
            .filter_map(|line| line.strip_suffix(" (Stream)"));
        Ok(listens.map(str::to_owned).collect())
    }

    fn asked(&self, program: &'static str, args: &[&str]) -> Result<String, String> {
        let answer = self.setup.ask(program, args, FOR_A_QUESTION);
        let answer = answer.and_then(|answer| answer.whole());
        answer
            .map(|answer| answer.out)
            .map_err(|fault| fault.to_string())
    }
}

fn said(answer: &str, keyword: &str) -> Vec<String> {
    let lines = answer
        .lines()
        .filter(|line| line.split(' ').next() == Some(keyword));
    lines.map(str::to_owned).collect()
}

fn within_reach(address: &str) -> Option<SocketAddr> {
    let address: SocketAddr = address.parse().ok()?;
    let ip = match address.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    };
    Some(SocketAddr::new(ip, address.port()))
}

fn greeted(address: &SocketAddr) {
    let heard = TcpStream::connect_timeout(address, FOR_A_GREETING).and_then(|stream| {
        stream.set_read_timeout(Some(FOR_A_GREETING))?;
        let mut line = Vec::new();
        BufReader::new(stream.take(GREETING_MAX)).read_until(b'\n', &mut line)
    });
    if let Err(error) = heard {
        tracing::debug!(%address, %error, "the socket of sshd did not answer, so sshd may not run yet");
    }
}
