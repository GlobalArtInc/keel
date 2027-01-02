pub mod api;
mod check;
mod component;
mod config;
mod domain;
mod domains;
mod host;
mod key;
mod keys;
mod lifecycle;
mod limit;
mod lookup;
mod lookup_dns;
mod mailbox;
mod mailboxes;
mod names;
mod ops;
mod records;
mod schedule;
mod seal;
mod sending;
mod shown;
mod signing;
pub mod wiring;

use keel::prelude::*;
use keel::sdk::ServerAddresses;
use keel::sdk::limit::Unit;
use keel::sdk::schemars::json_schema;
use keel::sdk::system::{Components, ContextExt};
use keel_host::api::HostExecutor;
use keel_hosting_users::api::{HostingUserWatch, HostingUsers};
use keel_hosting_web::api::DnsProvider;

use component::Survey;
use config::{MailConfig, SECTION};
use host::{DOVECOT_CHECK, MAP_TEMPLATE, Mail, PASSWD_TEMPLATE, POSTFIX_CHECK};
use lookup::Lookup;
use sending::{PER_HOUR, PER_HOUR_MAX};
use signing::Signing;

const PRODUCT: &str = "panel";
const READ: &str = "hosting.mail.read";
const MANAGE: &str = "hosting.mail.manage";
const DOMAIN_LIMIT: &str = "hosting.mail.domain.max";
const MAILBOX_LIMIT: &str = "hosting.mail.mailbox.max";
const HOURLY_LIMIT: &str = "hosting.mail.hourly_limit";
const DOMAIN_LIMIT_DEFAULT: u64 = 10;
const MAILBOX_LIMIT_DEFAULT: u64 = 50;
const BACKUP: &str = "hosting_mail.maildirs";
const SEALING_KEY: &str = "mail-keys.key";
const WITHOUT_SEALING_KEY: &str = "without it a restore on another server makes the domain keys of the mail anew and their DNS records change; to keep them, copy it there as root before the panel starts with the restored data";
const STATE_PENDING: &str = "pending";
const STATE_ACTIVE: &str = "active";
const STATE_ERROR: &str = "error";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_hosting_mail");

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_mail",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "hosting", "hosting_site", "cron", "notify"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(
        AssistantRight::Read,
        &[
            "hosting.mail.domain.list",
            "hosting.mail.mailbox.list",
            "hosting.mail.mailbox.get",
        ],
    );
    let mail = Arc::new(Mail::default());
    let attached = Arc::clone(&mail);
    let archived = Arc::clone(&mail);
    let catching_up = Arc::clone(&mail);
    let signing = Arc::new(Signing::default());
    let survey = Arc::new(Survey::new(Arc::clone(&signing)));
    let signs = Arc::clone(&signing);
    let watching = Arc::clone(&signing);
    let starting = Arc::clone(&signing);
    r.require::<dyn HostExecutor>()
        .require::<dyn DnsProvider>()
        .require::<dyn ServerAddresses>()
        .require::<dyn HostingUsers>()
        .require::<dyn SettingsSource>()
        .provide::<dyn api::Mailboxes>(Arc::new(Lookup))
        .function(domains::list(Arc::clone(&signing), Arc::clone(&survey)))
        .function(domains::create(Arc::clone(&mail), Arc::clone(&signing)))
        .function(domains::delete(Arc::clone(&mail), Arc::clone(&signing)))
        .function(domains::options())
        .function(records::list())
        .function(records::publish())
        .function(check::definition(
            check::Running::default(),
            Arc::clone(&signing),
            Arc::clone(&survey),
        ))
        .function(shown::get(Arc::clone(&signing), survey))
        .function(schedule::prepare(Arc::clone(&signing)))
        .function(schedule::publish())
        .function(schedule::reconcile(Arc::clone(&signing)))
        .function(mailboxes::list())
        .function(mailboxes::get())
        .function(mailboxes::create(Arc::clone(&mail)))
        .function(mailboxes::edit(Arc::clone(&mail)))
        .function(mailboxes::delete(Arc::clone(&mail)))
        .permission(READ, &[Level::User, Level::Reseller])
        .permission(MANAGE, &[Level::User, Level::Reseller])
        .menu(
            MenuNode::new("panel/mail/mail-domains", "hosting.mail.domain.list")
                .icon("mail")
                .order(10),
        )
        .section(MenuSection::new("panel/mail", "hosting.mail.menu.mail", "mail").order(50))
        .menu(
            MenuNode::new("panel/mail/mailboxes", "hosting.mail.mailbox.list")
                .icon("inbox")
                .order(20),
        )
        .within(domains::CREATE, limit::domains)
        .within(mailboxes::CREATE, limit::mailboxes)
        .contribute(
            LimitDef::new(DOMAIN_LIMIT, Unit::Count)
                .default(DOMAIN_LIMIT_DEFAULT)
                .unlimited(true),
        )
        .contribute(
            LimitDef::new(MAILBOX_LIMIT, Unit::Count)
                .default(MAILBOX_LIMIT_DEFAULT)
                .unlimited(true),
        )
        .contribute(
            SettingDef::new(
                HOURLY_LIMIT,
                json_schema!({ "type": "integer", "minimum": 1, "maximum": PER_HOUR_MAX }),
            )
            .default(PER_HOUR),
        )
        .contribute(component::definition())
        .contribute(limit::domain_usage())
        .contribute(limit::mailbox_usage())
        .contribute(ConfigSection::new::<MailConfig>(SECTION))
        .contribute(lifecycle::contribution(mail, Arc::clone(&signing)))
        .contribute(ops::leaving())
        .contribute(schedule::job())
        .contribute(schedule::problems(signing))
        .contribute(HostingUserWatch::new(move |db| {
            let signing = Arc::clone(&watching);
            async move { signing.refresh(&db).await }
        }))
        .contribute(
            ConfigTemplate::new(
                MAP_TEMPLATE,
                include_str!("../templates/panel/postfix-map.j2"),
            )
            .validate(POSTFIX_CHECK),
        )
        .contribute(
            ConfigTemplate::new(
                PASSWD_TEMPLATE,
                include_str!("../templates/panel/dovecot-passwd.j2"),
            )
            .validate(DOVECOT_CHECK),
        )
        .contribute(
            BackupSource::new(BACKUP, move |dir: BackupDir| {
                let archived = Arc::clone(&archived);
                async move { archived.archive(&dir).await }
            })
            .customer_data()
            .root_file(SEALING_KEY, WITHOUT_SEALING_KEY),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move {
            signs.attach(&ctx)?;
            attached.attach(&ctx)
        })
        .ready(move |ctx| async move {
            ctx.spawn(catching_up.follow(ctx.require::<dyn Components>()?, ctx.db()));
            let db = ctx.db();
            ctx.spawn(async move { starting.reconcile(&db, None).await });
            Ok(())
        });
    for op in ops::all() {
        r.contribute(op);
    }
    Ok(())
}
