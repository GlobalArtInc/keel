use std::net::IpAddr;

use keel_containers_engine::Kind;
use keel_containers_rules::ports::{Published, Taken};

#[derive(Clone, Debug, Default)]
pub struct BusyPorts {
    pub service: Vec<u16>,
    pub listening: Vec<Taken>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub address: IpAddr,
}

pub trait System: Send + Sync {
    fn addresses_of(&self, host: &str) -> Result<Vec<IpAddr>, String>;

    fn interfaces(&self) -> Result<Vec<Interface>, String> {
        Err("nobody reads the interfaces of the server".to_owned())
    }

    fn busy_ports(&self) -> Result<BusyPorts, String>;

    fn guard_ports(&self, published: &[Published], closed: &[Taken]) -> Result<(), String>;

    fn close_ports(&self, _closed: &[Taken], _lifted: &[Taken]) -> Result<(), String> {
        Err("nobody changes the closed ports alone".to_owned())
    }

    fn restart_engine(&self, engine: Kind) -> Result<(), String>;

    fn refresh_engine(&self, _engine: Kind) -> Result<(), String> {
        Err("nobody asks systemd to restart the engine".to_owned())
    }

    fn has_guards(&self) -> Result<bool, String> {
        Ok(false)
    }

    fn is_engine_on(&self, _engine: Kind) -> Result<bool, String> {
        Err("nobody asks systemd about the engine".to_owned())
    }

    fn restarts_at_boot(&self) -> Result<bool, String> {
        Err("nobody asks systemd about the restarts of Podman".to_owned())
    }

    fn is_podman_raising(&self) -> Result<bool, String> {
        Ok(false)
    }

    fn is_going_down(&self, _engine: Kind) -> Result<bool, String> {
        Ok(false)
    }

    fn policy_revision(&self) -> Result<Option<u64>, String> {
        Ok(None)
    }

    fn load_profile(&self, _text: &str) -> Result<(), String> {
        Err("nobody loads the profiles of AppArmor".to_owned())
    }
}
