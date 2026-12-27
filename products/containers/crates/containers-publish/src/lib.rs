pub mod api;
mod asker;
mod change;
mod choices;
mod entity;
mod keeper;
mod list;
mod port;

use keel::prelude::*;
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel_containers_core::api::Publications;
use keel_containers_servers::api::Servers;

use keeper::Keeper;

pub(crate) const READ: &str = "containers.publication.read";
pub(crate) const MANAGE: &str = "containers.publication.manage";
const ACCOUNT_DELETE: &str = "keel.account.delete";

static MIGRATIONS: migrator::Migrations = migrator::embed!("$CARGO_MANIFEST_DIR/migrations")
    .table("keel_migration_containers_publication");

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers_publication",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["containers", "containers_server"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let keeper = Arc::new(Keeper::default());
    let opening = Arc::clone(&keeper);
    r.require::<dyn api::Websites>()
        .require::<dyn PermissionCatalogue>()
        .require::<dyn Servers>()
        .require::<dyn Texts>()
        .provide::<dyn Publications>(keeper)
        .provide::<dyn api::Forgetting>(Arc::new(keeper::Rows))
        .attach(move |ctx| async move { opening.attach(&ctx) })
        .function(list::list())
        .function(change::create())
        .function(change::defaults())
        .function(change::edit())
        .function(change::get())
        .function(change::delete())
        .function(choices::containers())
        .function(choices::ports())
        .function(choices::users())
        .permission(READ, &[])
        .permission(MANAGE, &[])
        .within(ACCOUNT_DELETE, keeper::forget_account)
        .contribute(AccountLifecycle::new().on_delete(keeper::leave_account))
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
