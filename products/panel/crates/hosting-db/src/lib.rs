pub mod api;
mod choices;
mod component;
mod config;
mod database;
mod databases;
mod engine;
mod figure;
mod forget;
mod grant;
mod host;
mod kept;
mod lifecycle;
mod limit;
mod listing;
mod login;
mod logins;
mod lookup;
mod mariadb;
mod names;
mod place;
mod postgresql;
mod release;
mod remote;
mod road;
mod server;
mod servers;
mod sizes;
mod survey;
mod unassigned;
mod undumped;
mod widget;

use keel::prelude::*;
use keel::sdk::limit::Unit;
use keel::sdk::system::{AccountSource, ContextExt, SecretCipher, TaskRunner, Texts};
use keel_dbclient::api::DbClient;
use keel_host::api::HostExecutor;
use keel_hosting_users::api::{HostNaming, HostingUsers};

use config::{DatabaseConfig, SECTION};
use engine::Underway;
use host::Dumps;
use host::Repeats;
use lookup::Lookup;
use remote::Reach;
use road::Lanes;
use servers::Gate;
use sizes::Sizes;

const PRODUCT: &str = "panel";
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
    requires: &["host", "hosting", "task", "dbclient", "cron", "notify"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(
        AssistantRight::Read,
        &[
            "hosting.database.list",
            "hosting.database.server.list",
            "hosting.database.user.list",
        ],
    );
    let dumps = Arc::new(Dumps::default());
    let attached = Arc::clone(&dumps);
    let sizes = Arc::new(Sizes::default());
    let measuring = Arc::clone(&sizes);
    let lookup = Arc::new(Lookup::default());
    let catching_up = Arc::clone(&lookup);
    let reach = Arc::new(Reach::default());
    let reaching = Arc::clone(&reach);
    let logins_kept = Arc::new(kept::Logins::default());
    let asking = Arc::clone(&logins_kept);
    let watch = Arc::new(servers::Watch::default());
    let watching = Arc::clone(&watch);
    r.require::<dyn HostExecutor>()
        .require::<dyn HostingUsers>()
        .require::<dyn HostNaming>()
        .require::<dyn AccountSource>()
        .require::<dyn DbClient>()
        .require::<dyn SecretCipher>()
        .require::<dyn Texts>()
        .require::<dyn TaskRunner>()
        .provide::<dyn api::Databases>(lookup)
        .provide::<dyn api::RemotePostgres>(reach)
        .provide::<Lanes>(Arc::new(Lanes::default()))
        .provide::<Gate>(Arc::new(Gate::default()))
        .provide::<Underway>(Arc::new(Underway::default()))
        .provide::<Repeats>(Arc::new(Repeats::default()))
        .function(databases::list())
        .function(widget::databases())
        .function(databases::create())
        .function(databases::repair())
        .function(databases::delete())
        .function(forget::forget())
        .function(databases::options())
        .function(choices::recompute())
        .function(unassigned::options())
        .function(logins::list())
        .function(logins::get())
        .function(logins::create())
        .function(logins::edit())
        .function(logins::apply())
        .function(logins::repair())
        .function(logins::delete())
        .function(forget::user_forget())
        .function(logins::options())
        .before(logins::DELETE, logins::refuse_owners)
        .function(servers::list())
        .function(servers::get())
        .function(servers::create())
        .function(servers::edit())
        .function(servers::check())
        .function(servers::delete())
        .function(servers::forget())
        .function(servers::options())
        .function(servers::defaults())
        .function(mariadb::defaults())
        .function(mariadb::install())
        .function(mariadb::setup())
        .function(mariadb::removal())
        .function(mariadb::remove())
        .function(mariadb::dismantle())
        .function(postgresql::defaults())
        .function(postgresql::install())
        .function(postgresql::setup())
        .function(postgresql::remove())
        .function(postgresql::dismantle())
        .function(unassigned::list())
        .function(unassigned::count())
        .function(unassigned::adopt())
        .function(release::release())
        .function(release::user_release())
        .before(mariadb::INSTALL, mariadb::admit)
        .before(mariadb::REMOVE, mariadb::look)
        .before(postgresql::INSTALL, postgresql::admit)
        .before(postgresql::REMOVE, postgresql::look)
        .before(servers::CREATE, servers::probe_create)
        .before(servers::EDIT, servers::probe_edit)
        .before(servers::CHECK, servers::probe_check)
        .before(servers::DELETE, servers::probe_delete)
        .before(servers::FORGET, servers::probe_forget)
        .before(unassigned::ADOPT, unassigned::probe_adopt)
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
                .order(20)
                .label("hosting.database.user.menu"),
        )
        .menu(
            MenuNode::new("panel/db/servers", servers::LIST)
                .icon("server")
                .order(30)
                .label("hosting.database.server.menu")
                .badge(servers::DOWN),
        )
        .within("hosting.user.delete", limit::refuse_busy_users)
        .within("keel.account.delete", limit::refuse_stranded)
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
        .contribute(component::definition())
        .contribute(limit::database_usage())
        .contribute(limit::login_usage())
        .contribute(figure::databases())
        .contribute(widget::per_account())
        .contribute(widget::total())
        .contribute(widget::widget())
        .contribute(widget::shortcut())
        .contribute(ConfigSection::new::<DatabaseConfig>(SECTION))
        .contribute(lifecycle::contribution())
        .contribute(servers::problems(watch))
        .contribute(sizes.job())
        .contribute(
            BackupSource::new(undumped::SOURCE, |dir: BackupDir| async move {
                undumped::write(&dir).await
            })
            .restore(|dir: BackupDir| async move { undumped::mark(&dir).await })
            .forget("hosting_database", "undumped"),
        )
        .contribute(
            BackupSource::new(kept::SOURCE, move |dir: BackupDir| {
                let logins = Arc::clone(&logins_kept);
                async move { logins.write(&dir).await }
            })
            .restore(|dir: BackupDir| async move { kept::restore(&dir).await })
            .forget("hosting_database_user", "uncompared"),
        )
        .contribute(
            BackupSource::new(BACKUP, move |dir: BackupDir| {
                let dumps = Arc::clone(&dumps);
                async move { dumps.write(&dir).await }
            })
            .customer_data(),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move {
            attached.attach(&ctx)?;
            watching.attach(&ctx)?;
            reaching.attach(&ctx)?;
            measuring.attach(&ctx)
        })
        .start(move |ctx| async move {
            catching_up.attach(&ctx)?;
            asking.start(&ctx)?;
            lifecycle::interrupt(&ctx.db(), ctx.require::<dyn Clock>()?.now()).await?;
            lifecycle::lock_interrupted(&ctx)
        });
    Ok(())
}
