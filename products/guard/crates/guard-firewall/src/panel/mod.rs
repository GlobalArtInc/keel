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

pub(crate) use access::shown;

const READ: &str = "guard.firewall.read";
const MANAGE: &str = "guard.firewall.manage";
const VIEW: &str = "guard.firewall";
const TITLE: &str = "guard.firewall.title";

pub(crate) fn register(r: &mut Registrar) {
    r.permission(READ, &[]).permission(MANAGE, &[]).view(
        VIEW,
        ViewSpec::new(Level::Admin).permission(READ).menu(
            MenuNode::new("monitor/firewall", VIEW)
                .label(TITLE)
                .icon("shield")
                .order(27),
        ),
    );
    for function in firewall::all().into_iter().chain(ports::all()) {
        r.function(function);
    }
}
