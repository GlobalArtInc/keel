mod duty;
mod folder;
mod key;
mod keys;
mod ops;
mod people;
mod roots;
mod sessions;
mod slices;
mod sshd;
#[cfg(test)]
mod tests;

use keel::prelude::*;
use keel::setup::Fault;

const CLASS: &str = "access";
const ERROR_ARGS: &str = "host.error.args";
const ERROR_CONFLICT: &str = "host.error.conflict";
const ERROR_IO: &str = "host.error.io";
const ERROR_NOT_FOUND: &str = "host.error.not_found";
const ERROR_POLICY: &str = "host.error.policy";
const ERROR_UNAVAILABLE: &str = "host.error.unavailable";

pub(crate) fn register(r: &mut Registrar) {
    let server = ops::Server::new();
    for op in server.ops() {
        r.contribute(op);
    }
    r.contribute(server.leaving());
    r.contribute(server.duty());
}

fn unfit(fault: Fault) -> AgentOpError {
    AgentOpError::new(ERROR_IO, fault.to_string())
}
