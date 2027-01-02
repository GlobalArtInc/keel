use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read};
use std::net::{IpAddr, ToSocketAddrs};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use keel_containers_engine::Kind;
use keel_containers_rules::policy::Policy;
use keel_containers_rules::ports::{Protocol, Published, TABLE, Taken, closing, table};
use nix::ifaddrs::getifaddrs;
use nix::libc::O_NONBLOCK;

use crate::programs::{Program, Programs};
use crate::system::{BusyPorts, Interface, System};

const LISTENERS: [(&str, Protocol, &str, bool); 4] = [
    ("tcp", Protocol::Tcp, "0A", true),
    ("tcp6", Protocol::Tcp, "0A", false),
    ("udp", Protocol::Udp, "07", true),
    ("udp6", Protocol::Udp, "07", false),
];
const REVISION: &str = "sys/kernel/security/apparmor/revision";
const NO_TABLE: &str = "No such file or directory";
const RESTARTS_OF_PODMAN: &str = "podman-restart.service";
const NO_UNIT: &str =
    "Failed to get unit file state for podman-restart.service: No such file or directory";

#[derive(Clone, Debug)]
pub struct Machine {
    policy: Policy,
    programs: Programs,
    base: PathBuf,
}

impl Machine {
    pub fn new(policy: Policy, base: impl Into<PathBuf>) -> Self {
        let base = base.into();
        Self {
            policy,
            programs: Programs::under(base.clone()),
            base,
        }
    }

    fn feed_nft(&self, rules: &str) -> Result<(), String> {
        self.programs
            .run(Program::Nft, &["-f", "-"], Some(rules))?
            .whole()?;
        Ok(())
    }

    fn listeners(&self) -> Result<Vec<Taken>, String> {
        let mut every = Vec::new();
        for (name, protocol, state, is_always_there) in LISTENERS {
            let path = self.base.join("proc/net").join(name);
            let broken = |error: io::Error| format!("{}: {error}", path.display());
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound && !is_always_there => {
                    continue;
                }
                Err(error) => return Err(broken(error)),
            };
            for line in BufReader::new(file).lines().skip(1) {
                let line = line.map_err(broken)?;
                let (address, port, found) = listener(&line)
                    .ok_or_else(|| format!("{}: a line of it is not understood", path.display()))?;
                if found == state {
                    every.push(Taken {
                        address,
                        port,
                        protocol,
                    });
                }
            }
        }
        Ok(every)
    }
}

impl System for Machine {
    fn addresses_of(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let found = (host, 0).to_socket_addrs();
        let found = found.map_err(|error| error.to_string())?;
        Ok(found.map(|address| address.ip()).collect())
    }

    fn interfaces(&self) -> Result<Vec<Interface>, String> {
        let found = getifaddrs().map_err(|error| format!("getifaddrs: {error}"))?;
        Ok(found
            .filter_map(|one| {
                let address = one.address?;
                let four = address.as_sockaddr_in().map(|four| IpAddr::V4(four.ip()));
                let six = address.as_sockaddr_in6().map(|six| IpAddr::V6(six.ip()));
                Some(Interface {
                    name: one.interface_name,
                    address: four.or(six)?,
                })
            })
            .collect())
    }

    fn busy_ports(&self) -> Result<BusyPorts, String> {
        Ok(BusyPorts {
            service: Vec::new(),
            listening: self.listeners()?,
        })
    }

    fn guard_ports(&self, published: &[Published], closed: &[Taken]) -> Result<(), String> {
        self.feed_nft(&table(published, closed, &self.policy))
    }

    fn close_ports(&self, closed: &[Taken], lifted: &[Taken]) -> Result<(), String> {
        self.feed_nft(&closing(closed, lifted))
    }

    fn restart_engine(&self, engine: Kind) -> Result<(), String> {
        self.programs
            .run(Program::Systemctl, &["restart", unit_of(engine)], None)?
            .whole()?;
        Ok(())
    }

    fn refresh_engine(&self, engine: Kind) -> Result<(), String> {
        let args = ["--no-block", "try-restart", unit_of(engine)];
        self.programs
            .run(Program::Systemctl, &args, None)?
            .whole()?;
        Ok(())
    }

    fn has_guards(&self) -> Result<bool, String> {
        let args = ["list", "table", "inet", TABLE];
        let answer = self.programs.run(Program::Nft, &args, None)?;
        if !answer.is_success() && answer.err.contains(NO_TABLE) {
            return Ok(false);
        }
        answer.whole()?;
        Ok(true)
    }

    fn is_engine_on(&self, engine: Kind) -> Result<bool, String> {
        is_active(&self.programs, engine)
    }

    fn restarts_at_boot(&self) -> Result<bool, String> {
        let args = ["is-enabled", RESTARTS_OF_PODMAN];
        let answer = self.programs.run(Program::Systemctl, &args, None)?;
        match answer.out.trim() {
            "enabled" => Ok(true),
            "disabled" | "enabled-runtime" | "masked" | "not-found" => Ok(false),
            "" if answer.err.contains(NO_UNIT) => Ok(false),
            said => Err(format!(
                "systemctl says about {RESTARTS_OF_PODMAN}: {said} {}",
                answer.err.trim()
            )),
        }
    }

    fn is_podman_raising(&self) -> Result<bool, String> {
        let args = ["show", "--property=ActiveState,Job", RESTARTS_OF_PODMAN];
        let answer = self.programs.run(Program::Systemctl, &args, None)?;
        let of = |name: &str| {
            let mut lines = answer.out.lines();
            lines.find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
        };
        match of("ActiveState") {
            Some("activating") => Ok(true),
            Some("inactive") => Ok(!matches!(of("Job"), None | Some("" | "0"))),
            Some(_) => Ok(false),
            None => Err(format!(
                "systemctl says nothing about {RESTARTS_OF_PODMAN}: {}",
                answer.err.trim()
            )),
        }
    }

    fn is_going_down(&self, engine: Kind) -> Result<bool, String> {
        let state = |args: &[&str]| self.programs.run(Program::Systemctl, args, None);
        if state(&["is-system-running"])?.out.trim() == "stopping" {
            return Ok(true);
        }
        let engine = state(&["is-active", unit_of(engine)])?;
        Ok(engine.out.trim() == "deactivating")
    }

    fn policy_revision(&self) -> Result<Option<u64>, String> {
        if !self.programs.has(Program::ApparmorParser) {
            return Ok(None);
        }
        let path = self.base.join(REVISION);
        let broken = |error: io::Error| format!("{}: {error}", path.display());
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(&path);
        let mut file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(broken(error)),
        };
        let mut text = [0; 32];
        let length = match file.read(&mut text) {
            Ok(length) => length,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(Some(0)),
            Err(error) => return Err(broken(error)),
        };
        let text = String::from_utf8_lossy(&text[..length]);
        match text.trim().parse() {
            Ok(revision) => Ok(Some(revision)),
            Err(_) => Err(format!("{}: {text:?} is no revision", path.display())),
        }
    }

    fn load_profile(&self, text: &str) -> Result<(), String> {
        self.programs
            .run(Program::ApparmorParser, &["-Kr"], Some(text))?
            .whole()?;
        Ok(())
    }
}

pub fn is_active(programs: &Programs, engine: Kind) -> Result<bool, String> {
    let unit = unit_of(engine);
    let answer = programs.run(Program::Systemctl, &["is-active", unit], None)?;
    match answer.out.trim() {
        "active" | "reloading" => Ok(true),
        "" => Err(format!(
            "systemctl says nothing about {unit}: {}",
            answer.err.trim()
        )),
        _ => Ok(false),
    }
}

pub fn unit_of(engine: Kind) -> &'static str {
    match engine {
        Kind::Docker => "docker.service",
        Kind::Podman => "keel-podman.service",
    }
}

fn listener(line: &str) -> Option<(IpAddr, u16, &str)> {
    let mut parts = line.split_ascii_whitespace().skip(1);
    let (address, port) = parts.next()?.rsplit_once(':')?;
    let state = parts.nth(1)?;
    Some((
        address_of(address)?,
        u16::from_str_radix(port, 16).ok()?,
        state,
    ))
}

fn address_of(digits: &str) -> Option<IpAddr> {
    let word = |place: usize| {
        let digits = digits.get(place * 8..(place + 1) * 8)?;
        u32::from_str_radix(digits, 16).ok().map(u32::to_ne_bytes)
    };
    match digits.len() {
        8 => word(0).map(IpAddr::from),
        32 => {
            let words = [word(0)?, word(1)?, word(2)?, word(3)?];
            let whole: [u8; 16] = words.concat().try_into().ok()?;
            Some(IpAddr::from(whole).to_canonical())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_the_kernel_names_an_address_a_port_and_a_state() {
        for (written, address) in [
            ("0100007F", "127.0.0.1"),
            ("00000000", "0.0.0.0"),
            ("00000000000000000000000000000000", "::"),
            ("B80D0120000000000000000007000000", "2001:db8::7"),
            ("0000000000000000FFFF00000100007F", "127.0.0.1"),
        ] {
            let line = format!("   0: {written}:1F90 0:0 0A 00000000:00000000 00:00000000");
            let address: IpAddr = address.parse().unwrap();
            assert_eq!(listener(&line), Some((address, 8080, "0A")));
        }
        for broken in [
            "",
            "   0:",
            "   0: 0100007F:1F90",
            "   0: 0100007F:XX 0:0 0A",
            "   0: 0100007:1F90 0:0 0A",
            "   0: 0100007X:1F90 0:0 0A",
        ] {
            assert_eq!(listener(broken), None, "{broken:?}");
        }
    }
}
