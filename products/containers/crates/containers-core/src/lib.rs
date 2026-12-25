pub mod api;
mod component;
mod container;
mod entity;
mod image;
mod network;
mod registry;
mod text;
mod volume;

use keel::prelude::*;
use keel::sdk::system::Texts;

use container::Lookup;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_containers");

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["containers_server"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.require::<dyn Texts>()
        .provide::<dyn api::Projects>(Arc::new(Lookup))
        .function(container::list())
        .function(image::list())
        .function(volume::list())
        .function(network::list())
        .function(registry::list())
        .permission("containers.container.read", &[])
        .permission("containers.container.operate", &[])
        .permission("containers.container.manage", &[])
        .permission("containers.container.terminal", &[])
        .permission("containers.container.secrets", &[])
        .permission("containers.image.read", &[])
        .permission("containers.image.manage", &[])
        .permission("containers.volume.read", &[])
        .permission("containers.volume.manage", &[])
        .permission("containers.network.read", &[])
        .permission("containers.network.manage", &[])
        .permission("containers.registry.read", &[])
        .permission("containers.registry.manage", &[])
        .menu(
            MenuNode::new(
                "containers/containers/containers",
                "containers.container.list",
            )
            .icon("boxes")
            .order(10),
        )
        .menu(
            MenuNode::new("containers/containers/images", "containers.image.list")
                .icon("layers")
                .order(30),
        )
        .menu(
            MenuNode::new("containers/containers/volumes", "containers.volume.list")
                .icon("hard-drive")
                .order(40),
        )
        .menu(
            MenuNode::new("containers/containers/networks", "containers.network.list")
                .icon("network")
                .order(50),
        )
        .menu(
            MenuNode::new(
                "containers/containers/registries",
                "containers.registry.list",
            )
            .icon("store")
            .order(60),
        )
        .contribute(component::containers())
        .contribute(component::registries())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
