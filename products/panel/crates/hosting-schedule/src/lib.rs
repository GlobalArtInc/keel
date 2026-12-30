mod book;
mod crontabs;
mod duty;
mod folder;
mod limits;
mod ops;
mod results;
mod runs;
mod store;
mod systemd;
mod tasks;
pub mod when;

use keel::prelude::*;

const PRODUCT: &str = "panel";

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_schedule",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "hosting"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let server = ops::Server::new();
    for op in server.ops() {
        r.contribute(op);
    }
    r.contribute(server.leaving());
    r.contribute(server.duty());
    Ok(())
}
