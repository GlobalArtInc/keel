mod access;
mod advance;
mod check;
mod clearing;
mod entity;
mod fault;
mod fields;
mod install;
mod kept;
mod machine;
mod manifest;
mod offer;
mod password;
mod place;
mod remove;
mod retry;
mod run;
mod secrets;
mod shelf;
mod shipped;
mod sweep;
mod task;
mod undo;
mod view;
mod words;

use keel::prelude::*;
use keel::sdk::ServerAddresses;
use keel::sdk::system::{self, Caller, PermissionCatalogue, SecretCipher, TaskRunner};
use keel_containers_publish::api::Websites;
use keel_containers_servers::api::Servers;
use keel_host::api::HostExecutor;
use keel_system::tasks::api::Drain;

pub use check::{Texts, read, sum};
pub use fault::Fault;
pub use manifest::{
    App, AppFile, Backup, Category, Field, FieldKind, Memory, Origin, Publish, Skipped, Update,
    Variable,
};
pub use shipped::{Broken, Catalog, catalog};

use shelf::Shelf;
use sweep::Sweeper;

pub(crate) const READ: &str = "containers.app.read";
pub(crate) const MANAGE: &str = "containers.app.manage";
pub(crate) const CHANGED: &str = "containers.app.changed";
const COMPONENT: &str = "containers.app";
const COMPONENT_TITLE: &str = "containers.app.component.title";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_containers_app");

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers_app",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[
        "containers_server",
        "containers",
        "containers_publication",
        "containers_stack",
        "cron",
        "host",
        "task",
    ],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let shelf = Arc::new(Shelf::open());
    let sweeper = Arc::new(Sweeper::default());
    let opening = Arc::clone(&sweeper);
    r.require::<dyn Caller>()
        .require::<dyn HostExecutor>()
        .require::<dyn PermissionCatalogue>()
        .require::<dyn SecretCipher>()
        .require::<dyn ServerAddresses>()
        .require::<dyn Servers>()
        .require::<dyn TaskRunner>()
        .require::<dyn system::Texts>()
        .require::<dyn Websites>()
        .require::<Drain>()
        .attach(move |ctx| async move { opening.attach(&ctx) })
        .function(offer::catalog(&shelf))
        .function(offer::defaults(&shelf))
        .function(view::list())
        .function(view::get())
        .function(install::install(&shelf))
        .before(install::INSTALL, machine::look)
        .function(retry::retry())
        .before(retry::RETRY, machine::look)
        .function(remove::remove())
        .function(password::password())
        .function(run::run())
        .function(advance::advance())
        .permission(READ, &[])
        .permission(MANAGE, &[])
        .contribute(
            ComponentDef::new(COMPONENT, COMPONENT_TITLE)
                .icon("layout-grid")
                .order(115)
                .covers(["containers_app"])
                .needs(["containers.container", "containers.stack"]),
        )
        .contribute(sweeper.job())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    remove::hooks(r);
    Ok(())
}
