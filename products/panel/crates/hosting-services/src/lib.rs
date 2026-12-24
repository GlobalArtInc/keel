mod functions;
mod software;
mod watch;

use keel::prelude::*;
use keel_host::api::HostExecutor;

use software::Cache;
use watch::Watch;

const PRODUCT: &str = "panel";

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_service",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "notify", "stats"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let watch = Arc::new(Watch::new());
    let started = Arc::clone(&watch);
    let software = Arc::new(Cache::default());
    r.require::<dyn HostExecutor>()
        .function(functions::list())
        .function(functions::start())
        .function(functions::stop())
        .function(functions::restart())
        .function(functions::reload())
        .function(software::get(software))
        .menu(
            MenuNode::new("panel/server/services", functions::LIST)
                .icon("activity")
                .order(10)
                .badge(watch::DOWN),
        )
        .section(
            MenuSection::new("panel/server", "hosting.service.menu.server", "server").order(80),
        )
        .contribute(
            DashboardWidget::props(software::SOFTWARE)
                .screen(functions::LIST)
                .order(140)
                .aside(),
        )
        .contribute(
            DashboardWidget::chart("stats.series")
                .order(20)
                .title("hosting.service.widget.resources")
                .level(Level::Admin)
                .series("host.disk.used", "hosting.service.widget.disk")
                .series("host.memory.used", "hosting.service.widget.memory")
                .series("host.cpu.busy", "hosting.service.widget.cpu"),
        )
        .contribute(watch::problems(Arc::clone(&watch)))
        .contribute(watch::memory(Arc::clone(&watch)))
        .contribute(watch::uptime(Arc::clone(&watch)))
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .start(move |ctx| async move { started.attach(&ctx) });
    Ok(())
}
