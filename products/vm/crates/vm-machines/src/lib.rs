pub mod api;
mod card;
mod choices;
mod close;
mod config;
mod create;
mod disk;
mod drive;
mod falls;
mod form;
pub mod history;
mod interface;
mod interface_address;
pub mod limits;
mod listing;
mod machine;
mod numbers;
pub mod operation;
mod placement;
mod power;
mod record;
mod run;
mod seal;
pub mod secret;
mod seed;
mod state;
mod trash;
mod view;

use keel::prelude::*;
use keel_vm_agent::{Parts, checks, hold, operations};
use keel_vm_nodes::api::AfterPoll;

use api::Machines;
use config::MachineConfig;
use drive::Operations;
use seal::StoredMachines;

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
    r.contribute(hold());
    r.contribute(checks());
    r.before(create::CREATE, create::prepare);
    r.contribute(ConfigSection::new::<MachineConfig>(config::SECTION));
    r.contribute(AfterPoll::new("vm.machine", move |polled| {
        let operations = Arc::clone(&tended);
        async move {
            let tended = run::look(&operations, polled.node).await;
            if let Err(error) = seal::look(&operations, polled.node).await {
                tracing::error!(node = %polled.node, error = %error, "the settings disks that hold secrets are not dealt with, the next look at the node tries again");
            }
            tended
        }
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
        .function(power::stop())
        .function(history::events())
        .function(record::change())
        .function(run::run(going))
        .function(run::tend())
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
