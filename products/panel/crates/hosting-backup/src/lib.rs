mod away;
mod back;
mod backup;
mod component;
mod config;
mod count;
mod databases;
mod functions;
mod lifecycle;
mod listed;
mod names;
mod ops;
mod overview;
mod part;
mod parting;
mod plan;
mod rebuild;
mod room;
mod rule;
mod rule_list;
mod rule_run;
mod rules;
mod run;
mod schedule;
mod schedules;
mod seal;
mod seat;
mod send;
mod shelf;
mod sites;
mod tend;
mod told;
mod tree;

use keel::prelude::*;
use keel::sdk::system::{Caller, Texts};
use keel_dbclient::api::{DbClient, DbDumps, DbReturns};
use keel_host::api::HostExecutor;
use keel_hosting_db::api::{Databases, RemotePostgres};
use keel_hosting_mail::api::Mailboxes;
use keel_hosting_users::api::{HostingTransfer, HostingUsers};
use keel_hosting_web::api::Sites;
use keel_system::backup::api::Copies;
use keel_system::cron::api::CronJob;

use config::{BackupConfig, SECTION};

const PRODUCT: &str = "panel";
const READ: &str = "hosting.backup.read";
const MANAGE: &str = "hosting.backup.manage";
const CLASS: &str = "hosting.backup";
const STATE_PENDING: &str = "pending";
const STATE_ACTIVE: &str = "active";
const STATE_ERROR: &str = "error";
const KEEP_DEFAULT: usize = 7;
const KEEP_MAX: u32 = 30;
const KEEP_REMOTE_MAX: u32 = 365;
const KEEP_REMOTE_DEFAULT: i32 = 14;
const SITE_DELETE: &str = "hosting.site.delete";
const USER_DELETE: &str = "hosting.user.delete";
const USER_REPAIR: &str = "hosting.user.repair";
const SERVER_DELETE: &str = "hosting.database.server.delete";
const SERVER_FORGET: &str = "hosting.database.server.forget";
const DATABASE_ADOPT: &str = "hosting.database.adopt";
const DATABASE_CREATE: &str = "hosting.database.create";
const STORAGE_DELETE: &str = "backup.storage.delete";
const STORAGE_LIST: &str = "backup.storage.list";
const COPY_SETTLED: &str = "backup.copy.settled";
const OWN_CHANGES: &str = "hosting.backup.*";
const SITE_ICON: &str = "globe";
const SCHEDULED_JOB: &str = "hosting.backup.scheduled";
const SCHEDULED_EVERY: &str = "0 * * * *";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_hosting_backup");

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_backup",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[
        "host",
        "hosting",
        "hosting_site",
        "hosting_database",
        "hosting_mail",
        "task",
        "cron",
        "notify",
        "backup",
        "dbclient",
    ],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(
        AssistantRight::Read,
        &[
            "hosting.backup.list",
            "hosting.backup.schedule.list",
            "hosting.backup.database.list",
        ],
    );
    r.require::<dyn HostExecutor>()
        .require::<dyn Sites>()
        .require::<dyn Databases>()
        .require::<dyn RemotePostgres>()
        .require::<dyn DbClient>()
        .require::<dyn DbDumps>()
        .require::<dyn DbReturns>()
        .require::<dyn Mailboxes>()
        .require::<dyn HostingTransfer>()
        .require::<dyn HostingUsers>()
        .require::<dyn Texts>()
        .require::<dyn Caller>()
        .require::<dyn Copies>()
        .provide::<run::Taking>(Arc::new(run::Taking::default()))
        .provide::<databases::Vault>(Arc::new(databases::Vault::default()))
        .provide::<databases::Asked>(Arc::new(databases::Asked::default()))
        .provide::<databases::Looks>(Arc::new(databases::Looks::default()))
        .function(functions::list())
        .function(functions::site_list())
        .function(functions::create())
        .function(functions::restore())
        .function(functions::apply())
        .function(functions::preview())
        .function(functions::delete())
        .function(functions::download())
        .function(functions::sites())
        .function(functions::scheduled_run())
        .function(functions::due())
        .function(rebuild::planned())
        .function(rebuild::start())
        .function(rebuild::run())
        .function(rebuild::preview())
        .function(rebuild::accept())
        .function(rebuild::list())
        .function(rebuild::window())
        .function(overview::overview())
        .function(send::send())
        .function(parting::preview())
        .function(tend::tend())
        .function(rule_list::rules())
        .function(rule_run::run())
        .function(rules::get())
        .function(rules::edit())
        .function(schedules::list())
        .function(schedules::get())
        .function(schedules::fresh())
        .function(schedules::create())
        .function(schedules::edit())
        .function(schedules::delete())
        .function(databases::list())
        .function(databases::run())
        .function(databases::take())
        .function(databases::delete())
        .function(databases::preview())
        .function(databases::download())
        .function(databases::restore())
        .function(databases::restore_apply())
        .function(databases::restore_preview())
        .function(databases::get())
        .function(databases::edit())
        .function(databases::rule_form())
        .function(databases::rule_options())
        .function(databases::rule_recompute())
        .function(databases::run_rule())
        .function(databases::due())
        .function(databases::check())
        .permission(READ, &[Level::User, Level::Reseller])
        .permission(MANAGE, &[Level::User, Level::Reseller])
        .menu(
            MenuNode::new("panel/backup/backups", overview::OVERVIEW)
                .icon("archive")
                .order(10)
                .label("hosting.backup.menu.copies"),
        )
        .section(
            MenuSection::new("panel/backup", "hosting.backup.menu.backup", "archive").order(60),
        )
        .menu(
            MenuNode::new("panel/backup/rules", rule_list::RULES)
                .icon("list-checks")
                .order(20)
                .label("hosting.backup.menu.rules"),
        )
        .menu(
            MenuNode::new("panel/backup/storages", STORAGE_LIST)
                .icon("hard-drive")
                .order(30)
                .label("hosting.backup.menu.storages")
                .level(Level::Admin),
        )
        .menu(
            MenuNode::new(
                "panel/backup/backup-schedules",
                "hosting.backup.schedule.list",
            )
            .icon("calendar")
            .order(40)
            .label("hosting.backup.menu.schedules")
            .until(Level::Reseller),
        )
        .before(functions::CREATE, run::refuse_early)
        .before(databases::RUN_RULE, databases::ask)
        .within(SITE_DELETE, lifecycle::forget_sites)
        .within(USER_DELETE, rebuild::forget_users)
        .within(USER_REPAIR, rebuild::expect)
        .within(SERVER_DELETE, databases::forget_servers)
        .within(SERVER_FORGET, databases::forget_servers)
        .within(DATABASE_ADOPT, databases::refuse_adopted)
        .within(DATABASE_CREATE, databases::refuse_created)
        .within(STORAGE_DELETE, rules::let_go)
        .start(|ctx| async move { lifecycle::interrupted(&ctx).await })
        .ready(rebuild::watch)
        .contribute(component::definition())
        .contribute(lifecycle::contribution())
        .contribute(rules::uses())
        .contribute(databases::uses())
        .contribute(shelf::contribution())
        .contribute(rebuild::source())
        .contribute(databases::held())
        .contribute(ConfigSection::new::<BackupConfig>(SECTION))
        .contribute(ops::pack_op())
        .contribute(ops::unpack_op())
        .contribute(ops::vouch_op())
        .contribute(CronJob::new(
            SCHEDULED_JOB,
            SCHEDULED_EVERY,
            |run| async move {
                let started = run.invoke(functions::DUE, json!({})).await;
                let databases = run.invoke(databases::DUE, json!({})).await;
                let tended = run.invoke(tend::TEND, json!({})).await;
                started?;
                databases?;
                tended.map(drop)
            },
        ))
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
