mod duty;
mod ops;
mod panel;
mod policy;
mod problems;
mod told;
#[cfg(test)]
mod world;

use keel::prelude::*;
use keel_guard_agent::{Guard, Machine};
use keel_host::api::HostExecutor;
use keel_system::cluster::api::ClusterNodes;

use duty::Watch;
use problems::Eye;

pub use keel_system::cluster::MODULE as CLUSTER;
pub use ops::State;
pub use policy::{Firewall, Policy, PolicyError};

pub const ID: &str = "guard";

pub static MODULE: ModuleDef = ModuleDef {
    id: ID,
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["cluster", "host", "notify"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let watch = Arc::new(Watch::default());
    let guards = |always_from| Guard::new(Machine::default(), always_from);
    for op in ops::all(guards, &watch) {
        r.contribute(op);
    }
    r.i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    panel::register(r);
    let eye = Arc::new(Eye::default());
    let started = Arc::clone(&eye);
    r.require::<dyn HostExecutor>()
        .require::<dyn ClusterNodes>()
        .contribute(duty::tend(guards, watch))
        .contribute(problems::source(eye))
        .start(move |ctx| async move { started.attach(&ctx) });
    Ok(())
}
