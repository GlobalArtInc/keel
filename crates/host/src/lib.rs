mod address;
pub mod api;
mod config;
mod frame;
mod local;
mod machine;
mod remote;
mod routed;
mod summary;
mod term;

use keel_sdk::ProgramSetup;
use keel_sdk::prelude::*;
use keel_sdk::system::{NodeLinks, PluginLauncher, Texts};

use address::Addresses;
use api::{HostExecutor, Setup};
use config::{HostConfig, SECTION};
use local::Local;
use machine::Machine;
use routed::Routed;

pub static MODULE: ModuleDef = ModuleDef {
    id: "host",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(
        AssistantRight::Read,
        &[
            "host.address.list",
            "host.address.get",
            "host.system.get",
            "host.system.summary",
        ],
    );
    let local = Arc::new(Local::default());
    let routed = Arc::new(Routed::new(Arc::clone(&local)));
    let attached = Arc::clone(&routed);
    let machine = Arc::new(Machine::new(routed.clone()));
    let started = Arc::clone(&machine);
    let setup = Arc::new(Setup::new(routed.clone()));
    let addresses = Arc::new(Addresses::new(address::Kernel));
    address::register(r, &addresses);
    r.provide::<dyn HostExecutor>(routed)
        .provide::<dyn PluginLauncher>(local)
        .provide::<dyn ProgramSetup>(setup)
        .require::<dyn Texts>()
        .function(machine::get(Arc::clone(&machine)))
        .function(summary::get(Arc::clone(&machine)))
        .contribute(
            DashboardWidget::props(summary::SUMMARY)
                .level(Level::Admin)
                .order(130)
                .aside()
                .stacked(),
        )
        .contribute(machine::cpu(Arc::clone(&machine)))
        .contribute(machine::memory(Arc::clone(&machine)))
        .contribute(machine::disk(machine))
        .contribute(ConfigSection::new::<HostConfig>(SECTION))
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move {
            addresses.attach(&ctx)?;
            let config = ctx.config::<HostConfig>()?;
            let links = ctx.require::<dyn NodeLinks>().ok();
            if !attached.attach(config.target(), links) {
                tracing::warn!("the host module was attached twice; the first socket stands");
            }
            Ok(())
        })
        .start(move |ctx| async move { started.start(&ctx) });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_registers_its_services_its_functions_its_section_its_dictionaries_its_settings_its_menu_node_the_system_card_and_three_series()
     {
        let mut registrar = Registrar::new(MODULE.id);
        (MODULE.init)(&mut registrar).expect("init registers");
        let registrations = registrar
            .into_registrations()
            .expect("the registrations are valid");
        let functions: Vec<(&str, Kind, Mode, Level)> = registrations
            .functions
            .iter()
            .map(|def| (def.name(), def.kind(), def.mode(), def.access().level))
            .collect();
        assert_eq!(
            functions,
            [
                (address::LIST, Kind::List, Mode::Read, Level::Admin),
                (address::GET, Kind::Get, Mode::Read, Level::Admin),
                (address::EDIT, Kind::Form, Mode::Write, Level::Admin),
                (address::MAIN, Kind::Action, Mode::Write, Level::Admin),
                (address::OPTIONS, Kind::Options, Mode::Read, Level::User),
                (address::OPTIONS6, Kind::Options, Mode::Read, Level::User),
                (machine::GET, Kind::Get, Mode::Read, Level::Admin),
                (summary::SUMMARY, Kind::Get, Mode::Read, Level::Admin)
            ]
        );
        for function in &registrations.functions {
            function.descriptor().expect("the descriptor compiles");
            assert!(function.owned().is_none());
            assert_eq!(function.access().permission, None);
        }
        let widgets: Vec<(&str, WidgetKind, i32, bool, bool)> = registrations
            .contributions
            .of::<DashboardWidget>()
            .map(|widget| {
                (
                    widget.func(),
                    widget.kind(),
                    widget.order_value(),
                    widget.aside_value(),
                    widget.stacked_value(),
                )
            })
            .collect();
        assert_eq!(
            widgets,
            [(summary::SUMMARY, WidgetKind::Props, 130, true, true)]
        );
        let series: Vec<(&str, &str, u64, bool)> = registrations
            .contributions
            .of::<keel_sdk::StatCollector>()
            .map(|collector| {
                (
                    collector.key(),
                    collector.unit().as_str(),
                    collector.interval().as_secs(),
                    collector.is_per_account(),
                )
            })
            .collect();
        assert_eq!(
            series,
            [
                (machine::CPU_BUSY, "percent", 60, false),
                (machine::MEMORY_USED, "percent", 60, false),
                (machine::DISK_USED, "percent", 60, false),
            ]
        );
        let menu: Vec<(&str, &str)> = registrations
            .menu
            .iter()
            .map(|node| (node.path(), node.func()))
            .collect();
        assert_eq!(menu, [(address::MENU_PATH, address::LIST)]);
        let settings: Vec<(&str, Level)> = registrations
            .contributions
            .of::<SettingDef>()
            .map(|setting| (setting.key(), setting.level_value()))
            .collect();
        assert_eq!(
            settings,
            [
                (address::OUTSIDE_KEY, Level::Admin),
                (address::MAIN_KEY, Level::Admin)
            ]
        );
        assert_eq!(
            registrations.requires,
            [
                keel_sdk::runtime::ServiceKey::of::<dyn SettingsSource>(),
                keel_sdk::runtime::ServiceKey::of::<dyn Texts>()
            ]
        );
        assert_eq!(registrations.provides.keys().count(), 4);
        assert!(
            registrations
                .provides
                .get::<dyn keel_sdk::ServerAddresses>()
                .is_some()
        );
        assert!(registrations.provides.get::<dyn HostExecutor>().is_some());
        assert!(registrations.provides.get::<dyn PluginLauncher>().is_some());
        assert!(registrations.provides.get::<dyn ProgramSetup>().is_some());
        let languages: Vec<&str> = registrations
            .i18n
            .iter()
            .map(|bundle| bundle.lang.as_str())
            .collect();
        assert_eq!(languages, ["en", "ru"]);
        let sections: Vec<&ConfigSection> =
            registrations.contributions.of::<ConfigSection>().collect();
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].key(), "host");
        assert!(MODULE.migrations.is_none());
        assert!(MODULE.requires.is_empty());
    }
}
