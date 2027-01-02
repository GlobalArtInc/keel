mod functions;
mod shelf;

use keel::prelude::*;
use keel::sdk::system::Texts;
use keel_host::api::HostExecutor;
use keel_hosting_users::api::HostingUsers;
use keel_hosting_web::api::DnsProvider;

const PRODUCT: &str = "panel";
const CATALOG: &str = "hosting.app.catalog";
const OFFER: &str = "hosting.app.offer";
const ZONE: &str = "hosting.app.zone";
const ABOUT: &str = "hosting.app.about";
const INSTALL: &str = "hosting.app.install";
const SHOW: &str = "hosting.app.show";

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_app",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["host", "hosting", "hosting_site"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.require::<dyn HostExecutor>()
        .require::<dyn HostingUsers>()
        .require::<dyn DnsProvider>()
        .require::<dyn Texts>()
        .function(functions::catalog())
        .function(functions::offer())
        .function(functions::zone())
        .view(ABOUT, ViewSpec::new(Level::Admin))
        .view(INSTALL, ViewSpec::new(Level::Admin))
        .view(SHOW, ViewSpec::new(Level::Admin))
        .menu(
            MenuNode::new("panel/apps", CATALOG)
                .label("hosting.app.menu")
                .icon("layout-grid")
                .order(5),
        )
        .contribute(
            DashboardWidget::new(WidgetKind::Offer, OFFER)
                .title("hosting.app.offer.title")
                .screen(CATALOG)
                .level(Level::Admin),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
