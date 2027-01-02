#![forbid(unsafe_code)]

mod bridges;
pub mod checks;
pub mod errors;
pub mod facts;
pub mod fetch;
mod files;
pub mod firewall;
#[cfg(all(test, target_os = "linux", feature = "testing"))]
mod firewall_stand;
#[cfg(any(target_os = "linux", test))]
mod frames;
pub mod going_down;
mod held;
pub mod hypervisor;
mod id;
pub mod images;
pub mod ledger;
mod libvirt;
mod mac;
pub mod neighbours;
mod nft;
pub mod ops;
mod packets;
#[cfg(target_os = "linux")]
mod pairs;
pub mod policy;
mod programs;
pub mod records;
mod remains;
#[cfg(test)]
mod scope;
mod seen;
pub mod spec;
#[cfg(feature = "testing")]
pub mod testing;
mod volumes;
mod xml;

use std::sync::Arc;

use keel::prelude::AgentOp;

use facts::{Facts, LinuxFacts};
use hypervisor::Connect;
use ledger::AtWork;
use ops::{disk, image, machine, net, seed};

pub use checks::checks;
pub use held::hold;
pub use id::{MachineId, job_id};
pub use mac::Mac;

pub mod names {
    pub const HOST_PROBE: &str = "vm.host.probe";
    pub const HOST_INVENTORY: &str = "vm.host.inventory";
    pub const MACHINE_PUT: &str = "vm.machine.put";
    pub const MACHINE_QUARANTINE: &str = "vm.machine.quarantine";
    pub const MACHINE_FORGET: &str = "vm.machine.forget";
    pub const MACHINE_START: &str = "vm.machine.start";
    pub const MACHINE_SHUTDOWN: &str = "vm.machine.shutdown";
    pub const MACHINE_STOP: &str = "vm.machine.stop";
    pub const MACHINE_RESET: &str = "vm.machine.reset";
    pub const MACHINE_REBOOT: &str = "vm.machine.reboot";
    pub const MACHINE_RESUME: &str = "vm.machine.resume";
    pub const NET_APPLY: &str = "vm.net.apply";
    pub const NET_DROP: &str = "vm.net.drop";
    pub const NET_CHECK: &str = "vm.net.check";
    pub const DISK_CREATE: &str = "vm.disk.create";
    pub const DISK_GROW: &str = "vm.disk.grow";
    pub const DISK_TRASH: &str = "vm.disk.trash";
    pub const DISK_USAGE: &str = "vm.disk.usage";
    pub const SEED_WRITE: &str = "vm.seed.write";
    pub const SET_MAKE: &str = "vm.set.make";
    pub const SET_SWITCH: &str = "vm.set.switch";
    pub const SET_DROP: &str = "vm.set.drop";
    pub const STORAGE_PREPARE: &str = "vm.storage.prepare";
    pub const JOB_START: &str = "vm.job.start";
    pub const JOB_STATUS: &str = "vm.job.status";
    pub const JOB_CANCEL: &str = "vm.job.cancel";
    pub const JOB_LIST: &str = "vm.job.list";
    pub const IMAGE_PUBLISH: &str = "vm.image.publish";
    pub const IMAGE_DROP: &str = "vm.image.drop";
    pub const IMAGE_LIST: &str = "vm.image.list";
}

#[derive(Clone)]
pub struct Parts {
    pub hypervisor: Connect,
    pub facts: Arc<dyn Facts>,
    pub machine: machine::Ports,
    pub disk: disk::Ports,
    pub seed: seed::Ports,
    pub image: image::Ports,
    pub net: net::Ports,
    pub at_work: AtWork,
}

impl Parts {
    pub fn of_host() -> Self {
        Self {
            machine: machine::Ports::of_host(),
            disk: disk::Ports::of_host(),
            net: net::Ports::of_host(),
            ..Self::new(Arc::new(libvirt::connect), Arc::new(LinuxFacts::new("/")))
        }
    }

    pub fn new(hypervisor: Connect, facts: Arc<dyn Facts>) -> Self {
        Self {
            hypervisor,
            facts,
            machine: machine::Ports::default(),
            disk: disk::Ports::default(),
            seed: seed::Ports::default(),
            image: image::Ports::default(),
            net: net::Ports::default(),
            at_work: AtWork::default(),
        }
    }
}

pub fn operations(parts: Parts) -> Vec<AgentOp> {
    ops::operations(&parts)
}
