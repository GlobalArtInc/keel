mod actions;
mod check;
mod component;
mod deeds;
mod draft;
mod entity;
mod given;
mod ledger;
mod opens;
mod page;
mod ready;
mod refusal;
mod sight;
mod spec;
mod stack;
mod state;
mod stored;
mod websites;

use keel::prelude::*;
use keel::sdk::system::{SecretCipher, Texts};
use keel_containers_core::api::{Projects, Publications, StackLedger};
use keel_containers_servers::api::Servers;

use ledger::Ledger;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_containers_stack");

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers_stack",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["containers_server", "containers", "containers_publication"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(AssistantRight::Read, &["containers.stack.list"]);
    let ledger = Arc::new(Ledger::default());
    let opening = Arc::clone(&ledger);
    r.require::<dyn Projects>()
        .require::<dyn Publications>()
        .require::<dyn Servers>()
        .require::<dyn SecretCipher>()
        .require::<dyn Texts>()
        .provide::<dyn StackLedger>(ledger)
        .attach(move |ctx| async move { opening.attach(&ctx) })
        .function(stack::list())
        .function(draft::check())
        .function(draft::save())
        .before(draft::SAVE, draft::look)
        .function(page::get())
        .function(page::plan())
        .function(draft::delete())
        .function(actions::apply())
        .function(actions::start())
        .function(actions::stop())
        .function(actions::restart())
        .function(actions::remove())
        .function(actions::remove_preview())
        .permission("containers.stack.read", &[])
        .permission("containers.stack.manage", &[])
        .menu(
            MenuNode::new("containers/containers/stacks", "containers.stack.list")
                .icon("blocks")
                .order(20),
        )
        .contribute(component::definition())
        .contribute(stack::hold())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
