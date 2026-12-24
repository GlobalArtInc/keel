pub mod api;
mod config;
mod database;
mod databases;
mod figure;
mod grant;
mod host;
mod lifecycle;
mod limit;
mod login;
mod logins;
mod lookup;
mod names;
mod widget;

use keel::prelude::*;
use keel::sdk::limit::Unit;
use keel::sdk::system::{AccountSource, ContextExt};
use keel_host::api::HostExecutor;
use keel_hosting_users::api::{HostNaming, HostingUsers};

use config::{DatabaseConfig, SECTION};
use host::Dumps;
use lookup::Lookup;

const PRODUCT: &str = "panel";
const FEATURE: &str = "panel.databases";
const DATABASE_LIMIT: &str = "hosting.database.max";
const LOGIN_LIMIT: &str = "hosting.database.user.max";
const LIMIT_DEFAULT: u64 = 10;
const BACKUP: &str = "hosting_database.dumps";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_hosting_database");

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_database",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "hosting"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let dumps = Arc::new(Dumps::default());
    let attached = Arc::clone(&dumps);
    r.require::<dyn HostExecutor>()
        .require::<dyn HostingUsers>()
        .require::<dyn HostNaming>()
        .require::<dyn AccountSource>()
        .provide::<dyn api::Databases>(Arc::new(Lookup))
        .function(databases::list())
        .function(widget::databases())
        .function(databases::create())
        .function(databases::delete())
        .function(databases::options())
        .function(logins::list())
        .function(logins::get())
        .function(logins::create())
        .function(logins::edit())
        .function(logins::delete())
        .permission(databases::READ, &[Level::User, Level::Reseller])
        .permission(databases::MANAGE, &[Level::User, Level::Reseller])
        .menu(
            MenuNode::new("panel/db/databases", "hosting.database.list")
                .icon("database")
                .order(10),
        )
        .section(MenuSection::new("panel/db", "hosting.database.menu.db", "database").order(40))
        .menu(
            MenuNode::new("panel/db/database-users", "hosting.database.user.list")
                .icon("key")
                .order(20),
        )
        .within("hosting.user.delete", limit::refuse_busy_users)
        .contribute(
            LimitDef::new(DATABASE_LIMIT, Unit::Count)
                .default(LIMIT_DEFAULT)
                .unlimited(true),
        )
        .contribute(
            LimitDef::new(LOGIN_LIMIT, Unit::Count)
                .default(LIMIT_DEFAULT)
                .unlimited(true),
        )
        .contribute(limit::database_usage())
        .contribute(limit::login_usage())
        .contribute(figure::databases())
        .contribute(widget::per_account())
        .contribute(widget::total())
        .contribute(widget::widget())
        .contribute(widget::shortcut())
        .contribute(ConfigSection::new::<DatabaseConfig>(SECTION))
        .contribute(lifecycle::contribution())
        .contribute(BackupSource::new(BACKUP, move |dir: BackupDir| {
            let dumps = Arc::clone(&dumps);
            async move { dumps.write(&dir).await }
        }))
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move { attached.attach(&ctx) })
        .start(|ctx| async move {
            lifecycle::interrupt(&ctx.db(), ctx.require::<dyn Clock>()?.now()).await
        });
    Ok(())
}
