mod address;
mod addresses;
pub mod api;
mod lease;
mod pool;
mod pools;
mod service;
mod store;
mod subnet;
mod viewer;

use keel::prelude::*;
use keel_system::cron::api::CronJob;

use api::Addresses;
use service::StoredAddresses;

const EVERY_HOUR: &str = "17 * * * *";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_vm_address");

pub static MODULE: ModuleDef = ModuleDef {
    id: "vm_address",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["vm_network", "cron"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let addresses = Arc::new(StoredAddresses::default());
    let attached = Arc::clone(&addresses);
    r.provide::<dyn Addresses>(addresses)
        .function(pools::list())
        .function(pools::get())
        .function(pools::create())
        .function(pools::edit())
        .function(pools::delete())
        .function(pools::options())
        .function(addresses::list())
        .function(addresses::reserve())
        .function(addresses::release())
        .function(addresses::block())
        .function(addresses::history())
        .function(addresses::expire())
        .contribute(CronJob::new(
            addresses::EXPIRE,
            EVERY_HOUR,
            |run| async move { run.invoke(addresses::EXPIRE, json!({})).await.map(drop) },
        ))
        .contribute(AccountLifecycle::new().on_delete(addresses::forget_account))
        .menu(
            MenuNode::new("vm/machines/networks/pools", "vm.address.pool.list")
                .icon("hash")
                .order(20),
        )
        .menu(
            MenuNode::new("vm/machines/networks/addresses", "vm.address.list")
                .icon("list")
                .order(30),
        )
        .menu(
            MenuNode::new("vm/machines/networks/history", "vm.address.history")
                .icon("history")
                .order(40),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move { attached.attach(&ctx) });
    Ok(())
}
