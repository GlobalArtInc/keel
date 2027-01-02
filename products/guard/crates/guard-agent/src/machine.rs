use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU16;
use std::path::PathBuf;

use ipnet::IpNet;
use keel_guard_rules::foreign::Signs;
use keel_guard_rules::loaded::{self, Table};
use keel_guard_rules::rules::{Ftp, PortRange, Protocol};
use keel_guard_rules::table::TABLE;
use nix::ifaddrs::getifaddrs;
use nix::sys::socket::SockaddrStorage;
use serde::Deserialize;

use crate::bridges::{bridges, is_card};
use crate::process::{Process, processes};
use crate::programs::{Program, Programs};
use crate::routes::{Hop, hops};
use crate::seat::seat;
use crate::sockets::sockets;
use crate::system::{Connection, Facts, Interface, Listener, Release, Route, Seat, Ssh, System};

const OS_RELEASE: [&str; 2] = ["etc/os-release", "usr/lib/os-release"];
const BOOT: &str = "proc/sys/kernel/random/boot_id";
const OLD_TABLES: [&str; 2] = ["proc/net/ip_tables_names", "proc/net/ip6_tables_names"];
const OLD_FILTER: &str = "filter";
const EPHEMERAL: &str = "proc/sys/net/ipv4/ip_local_port_range";
const UFW: &str = "etc/ufw/ufw.conf";
const PANEL_CONFIG: &str = "etc/keel/config.yaml";
pub(crate) const FTP_CONFIG: &str = "etc/vsftpd.conf";
pub(crate) const NOTHING: &str = "Error: No such file or directory";
const PANEL: &str = "keel.service";
const SSH_SERVICE: &str = "ssh.service";
const SSH_SOCKET: &str = "ssh.socket";
const DROPBEAR: &str = "usr/sbin/dropbear";
const DROPBEAR_SERVICE: &str = "dropbear.service";
const FIREWALLD: &str = "firewalld.service";
const ENGINE_PROXIES: [&str; 2] = ["docker-proxy", "conmon"];
const NODES_PORT: u16 = 1501;

type Ports = BTreeSet<NonZeroU16>;

#[derive(Clone, Debug)]
pub struct Machine {
    pub(crate) base: PathBuf,
    pub(crate) programs: Programs,
}

#[derive(Deserialize)]
struct PanelConfig {
    cluster: Option<ClusterConfig>,
}

#[derive(Deserialize)]
struct ClusterConfig {
    listen: Option<SocketAddr>,
}

impl Default for Machine {
    fn default() -> Self {
        Self::under("/")
    }
}

impl Machine {
    pub fn under(base: impl Into<PathBuf>) -> Self {
        let base = base.into();
        Self {
            programs: Programs::under(base.clone()),
            base,
        }
    }

    pub(crate) fn read(&self, path: &str) -> Result<Option<String>, String> {
        match fs::read_to_string(self.base.join(path)) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("/{path}: {error}")),
        }
    }

    pub(crate) fn nft(&self, args: &[&str], input: &str) -> Result<String, String> {
        self.programs.run(Program::Nft, args, input)?.whole()
    }

    pub(crate) fn unit_says(&self, question: &str, unit: &str) -> Result<String, String> {
        let answer = self
            .programs
            .run(Program::Systemctl, &[question, unit], "")?;
        match answer.out.trim() {
            "" => Err(format!(
                "systemctl {question} {unit} says nothing: {}",
                answer.err.trim()
            )),
            said => Ok(said.to_owned()),
        }
    }

    fn has_firewalld(&self) -> Result<bool, String> {
        let is_active = match self.unit_says("is-active", FIREWALLD)?.as_str() {
            "active" | "activating" | "reloading" | "deactivating" => true,
            "inactive" | "failed" => false,
            said => return Err(format!("the state of {FIREWALLD} is {said}")),
        };
        let is_enabled = match self.unit_says("is-enabled", FIREWALLD)?.as_str() {
            "enabled" | "enabled-runtime" => true,
            "disabled" | "masked" | "masked-runtime" | "not-found" => false,
            said => return Err(format!("the state of {FIREWALLD} is {said}")),
        };
        Ok(is_active || is_enabled)
    }

    fn ssh_socket(&self) -> Result<Option<Ports>, String> {
        let args = ["show", SSH_SOCKET, "--property=ActiveState,Listen"];
        let answer = self.programs.run(Program::Systemctl, &args, "")?.whole()?;
        let mut is_active = None;
        let mut ports = Ports::new();
        for line in answer.lines() {
            if let Some(state) = line.strip_prefix("ActiveState=") {
                is_active = Some(state == "active");
            } else if let Some(listen) = line.strip_prefix("Listen=") {
                let words: Vec<&str> = listen.split_ascii_whitespace().collect();
                let streams = words.windows(2).filter(|pair| pair[1] == "(Stream)");
                ports.extend(streams.filter_map(|pair| port_of(pair[0])));
            }
        }
        match is_active {
            Some(true) => Ok(Some(ports)),
            Some(false) => Ok(None),
            None => Err(format!("systemctl does not say the state of {SSH_SOCKET}")),
        }
    }

    fn ssh_settings(&self) -> Result<Ports, String> {
        let answer = self.programs.run(Program::Sshd, &["-T"], "")?.whole()?;
        let named = |name: &str| {
            answer
                .lines()
                .filter_map(|line| line.strip_prefix(name))
                .filter_map(port_of)
                .collect::<Ports>()
        };
        let listened = named("listenaddress ");
        Ok(if listened.is_empty() {
            named("port ")
        } else {
            listened
        })
    }

    fn ssh(
        &self,
        processes: &[Process],
        listening: impl Fn(&Process) -> Ports,
    ) -> Result<Ssh, String> {
        let running = |program: &str, unit: &str| {
            let running = processes
                .iter()
                .filter(|process| process.runs(&self.base, program, unit));
            running.map(&listening).reduce(|one, other| &one | &other)
        };
        let is_installed = self.base.join(Program::Sshd.path()).exists();
        let sshd = running(Program::Sshd.path(), SSH_SERVICE);
        let mut ssh = Ssh {
            is_installed,
            is_running: sshd.is_some(),
            is_unheard: false,
            ports: sshd.unwrap_or_default(),
        };
        if let Some(ports) = self.ssh_socket()? {
            ssh.is_running = true;
            ssh.ports.extend(ports);
        }
        if is_installed {
            match self.ssh_settings() {
                Ok(ports) => ssh.ports.extend(ports),
                Err(reason) => tracing::warn!(%reason, "the settings of sshd are not read"),
            }
        }
        ssh.is_unheard = ssh.is_running && ssh.ports.is_empty();
        ssh.is_installed |= self.base.join(DROPBEAR).exists();
        if let Some(ports) = running(DROPBEAR, DROPBEAR_SERVICE) {
            ssh.is_running = true;
            ssh.is_unheard |= ports.is_empty();
            ssh.ports.extend(ports);
        }
        Ok(ssh)
    }

    fn nodes_port(&self) -> Result<u16, String> {
        let text = self
            .read(PANEL_CONFIG)?
            .ok_or_else(|| format!("/{PANEL_CONFIG} does not exist, and the panel runs"))?;
        let config: PanelConfig = serde_yaml_ng::from_str(&text).map_err(|error| {
            let line = error.location().map_or(0, |place| place.line());
            format!("/{PANEL_CONFIG} is not understood at line {line}")
        })?;
        let listen = config.cluster.and_then(|cluster| cluster.listen);
        Ok(listen.map_or(NODES_PORT, |listen| listen.port()))
    }

    fn ftp(&self) -> Result<(Ftp, bool), String> {
        let Some(text) = self.read(FTP_CONFIG)? else {
            return Ok((Ftp::default(), false));
        };
        let settings: BTreeMap<&str, &str> = text
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.trim(), value.trim()))
            .collect();
        let is_on = |name: &str, otherwise: bool| {
            settings.get(name).map_or(otherwise, |value| {
                ["yes", "true", "1"].contains(&value.to_ascii_lowercase().as_str())
            })
        };
        let port = |name: &str| settings.get(name)?.parse::<u16>().ok();
        let passive = port("pasv_min_port")
            .zip(port("pasv_max_port"))
            .and_then(|(from, to)| PortRange::new(from, to).ok());
        let helper = is_on("pasv_enable", true) && passive.is_none();
        Ok((Ftp { passive, helper }, is_on("ssl_enable", false)))
    }

    fn routes(&self, hops: &[Hop]) -> Result<Vec<Route>, String> {
        let mut cards = BTreeMap::new();
        for hop in hops {
            if let Entry::Vacant(place) = cards.entry(hop.interface.as_str()) {
                place.insert(is_card(&self.base, &hop.interface)?);
            }
        }
        let routes = hops.iter().map(|hop| Route {
            network: hop.network,
            is_card: cards.get(hop.interface.as_str()) == Some(&true),
        });
        Ok(routes.collect())
    }

    fn ephemeral(&self) -> Result<(u16, u16), String> {
        let text = self
            .read(EPHEMERAL)?
            .ok_or_else(|| format!("/{EPHEMERAL} does not exist"))?;
        let mut ends = text.split_ascii_whitespace().map(str::parse);
        match (ends.next(), ends.next()) {
            (Some(Ok(from)), Some(Ok(to))) => Ok((from, to)),
            _ => Err(format!("/{EPHEMERAL} is not understood")),
        }
    }
}

impl System for Machine {
    fn release(&self) -> Result<Release, String> {
        let mut text = None;
        for path in OS_RELEASE {
            if text.is_none() {
                text = self.read(path)?;
            }
        }
        let text = text.ok_or("the system does not name itself")?;
        let field = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                .map(|value| value.trim().trim_matches(['"', '\'']).to_owned())
                .unwrap_or_default()
        };
        Ok(Release {
            id: field("ID"),
            version: field("VERSION_ID"),
            name: field("PRETTY_NAME"),
        })
    }

    fn boot(&self) -> Result<String, String> {
        self.read(BOOT)?
            .map(|boot| boot.trim().to_owned())
            .filter(|boot| !boot.is_empty())
            .ok_or_else(|| format!("/{BOOT} is empty"))
    }

    fn table(&self) -> Result<Table, String> {
        let args = ["-j", "list", "table", "inet", TABLE];
        let answer = self.programs.run(Program::Nft, &args, "")?;
        if !answer.is_success() && answer.err.starts_with(NOTHING) && answer.err.contains(TABLE) {
            return Ok(Table::Absent);
        }
        loaded::read(&answer.whole()?).map_err(|error| error.to_string())
    }

    fn ruleset(&self) -> Result<String, String> {
        self.nft(&["-j", "list", "ruleset"], "")
    }

    fn check(&self, text: &str) -> Result<(), String> {
        self.nft(&["-c", "-f", "-"], text).map(drop)
    }

    fn load(&self, text: &str) -> Result<(), String> {
        self.nft(&["-f", "-"], text).map(drop)
    }

    fn signs(&self) -> Result<Signs, String> {
        let ufw = self.read(UFW)?.is_some_and(|text| {
            text.lines()
                .filter_map(|line| line.trim().strip_prefix("ENABLED="))
                .any(|value| !value.trim_matches(['"', '\'']).eq_ignore_ascii_case("no"))
        });
        let mut old_tables = false;
        for path in OLD_TABLES {
            let names = self.read(path)?.unwrap_or_default();
            old_tables |= names.lines().any(|name| name.trim() == OLD_FILTER);
        }
        Ok(Signs {
            ufw,
            firewalld: self.has_firewalld()?,
            old_tables,
        })
    }

    fn facts(&self) -> Result<Facts, String> {
        let sockets = sockets(&self.base)?;
        let processes = processes(&self.base)?;
        let (from, to) = self.ephemeral()?;
        let mut owners: BTreeMap<u64, Vec<&Process>> = BTreeMap::new();
        for process in &processes {
            for inode in &process.sockets {
                owners.entry(*inode).or_default().push(process);
            }
        }
        let mut listeners = Vec::new();
        for socket in sockets.iter().filter(|socket| socket.is_listening()) {
            let Some(port) = NonZeroU16::new(socket.local.port()) else {
                continue;
            };
            let owners = owners.get(&socket.inode).map_or(&[][..], Vec::as_slice);
            let is_asking = socket.protocol == Protocol::Udp && (from..=to).contains(&port.get());
            listeners.push(Listener {
                protocol: socket.protocol,
                address: socket.local.ip(),
                port,
                program: owners.first().map(|owner| owner.program()),
                unit: owners.first().and_then(|owner| owner.unit()),
                is_container: owners
                    .iter()
                    .any(|owner| owner.is_root() && owner.is_named(&ENGINE_PROXIES)),
                is_own_request: is_asking && !owners.is_empty(),
            });
        }
        let listening = |process: &Process| -> Ports {
            sockets
                .iter()
                .filter(|socket| socket.protocol == Protocol::Tcp && socket.is_listening())
                .filter(|socket| process.sockets.contains(&socket.inode))
                .filter_map(|socket| NonZeroU16::new(socket.local.port()))
                .collect()
        };
        let ssh = self.ssh(&processes, listening)?;
        let mut panel: Ports = processes
            .iter()
            .filter(|process| process.is_in_unit(PANEL))
            .flat_map(listening)
            .collect();
        let mut nodes = Ports::new();
        if !panel.is_empty() {
            let port = self.nodes_port()?;
            nodes = panel
                .iter()
                .copied()
                .filter(|found| found.get() == port)
                .collect();
            panel.retain(|found| found.get() != port);
        }
        let connections = sockets.iter().filter(|socket| socket.is_connected());
        let (ftp, is_ftp_encrypted) = self.ftp()?;
        let hops = hops(&self.base)?;
        Ok(Facts {
            listeners,
            connections: connections
                .map(|socket| Connection {
                    port: socket.local.port(),
                    peer: socket.peer,
                })
                .collect(),
            ssh,
            panel,
            nodes,
            interfaces: interfaces()?,
            routes: self.routes(&hops)?,
            bridges: bridges(&self.base, &hops)?,
            ftp,
            is_ftp_encrypted,
        })
    }

    fn seat(&self, pid: u32) -> Result<Seat, String> {
        seat(&self.base, &self.programs, pid)
    }
}

pub(crate) fn interfaces() -> Result<Vec<Interface>, String> {
    let found = getifaddrs().map_err(|error| format!("getifaddrs: {error}"))?;
    found
        .filter_map(|one| {
            let address = ip_of(one.address.as_ref()?)?;
            let prefix = one
                .netmask
                .as_ref()
                .and_then(ip_of)
                .and_then(|mask| ipnet::ip_mask_to_prefix(mask).ok())
                .unwrap_or(if address.is_ipv4() { 32 } else { 128 });
            let network = IpNet::new(address, prefix).map_err(|error| error.to_string());
            Some(network.map(|network| Interface {
                name: one.interface_name,
                network,
            }))
        })
        .collect()
}

fn ip_of(address: &SockaddrStorage) -> Option<IpAddr> {
    let four = address.as_sockaddr_in().map(|four| four.ip().into());
    four.or_else(|| address.as_sockaddr_in6().map(|six| six.ip().into()))
}

fn port_of(address: &str) -> Option<NonZeroU16> {
    let address = address.trim();
    let port = address.rsplit_once(':').map_or(address, |(_, port)| port);
    port.parse().ok()
}
