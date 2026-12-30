mod book;
mod crontabs;
mod duty;
mod folder;
mod limits;
mod ops;
mod panel;
mod results;
mod runs;
mod store;
mod systemd;
mod tasks;
pub mod when;

#[doc(hidden)]
pub use panel::{Keeper, stamped};

use keel::prelude::*;

const PRODUCT: &str = "panel";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_hosting_schedule");

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_schedule",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "hosting"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let server = ops::Server::new();
    for op in server.ops() {
        r.contribute(op);
    }
    r.contribute(server.leaving());
    r.contribute(server.duty());
    panel::register(r);
    Ok(())
}
