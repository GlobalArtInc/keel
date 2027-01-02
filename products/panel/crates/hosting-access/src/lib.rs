mod component;
mod verdict;
mod watch;

use keel::prelude::*;
use keel_host::api::HostExecutor;

use watch::Watch;

const PRODUCT: &str = "panel";
const PROGRAM: &str = "ssh";

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_access",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "hosting", "cron", "notify"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let watch = Arc::new(Watch::default());
    let started = Arc::clone(&watch);
    r.require::<dyn HostExecutor>()
        .contribute(component::definition(Arc::clone(&watch)))
        .contribute(watch::job(Arc::clone(&watch)))
        .contribute(watch::problems(watch))
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .start(move |ctx| async move { started.attach(&ctx) });
    Ok(())
}
