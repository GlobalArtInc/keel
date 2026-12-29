pub mod api;
mod cluster;
mod connect;
mod functions;
mod server;
mod words;

use keel::prelude::*;
use keel::sdk::NodeProduct;
use keel::sdk::system::{ContextExt, Texts};

use cluster::Cluster;
use server::Lookup;

const PRODUCT: &str = "containers";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_containers_server");

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers_server",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(AssistantRight::Read, &["containers.server.list"]);
    let cluster = Arc::new(Cluster::default());
    let opening = Arc::clone(&cluster);
    r.require::<dyn Texts>()
        .provide::<dyn api::Servers>(Arc::new(Lookup(Arc::clone(&cluster))))
        .contribute(NodeProduct::new(PRODUCT))
        .contribute(server::hold())
        .function(functions::list())
        .function(functions::options())
        .function(connect::create(&cluster))
        .function(connect::invite(&cluster))
        .function(connect::approve(&cluster))
        .function(connect::reject(&cluster))
        .function(functions::delete())
        .permission("containers.server.read", &[])
        .permission("containers.server.manage", &[])
        .section(
            MenuSection::new("containers/containers", "containers.server.menu", "boxes")
                .order(46)
                .own_menu(),
        )
        .menu(
            MenuNode::new("containers/containers/servers", "containers.server.list")
                .icon("server")
                .order(70),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move { opening.attach(&ctx) })
        .start(|ctx| async move {
            let now = ctx.require::<dyn Clock>()?.now();
            server::ensure_local(&ctx.db(), now).await
        });
    Ok(())
}
