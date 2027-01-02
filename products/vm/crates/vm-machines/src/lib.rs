pub mod api;
mod autostart;
mod card;
mod choices;
mod close;
mod config;
mod create;
mod delete;
mod disk;
mod drive;
mod falls;
mod form;
pub mod history;
mod interface;
mod interface_address;
mod inventory;
mod lifecycle;
pub mod limits;
mod listing;
mod machine;
mod numbers;
mod observe;
pub mod operation;
mod placement;
mod power;
mod protect;
mod record;
mod resize;
mod run;
mod seal;
pub mod secret;
mod seed;
mod state;
mod trash;
mod view;

use keel::prelude::*;
use keel_vm_agent::{Parts, checks, hold, operations};
use keel_vm_nodes::api::{AfterPoll, Polled};

use api::Machines;
use config::MachineConfig;
use drive::Operations;
use inventory::Inventory;
use seal::StoredMachines;

const READ: &str = "vm.machine.read";
const MANAGE: &str = "vm.machine.manage";
const ACCOUNT_DELETE: &str = "keel.account.delete";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_vm");

pub static MODULE: ModuleDef = ModuleDef {
    id: "vm",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[
        "host",
        "cron",
        "task",
        "vm_node",
        "vm_network",
        "vm_address",
        "vm_image",
    ],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let going = Arc::new(Operations::default());
    let (tended, attached) = (Arc::clone(&going), Arc::clone(&going));
    let sealing = Arc::clone(&going);
    for op in operations(Parts::of_host()) {
        r.contribute(op);
    }
    limits::register(r);
    r.contribute(lifecycle::contribution());
    r.contribute(hold());
    r.contribute(checks());
    r.before(create::CREATE, create::prepare);
    r.within(ACCOUNT_DELETE, lifecycle::refuse_protected);
    r.contribute(ConfigSection::new::<MachineConfig>(config::SECTION));
    r.contribute(AfterPoll::new("vm.machine", move |polled| {
        let operations = Arc::clone(&tended);
        async move { looked(&operations, &polled).await }
    }));
    r.provide::<dyn Machines>(Arc::new(StoredMachines));
    r.permission(READ, &[Level::User, Level::Reseller])
        .permission(MANAGE, &[Level::User, Level::Reseller])
        .function(listing::list())
        .function(listing::options())
        .function(listing::node_options())
        .function(card::get())
        .function(create::create())
        .function(form::form())
        .function(choices::networks())
        .function(choices::pools())
        .function(choices::images())
        .function(choices::storages())
        .function(close::cancel())
        .function(power::start())
        .function(power::shutdown())
        .function(power::restart())
        .function(power::preview())
        .function(power::stop())
        .function(resize::size())
        .function(resize::edit())
        .function(resize::grow())
        .function(protect::protect())
        .function(delete::delete())
        .function(delete::preview())
        .function(history::events())
        .function(record::change())
        .function(run::run(going))
        .function(run::tend())
        .function(observe::observe())
        .function(autostart::autostart())
        .function(seal::seal(sealing))
        .function(seal::tend())
        .function(seal::done())
        .menu(
            MenuNode::new("vm/machines/machines", "vm.machine.list")
                .icon("monitor")
                .order(10),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move { attached.attach(&ctx) });
    Ok(())
}

async fn looked(operations: &Operations, polled: &Polled) -> Result<()> {
    let node = polled.node;
    let tended = run::look(operations, node).await;
    let links = operations.links()?;
    let mut inventory = Inventory::of(links, node);
    if let Err(error) = observe::look(links, polled, &mut inventory).await {
        tracing::error!(%node, error = %error, "what the node says of its machines is not dealt with, the next look at the node tries again");
    }
    if let Err(error) = autostart::look(links, polled, &mut inventory).await {
        tracing::error!(%node, error = %error, "the machines that are off since the node was started again are not started, the next look at the node tries again");
    }
    if let Err(error) = seal::look(links, node, &mut inventory).await {
        tracing::error!(%node, error = %error, "the settings disks that hold secrets are not dealt with, the next look at the node tries again");
    }
    tended
}
