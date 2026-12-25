use std::net::{IpAddr, ToSocketAddrs};
use std::process::{Command, Stdio};

use keel_containers_agent::{BusyPorts, System};
use keel_containers_engine::Kind;
use keel_containers_rules::ports::Published;

const SYSTEMCTL: &str = "/usr/bin/systemctl";
const HTTPS: u16 = 443;
const PORTS_ARE_NOT_READY: &str = "the ports of containers are not guarded by this release yet";

pub(crate) struct Machine;

impl System for Machine {
    fn addresses_of(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let found = (host, HTTPS)
            .to_socket_addrs()
            .map_err(|error| error.to_string())?;
        Ok(found.map(|address| address.ip()).collect())
    }

    fn busy_ports(&self) -> Result<BusyPorts, String> {
        Err(PORTS_ARE_NOT_READY.to_owned())
    }

    fn guard_ports(&self, published: &[Published]) -> Result<(), String> {
        if published.is_empty() {
            Ok(())
        } else {
            Err(PORTS_ARE_NOT_READY.to_owned())
        }
    }

    fn restart_engine(&self, engine: Kind) -> Result<(), String> {
        let done = Command::new(SYSTEMCTL)
            .args(["restart", unit_of(engine)])
            .env_clear()
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("{SYSTEMCTL}: {error}"))?;
        if done.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{SYSTEMCTL}: {}: {}",
                done.status,
                String::from_utf8_lossy(&done.stderr).trim()
            ))
        }
    }
}

fn unit_of(engine: Kind) -> &'static str {
    match engine {
        Kind::Docker => "docker.service",
        Kind::Podman => "keel-podman.service",
    }
}
