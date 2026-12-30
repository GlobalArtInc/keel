mod access;
pub mod api;
mod audience;
mod check;
mod functions;
mod network;
mod viewer;

use keel::prelude::*;

use access::StoredNetworks;
use api::Networks;
use check::Watch;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_vm_network");

pub static MODULE: ModuleDef = ModuleDef {
    id: "vm_network",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["vm_node", "notify"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let networks = Arc::new(StoredNetworks::default());
    let attached = Arc::clone(&networks);
    let watch = Arc::new(Watch::default());
    let watching = Arc::clone(&watch);
    r.provide::<dyn Networks>(networks)
        .function(functions::list())
        .function(functions::get())
        .function(functions::create())
        .function(functions::edit())
        .function(functions::delete())
        .function(functions::options())
        .function(check::check())
        .contribute(check::source(watch))
        .section(
            MenuSection::new(
                "vm/machines/networks",
                "vm.network.menu.networks",
                "network",
            )
            .order(40),
        )
        .menu(
            MenuNode::new("vm/machines/networks/list", "vm.network.list")
                .icon("network")
                .order(10),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move {
            attached.attach(&ctx)?;
            watching.attach(&ctx)
        });
    Ok(())
}
