mod facts;
mod firewall;
mod host;
mod hypervisor;
mod images;
mod jobs;
mod locks;
mod node;
mod qemu_img;
mod volumes;

use std::sync::{Mutex, MutexGuard, PoisonError};

pub use facts::{FakeFacts, NodeFacts};
pub use firewall::{FakeBridges, FakeFirewall, FakeNeighbours};
pub use host::HOST;
pub use hypervisor::{FakeHypervisor, HypervisorCall};
pub use images::FakeImage;
pub use jobs::FakeJobs;
pub use node::{Break, FakeNode};
#[cfg(test)]
pub(crate) use qemu_img::WithQemuImg;
pub use qemu_img::blank_disk;
pub use volumes::FakeVolumes;
#[cfg(test)]
pub(crate) use volumes::new_directory;

fn held<T>(table: &Mutex<T>) -> MutexGuard<'_, T> {
    table.lock().unwrap_or_else(PoisonError::into_inner)
}
