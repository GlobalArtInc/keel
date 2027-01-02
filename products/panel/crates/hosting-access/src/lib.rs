mod agent;
pub mod rules;

use keel::prelude::*;

const PRODUCT: &str = "panel";

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_access",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "hosting"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    agent::register(r);
    Ok(())
}
