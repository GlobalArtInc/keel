pub mod api;
mod asker;
mod change;
mod choices;
mod entity;
mod follow;
mod held;
mod keeper;
mod list;
mod port;
mod removal;

use keel::prelude::*;
use keel::sdk::ServerAddresses;
use keel::sdk::system::{Caller, PermissionCatalogue, Texts};
use keel_containers_core::api::Publications;
use keel_containers_servers::api::Servers;

use keeper::Keeper;

pub(crate) const READ: &str = "containers.publication.read";
pub(crate) const MANAGE: &str = "containers.publication.manage";
const ACCOUNT_DELETE: &str = "keel.account.delete";
const POLLED: &str = "containers.container.polled";
const OPERATION_CLOSE: &str = "containers.container.operation.close";
const REMOVE: &str = "containers.container.remove";

static MIGRATIONS: migrator::Migrations = migrator::embed!("$CARGO_MANIFEST_DIR/migrations")
    .table("keel_migration_containers_publication");

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers_publication",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["containers", "containers_server", "cron"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(AssistantRight::Read, &["containers.publication.get"]);
    let keeper = Arc::new(Keeper::default());
    let opening = Arc::clone(&keeper);
    let (following, behind) = (Arc::clone(&keeper), Arc::clone(&keeper));
    let passes = Arc::new(follow::Passes::default());
    let (of_poll, of_operation) = (Arc::clone(&passes), Arc::clone(&passes));
    let job = follow::job(Arc::clone(&keeper), passes);
    r.require::<dyn api::Websites>()
        .require::<dyn Caller>()
        .require::<dyn PermissionCatalogue>()
        .require::<dyn ServerAddresses>()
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
        .function(follow::follow(following))
        .function(follow::behind(behind))
        .permission(READ, &[])
        .permission(MANAGE, &[])
        .within(ACCOUNT_DELETE, keeper::forget_account)
        .within(POLLED, move |call| {
            follow::after_poll(call, Arc::clone(&of_poll))
        })
        .within(OPERATION_CLOSE, move |call| {
            follow::after_operation(call, Arc::clone(&of_operation))
        })
        .within(REMOVE, removal::before_removal)
        .contribute(job)
        .contribute(held::hold())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
