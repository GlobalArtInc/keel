pub mod api;
mod card;
mod create;
mod disk;
pub mod history;
mod interface;
mod interface_address;
pub mod limits;
mod listing;
mod machine;
mod numbers;
pub mod operation;
mod placement;
pub mod secret;
mod seed;
mod state;
mod trash;
mod view;

use keel::prelude::*;
use keel_vm_agent::{Parts, checks, hold, operations};

const READ: &str = "vm.machine.read";
const MANAGE: &str = "vm.machine.manage";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_vm");

pub static MODULE: ModuleDef = ModuleDef {
    id: "vm",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[
        "host",
        "cron",
        "vm_node",
        "vm_network",
        "vm_address",
        "vm_image",
    ],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    for op in operations(Parts::of_host()) {
        r.contribute(op);
    }
    limits::register(r);
    r.contribute(hold());
    r.contribute(checks());
    r.before(create::CREATE, create::prepare);
    r.permission(READ, &[Level::User, Level::Reseller])
        .permission(MANAGE, &[Level::User, Level::Reseller])
        .function(listing::list())
        .function(listing::options())
        .function(listing::node_options())
        .function(card::get())
        .function(create::create())
        .function(history::events())
        .menu(
            MenuNode::new("vm/machines/machines", "vm.machine.list")
                .icon("monitor")
                .order(10),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
