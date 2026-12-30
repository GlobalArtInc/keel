mod crontabs;
mod limits;
mod ops;
mod store;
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
    for op in ops::all() {
        r.contribute(op);
    }
    r.contribute(ops::leaving());
    Ok(())
}
