mod access;
mod firewall;
mod host;
mod ports;
mod refusal;
mod rows;
mod spans;
#[cfg(test)]
mod tests;
mod words;

use keel::prelude::*;

const READ: &str = "guard.firewall.read";
const MANAGE: &str = "guard.firewall.manage";

pub(crate) fn register(r: &mut Registrar) {
    r.permission(READ, &[]).permission(MANAGE, &[]);
    for function in firewall::all().into_iter().chain(ports::all()) {
        r.function(function);
    }
}
