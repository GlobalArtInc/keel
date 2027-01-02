mod account;
pub mod api;
mod bind;
mod changes;
mod component;
mod config;
mod follow;
mod functions;
#[cfg(all(test, feature = "fuzz"))]
mod fuzz;
mod handover;
mod history;
mod hooks;
mod lifecycle;
mod listing;
mod primary;
mod problems;
mod provider;
mod questions;
mod replica;
mod report;
mod secondary;
mod service;
mod settings;
mod soa;
mod stats;
mod svc;
mod switch;
mod sync;
mod transfer;
mod tsig;
mod widget;
mod zone;

use keel::prelude::*;
use keel::sdk::ServerAddresses;
use keel::sdk::limit::Unit;
use keel::sdk::system::{AccountSource, Caller, ContextExt, PeerLinks, SecretCipher, Texts};
use keel_host::api::HostExecutor;
use keel_system::cron::api::Scheduler;

use api::{Following, ZoneHeads, ZoneRecords, Zones};
use bind::{BindProvider, Seams};
use changes::ZoneChanges;
use config::{DnsConfig, SECTION};
use provider::DnsProvider;

const PRODUCT: &str = "dns";
const DROP_IN_PREFIX: &str = "keel-dns-";
const LIMIT: &str = "dns.zones";
const LIMIT_DEFAULT: u64 = 50;
const TOTAL: &str = "dns.zones.total";
const FAILED: &str = "dns.zone.failed";
const EXISTS: &str = "dns.zone.error.exists";
const BACKUP: &str = "dns.zonefiles";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_dns");

pub static MODULE: ModuleDef = ModuleDef {
    id: "dns",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "cron", "notify", "stats"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(
        AssistantRight::Read,
        &[
            "dns.zone.list",
            "dns.zone.get",
            "dns.zone.dnssec.get",
            "dns.primary.list",
            "dns.secondary.list",
            "dns.replica.list",
            "dns.report.zones",
        ],
    );
    r.for_assistants(
        AssistantRight::Change,
        &["dns.zone.create", "dns.zone.edit"],
    );
    let bind = Arc::new(BindProvider::default());
    let started = Arc::clone(&bind);
    let reapplied = Arc::clone(&bind);
    let created = Arc::clone(&bind);
    let added = Arc::clone(&bind);
    let adopted = Arc::clone(&bind);
    let named = Arc::clone(&bind);
    let edited = Arc::clone(&bind);
    let rotated = Arc::clone(&bind);
    let deleted = Arc::clone(&bind);
    let synced = Arc::clone(&bind);
    let pulled = Arc::clone(&bind);
    let primary_created = Arc::clone(&bind);
    let primary_edited = Arc::clone(&bind);
    let primary_deleted = Arc::clone(&bind);
    let primary_synced = Arc::clone(&bind);
    let primary_applied = Arc::clone(&bind);
    let replica_created = Arc::clone(&bind);
    let replica_deleted = Arc::clone(&bind);
    let watched = Arc::clone(&bind);
    let followed = Arc::clone(&bind);
    let stopped = Arc::clone(&bind);
    let following = Arc::new(Following::default());
    let settings_read = Arc::clone(&bind);
    let settings_edited = Arc::clone(&bind);
    let changes = ZoneChanges::new(Arc::clone(&bind));
    r.require::<dyn HostExecutor>()
        .require::<dyn AccountSource>()
        .require::<dyn Caller>()
        .require::<dyn SecretCipher>()
        .require::<dyn Texts>()
        .require::<dyn ServerAddresses>()
        .require::<dyn SettingsSource>()
        .require::<Scheduler>()
        .provide::<dyn DnsProvider>(bind)
        .provide::<dyn Zones>(Arc::new(changes))
        .provide::<dyn ZoneHeads>(Arc::new(listing::Heads))
        .provide::<Following>(Arc::clone(&following))
        .function(functions::list())
        .function(listing::browse())
        .function(functions::get())
        .function(functions::options())
        .function(functions::claim())
        .function(functions::check())
        .function(functions::dnssec())
        .function(functions::create())
        .function(functions::defaults())
        .function(functions::adopt())
        .function(functions::nameservers(named))
        .function(functions::hold())
        .function(functions::edit())
        .function(functions::delete())
        .function(handover::hand_over())
        .function(report::zones())
        .function(widget::zones(LIMIT, TOTAL))
        .function(secondary::list())
        .function(secondary::get())
        .function(secondary::pair_code())
        .function(secondary::create(created))
        .function(secondary::add(added))
        .function(secondary::adopt(adopted))
        .function(secondary::edit(edited))
        .function(secondary::rotate(rotated))
        .function(secondary::delete(deleted))
        .function(secondary::pull(pulled))
        .function(secondary::peers())
        .function(primary::list())
        .function(primary::get())
        .function(primary::hold())
        .function(primary::create(primary_created))
        .function(primary::add())
        .function(primary::edit(primary_edited))
        .function(primary::delete(primary_deleted))
        .function(primary::sync(primary_synced))
        .function(primary::peers())
        .function(primary::options())
        .function(primary::apply(primary_applied))
        .function(replica::list())
        .function(replica::get())
        .function(replica::records())
        .function(replica::create(replica_created))
        .function(replica::delete(replica_deleted))
        .function(settings::get(settings_read))
        .function(settings::edit(settings_edited))
        .before(secondary::CREATE, secondary::resolve)
        .before(secondary::EDIT, secondary::resolve)
        .before(secondary::ADD, secondary::resolve)
        .before(primary::CREATE, primary::resolve)
        .before(primary::EDIT, primary::resolve)
        .stream(history::log(), history::tail)
        .permission("dns.zone.read", &[Level::User, Level::Reseller])
        .permission("dns.zone.manage", &[Level::User, Level::Reseller])
        .menu(
            MenuNode::new("dns/zones/list", listing::BROWSE)
                .icon("globe")
                .order(10),
        )
        .menu(
            MenuNode::new("dns/zones/secondary", secondary::LIST)
                .icon("server")
                .order(30),
        )
        .menu(
            MenuNode::new("dns/zones/report", report::REPORT)
                .icon("chart-line")
                .order(40),
        )
        .menu(
            MenuNode::new("dns/zones/nameservers", settings::EDIT)
                .icon("sliders-horizontal")
                .label("dns.settings.nameservers")
                .order(50),
        )
        .section(
            MenuSection::new("dns/zones", "dns.zone.menu.dns", "network")
                .order(45)
                .own_menu(),
        )
        .within("dns.zone.create", hooks::enforce_limit)
        .within("dns.zone.adopt", hooks::enforce_limit)
        .contribute(ConfigSection::new::<DnsConfig>(SECTION))
        .contribute(
            LimitDef::new(LIMIT, Unit::Count)
                .default(LIMIT_DEFAULT)
                .unlimited(true),
        )
        .contribute(component::definition())
        .contribute(hooks::usage())
        .contribute(stats::zones(LIMIT))
        .contribute(stats::total(TOTAL))
        .contribute(widget::widget())
        .contribute(widget::shortcut())
        .contribute(lifecycle::contribution())
        .contribute(svc::kind())
        .contribute(problems::source())
        .contribute(transfer::tick(reapplied))
        .contribute(sync::job(synced))
        .contribute(ConfigTemplate::new(bind::ZONE_TEMPLATE, bind::ZONE_TEXT).validate(bind::CHECK))
        .contribute(
            ConfigTemplate::new(bind::INCLUDE_TEMPLATE, bind::INCLUDE_TEXT).validate(bind::CHECK),
        )
        .contribute(
            ConfigTemplate::new(bind::INDEX_TEMPLATE, bind::INDEX_TEXT).validate(bind::CHECK),
        )
        .contribute(ConfigTemplate::new(bind::KEY_TEMPLATE, bind::KEY_TEXT).validate(bind::CHECK))
        .contribute(
            ConfigTemplate::new(bind::PRIMARY_TEMPLATE, bind::PRIMARY_TEXT).validate(bind::CHECK),
        )
        .contribute(
            BackupSource::new(BACKUP, |dir: BackupDir| async move {
                bind::copy_zone_files(&dir).await
            })
            .forget("dns_zone", "transfer_digest")
            .forget("dns_zone", "served")
            .forget("dns_primary", "digest")
            .forget("dns_replica", "loaded")
            .forget("dns_replica", "behind_since"),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .start(move |ctx| async move {
            started.attach(Seams {
                host: ctx.require::<dyn HostExecutor>()?,
                config: ctx.config::<DnsConfig>()?,
                records: ctx.require::<dyn ZoneRecords>().ok(),
                cipher: ctx.require::<dyn SecretCipher>()?,
                links: ctx.require::<dyn PeerLinks>().ok(),
                clock: ctx.require::<dyn Clock>()?,
                settings: ctx.require::<dyn SettingsSource>()?,
                components: ctx.require::<dyn Components>()?,
                texts: ctx.require::<dyn Texts>()?,
            });
            Ok(())
        })
        .ready(move |ctx| async move {
            let caller = ctx.require::<dyn Caller>()?;
            ctx.spawn(follow::run(followed, following, ctx.db(), caller));
            Ok(())
        })
        .stop(move || async move {
            stopped.questions().close();
            Ok(())
        });
    for source in problems::health(&watched) {
        r.contribute(source);
    }
    for setting in settings::definitions() {
        r.contribute(setting);
    }
    Ok(())
}
