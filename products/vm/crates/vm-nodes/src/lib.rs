mod answer;
pub mod api;
mod cluster;
mod deletion;
mod directory;
mod functions;
mod node;
mod poll;
mod preparation;
mod problems;
mod record;
mod screen;
mod storage;
mod storage_prepared;
mod storage_state;
mod storages;

use keel::prelude::*;

use api::{AfterPoll, Clusters, NodeDirectory, Nodes, StorageHold};
use cluster::StoredClusters;
use directory::StoredNodes;
use poll::Station;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_vm_node");

pub static MODULE: ModuleDef = ModuleDef {
    id: "vm_node",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "cron", "notify"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let station = Arc::new(Station::default());
    let attached = Arc::clone(&station);
    let polled = Arc::clone(&station);
    r.provide::<dyn Clusters>(Arc::new(StoredClusters))
        .provide::<dyn NodeDirectory>(Arc::new(StoredNodes))
        .provide::<dyn Nodes>(Arc::clone(&station) as Arc<dyn Nodes>)
        .function(functions::list())
        .function(screen::get())
        .function(screen::check())
        .function(record::observe())
        .function(functions::cluster_list())
        .function(functions::cluster_get())
        .function(functions::cluster_edit())
        .function(functions::cluster_options())
        .function(storages::list())
        .function(storages::create(&station))
        .function(deletion::delete(&station))
        .function(deletion::finish(&station))
        .function(preparation::by_hand(&station))
        .function(preparation::tried())
        .function(storages::offered())
        .contribute(problems::source())
        .section(
            MenuSection::new("vm/machines", "vm.node.menu.machines", "monitor")
                .order(10)
                .own_menu(),
        )
        .section(
            MenuSection::new("vm/machines/cluster", "vm.node.menu.cluster", "server").order(20),
        )
        .menu(
            MenuNode::new("vm/machines/cluster/nodes", "vm.node.list")
                .icon("server")
                .order(10),
        )
        .menu(
            MenuNode::new("vm/machines/cluster/clusters", "vm.node.cluster.list")
                .icon("boxes")
                .order(20),
        )
        .menu(
            MenuNode::new("vm/machines/storages", "vm.node.storage.list")
                .icon("hard-drive")
                .order(50),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move { attached.attach(&ctx) })
        .ready(move |ctx| async move {
            polled.hold_with(ctx.contributions::<StorageHold>().cloned().collect())?;
            let tended = Arc::clone(&polled);
            let own = AfterPoll::new("vm.node.storage", move |told| {
                let station = Arc::clone(&tended);
                async move { station.tend(&told.node).await }
            });
            let subscribers: Vec<AfterPoll> = std::iter::once(own)
                .chain(ctx.contributions::<AfterPoll>().cloned())
                .collect();
            ctx.spawn(poll::run(polled, subscribers));
            Ok(())
        });
    Ok(())
}
