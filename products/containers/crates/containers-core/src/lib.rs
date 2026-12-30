mod actions;
pub mod api;
mod beside;
mod busy;
mod clean;
mod component;
mod container;
mod create;
mod entity;
mod files;
mod image;
mod jobs;
mod kept;
mod known;
mod logs;
mod network;
mod offers;
mod operation;
mod ops;
mod page;
mod poll;
mod ports;
mod reach;
mod read;
mod registry;
mod store;
mod subject;
mod terminal;
mod terminal_relay;
mod terminal_wire;
mod text;
mod volume;
mod wire;
mod words;

use keel::prelude::*;
use keel::sdk::system::{Caller, PermissionCatalogue, SecretCipher, TaskRunner, Texts};
use keel_containers_servers::api::Servers;
use keel_host::api::HostExecutor;
use keel_system::cron::api::Scheduler;
use keel_system::tasks::api::Drain;

use container::Lookup;
use poll::Poller;
use registry::change;
use registry::keep::Kept;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_containers");

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["containers_server", "cron", "host", "task"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(
        AssistantRight::Read,
        &[
            "containers.container.list",
            "containers.image.list",
            "containers.network.list",
            "containers.volume.list",
        ],
    );
    r.for_assistants(
        AssistantRight::Change,
        &[actions::START, actions::STOP, actions::RESTART],
    );
    r.steps_for_assistants(&[operation::RUN, operation::CLOSE, poll::POLLED]);
    let poller = Arc::new(Poller::default());
    let started = Arc::clone(&poller);
    let watching = Arc::clone(&poller);
    for op in ops::all() {
        r.contribute(op);
    }
    for action in actions::all() {
        r.function(action);
    }
    for function in ports::all().into_iter().chain(files::all()) {
        r.function(function);
    }
    let kept = Arc::new(Kept::default());
    let opening = Arc::clone(&kept);
    r.require::<dyn Texts>()
        .require::<dyn Caller>()
        .require::<dyn HostExecutor>()
        .require::<dyn PermissionCatalogue>()
        .require::<dyn api::Publications>()
        .require::<dyn SecretCipher>()
        .require::<dyn Servers>()
        .require::<dyn TaskRunner>()
        .require::<Scheduler>()
        .require::<Drain>()
        .provide::<dyn api::Projects>(Arc::new(Lookup))
        .provide::<dyn api::Registries>(kept)
        .attach(move |ctx| async move { opening.attach(&ctx) })
        .function(container::list())
        .function(create::create())
        .function(page::get())
        .function(image::list())
        .function(volume::list())
        .function(network::list())
        .function(network::options())
        .function(registry::list())
        .function(operation::run(&poller))
        .function(operation::closed())
        .function(poll::polled())
        .function(registry::get())
        .function(change::create())
        .function(change::update())
        .function(change::delete())
        .function(change::check())
        .before(actions::UPDATE, actions::look_at_the_ports)
        .before(actions::REVERT, actions::look_back)
        .before(ports::ADD, ports::look_at_the_container)
        .before(ports::EDIT, ports::look_at_the_port)
        .before(ports::OPEN, ports::look_at_the_addresses)
        .before(ports::CLOSE, ports::look_at_the_port)
        .before(ports::REMOVE, ports::look_at_the_port)
        .before(files::ADD, files::look_at_the_container)
        .before(files::EDIT, files::look_at_the_content)
        .before(files::REMOVE, files::look_at_the_file)
        .before(change::CREATE, change::probe_create)
        .before(change::UPDATE, change::probe_update)
        .before(change::CHECK, change::probe_check)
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
            .order(60)
            .divided(),
        )
        .contribute(component::containers())
        .contribute(component::registries())
        .contribute(poller.job())
        .contribute(busy::hold())
        .contribute(kept::hold())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .start(move |ctx| async move { started.attach(&ctx) })
        .ready(move |ctx| async move {
            ctx.spawn(poll::first(ctx.require::<Scheduler>()?));
            let caller = ctx.require::<dyn Caller>()?;
            ctx.spawn(watching.watch(ctx.clone(), caller));
            Ok(())
        });
    logs::register(r);
    terminal::register(r);
    Ok(())
}
