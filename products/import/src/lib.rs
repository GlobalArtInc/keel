mod apply;
pub mod archive;
mod drop;
mod entity;
mod functions;
#[cfg(all(test, feature = "fuzz"))]
mod fuzz;
mod gate;
mod intake;
mod objects;
mod plan;
mod problem;
mod reader;
mod run;
mod runs;
pub mod secret;
pub mod snapshot;
mod store;
#[cfg(test)]
mod testing;
mod undo;
pub use undo::{TRACES, WORDS};
pub mod zone;

use keel::prelude::*;
use keel::sdk::system::{ContextExt, SecretCipher};

use drop::DropDir;

pub const MENU_PATH: &str = "system/import";
pub const MENU_ICON: &str = "import";
pub const DIRECTORY: &str = drop::DIRECTORY;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_import");

pub static MODULE: ModuleDef = ModuleDef {
    id: "import",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["task", "cron"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let shared: functions::Shared = Arc::default();
    let started = Arc::clone(&shared);
    r.function(functions::upload(Arc::clone(&shared)))
        .function(functions::files(Arc::clone(&shared)))
        .function(functions::check(Arc::clone(&shared)))
        .function(functions::add(Arc::clone(&shared)))
        .function(reader::download())
        .function(functions::list())
        .function(functions::get())
        .function(functions::delete(Arc::clone(&shared)))
        .function(functions::open())
        .function(functions::fail())
        .function(objects::refresh())
        .function(objects::list())
        .function(objects::get())
        .function(objects::choose())
        .function(objects::rename())
        .function(run::run())
        .function(run::open())
        .function(run::close())
        .function(runs::list())
        .function(runs::get())
        .function(apply::apply())
        .function(apply::fail())
        .function(undo::undo())
        .function(undo::step())
        .function(secret::download())
        .function(secret::take())
        .function(secret::prune())
        .contribute(secret::pruning())
        .require::<dyn SecretCipher>()
        .menu(
            MenuNode::new(MENU_PATH, functions::LIST)
                .icon(MENU_ICON)
                .order(30),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .start(move |ctx| async move {
            started
                .set(DropDir::new(ctx.data_dir()))
                .map_err(|_| KeelError::internal("import.error.started"))
        });
    Ok(())
}
