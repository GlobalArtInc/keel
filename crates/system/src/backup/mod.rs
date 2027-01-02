pub mod api;
mod assistant;
mod back;
mod create;
mod delete;
mod download;
mod keep;
mod list;
mod restore;
pub mod schedule;
pub mod storage;
pub mod unfinished;

use keel_sdk::prelude::*;
use keel_sdk::system::{Backups, TaskRunner};
use keel_sdk::types::Platform;

pub use assistant::{ERROR_DAILY, ERROR_RECENT, ERROR_SPACE, ERROR_UNMEASURED};
pub use back::{ERROR_NAME, ERROR_NOT_FOUND};
pub use create::{CLASS, ERROR_INLINE, ERROR_LINK, PROGRESS_ARCHIVE, PROGRESS_LINK};
pub use list::{ARCHIVE_SUFFIX, ERROR_DIRECTORY};
pub use restore::{PROGRESS_CHECK, PROGRESS_REQUEST};

pub const LIST: &str = "backup.list";
pub const CREATE: &str = "backup.create";
pub const RESTORE: &str = "backup.restore";
pub const APPLY: &str = "backup.restore.apply";
pub const DOWNLOAD: &str = "backup.download";
pub const DELETE: &str = "backup.delete";
pub const PREVIEW: &str = "backup.delete.preview";
pub const FUNCTIONS: [&str; 7] = [LIST, CREATE, RESTORE, APPLY, DOWNLOAD, DELETE, PREVIEW];
pub const MENU_PATH: &str = "system/backups";
pub const MENU_ICON: &str = "save";
pub const STORAGES_MENU_PATH: &str = "system/backup-storages";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations/backup").table("keel_migration_backup");

pub static MODULE: ModuleDef = ModuleDef {
    id: "backup",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["cron", "notify", "task"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(
        AssistantRight::Read,
        &["backup.list", "backup.schedule.get"],
    );
    r.for_assistants(AssistantRight::Change, &[CREATE]);
    r.require::<dyn Backups>()
        .require::<dyn TaskRunner>()
        .require::<Platform>()
        .function(list::list())
        .function(create::create())
        .function(restore::restore())
        .function(restore::apply())
        .function(download::download())
        .function(delete::delete())
        .function(delete::preview())
        .before(CREATE, assistant::spare_the_disk)
        .contribute(DashboardShortcut::new(CREATE, "backup.shortcut.create", "save").order(50))
        .menu(
            MenuNode::new(MENU_PATH, LIST)
                .icon(MENU_ICON)
                .order(20)
                .label("backup.menu.title"),
        )
        .menu(
            MenuNode::new(STORAGES_MENU_PATH, storage::LIST)
                .icon("hard-drive")
                .order(21)
                .yielding(),
        )
        .i18n("en", include_str!("../../i18n/backup/en.json"))
        .i18n("ru", include_str!("../../i18n/backup/ru.json"));
    storage::register(r);
    schedule::register(r);
    unfinished::register(r);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_registers_its_functions_behind_the_kernel_seams() {
        let mut registrar = Registrar::new(MODULE.id);
        (MODULE.init)(&mut registrar).expect("init registers");
        let mut names: Vec<&str> = FUNCTIONS
            .into_iter()
            .chain(storage::FUNCTIONS)
            .chain(storage::copy::FUNCTIONS)
            .chain(schedule::FUNCTIONS)
            .collect();
        names.sort_unstable();
        assert_eq!(
            registrar.function_names().into_iter().collect::<Vec<_>>(),
            names
        );
        let registrations = registrar
            .into_registrations()
            .expect("the registrations are valid");
        assert_eq!(registrations.requires.len(), 7);
        let placed: Vec<(&str, &str, bool)> = registrations
            .menu
            .iter()
            .map(|node| (node.path(), node.func(), node.is_yielding()))
            .collect();
        assert_eq!(
            placed,
            [
                (MENU_PATH, LIST, false),
                (STORAGES_MENU_PATH, storage::LIST, true),
            ]
        );
        assert_eq!(registrations.i18n.len(), 2);
        assert_eq!(
            MODULE.migrations.map(|migrations| migrations.ledger()),
            Some("keel_migration_backup")
        );
        assert_eq!(MODULE.requires, ["cron", "notify", "task"]);
    }
}
