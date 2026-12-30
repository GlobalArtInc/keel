mod address;
pub mod api;
mod functions;
mod handover;
mod lines;
mod record;
mod value;

use keel::prelude::*;
use keel::sdk::AddressRecords;
use keel::sdk::limit::Unit;
use keel::sdk::system::Texts;
use keel_dns_zones::api::{ZoneHandover, ZoneHeads, ZoneRecords, Zones};

use handover::Handover;
use lines::Lines;

const LIMIT: &str = "dns.record.max";
const LIMIT_DEFAULT: u64 = 500;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_dns_record");

pub static MODULE: ModuleDef = ModuleDef {
    id: "dns_record",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["dns"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(AssistantRight::Read, &["dns.record.list", "dns.record.get"]);
    r.for_assistants(
        AssistantRight::Change,
        &["dns.record.create", "dns.record.edit"],
    );
    r.for_assistants(AssistantRight::Remove, &["dns.record.delete"]);
    r.require::<dyn Zones>()
        .require::<dyn ZoneHeads>()
        .require::<dyn Texts>()
        .provide::<dyn ZoneRecords>(Arc::new(Lines))
        .provide::<dyn ZoneHandover>(Arc::new(Handover))
        .provide::<dyn AddressRecords>(Arc::new(address::Pointing))
        .function(functions::list())
        .function(functions::get())
        .function(functions::create())
        .function(functions::edit())
        .function(functions::delete())
        .contribute(
            LimitDef::new(LIMIT, Unit::Count)
                .default(LIMIT_DEFAULT)
                .unlimited(true),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
