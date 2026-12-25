mod check;
mod component;
mod draft;
mod entity;
mod given;
mod refusal;
mod stack;
mod stored;

use keel::prelude::*;
use keel::sdk::system::SecretCipher;
use keel_containers_core::api::Projects;
use keel_containers_servers::api::Servers;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_containers_stack");

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers_stack",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["containers_server", "containers"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.require::<dyn Projects>()
        .require::<dyn Servers>()
        .require::<dyn SecretCipher>()
        .function(stack::list())
        .function(draft::check())
        .function(draft::save())
        .before(draft::SAVE, draft::look)
        .function(draft::get())
        .function(draft::delete())
        .permission("containers.stack.read", &[])
        .permission("containers.stack.manage", &[])
        .menu(
            MenuNode::new("containers/containers/stacks", "containers.stack.list")
                .icon("blocks")
                .order(20),
        )
        .contribute(component::definition())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
