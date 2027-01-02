pub mod api;
mod component;
mod config;
mod figure;
mod functions;
mod host;
mod lifecycle;
mod limit;
mod links;
mod modules;
mod names;
mod overrides;
mod own;
mod page;
mod problems;
mod publish;
mod record;
mod service;
mod site;
mod stats;
mod svc;
mod target;
mod widget;

use keel::prelude::*;
use keel::sdk::ServerAddresses;
use keel::sdk::limit::Unit;
use keel::sdk::system::{AccountSource, Caller, PanelNames, PermissionCatalogue, TaskRunner};
use keel_host::api::HostExecutor;
use keel_hosting_users::api::{HostingHomes, HostingUsers};

use host::{Blocks, NGINX_CHECK, POOL_TEMPLATE, Renderer, SERVER_TEMPLATE};

const PRODUCT: &str = "panel";
const LIMIT: &str = "hosting.site.max";
const LIMIT_DEFAULT: u64 = 10;
const COUNT: &str = "hosting.site.count";
const TOTAL: &str = "hosting.site.total";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_hosting_site");

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting_site",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[
        "host", "hosting", "cron", "notify", "settings", "stats", "task",
    ],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(
        AssistantRight::Read,
        &["hosting.site.list", "hosting.site.get"],
    );
    let turn = Arc::new(Blocks::default());
    let renderer = Arc::new(Renderer::new(Arc::clone(&turn)));
    let started = Arc::clone(&renderer);
    let catching_up = Arc::clone(&renderer);
    let emptying = Arc::clone(&renderer);
    let linked = Arc::clone(&renderer);
    let named = Arc::clone(&renderer);
    r.require::<dyn HostExecutor>()
        .require::<dyn HostingUsers>()
        .require::<dyn HostingHomes>()
        .require::<dyn AccountSource>()
        .require::<dyn ServerAddresses>()
        .require::<dyn Caller>()
        .require::<dyn PanelNames>()
        .require::<dyn PermissionCatalogue>()
        .require::<dyn TaskRunner>()
        .require::<dyn api::DnsProvider>()
        .provide::<dyn api::Sites>(renderer)
        .function(functions::list())
        .function(widget::sites(COUNT, TOTAL))
        .function(functions::get())
        .function(functions::create(Arc::clone(&turn)))
        .function(functions::defaults())
        .function(functions::edit(Arc::clone(&turn)))
        .function(functions::delete(Arc::clone(&turn)))
        .function(publish::publish(Arc::clone(&turn)))
        .function(publish::retarget(Arc::clone(&turn)))
        .function(publish::unpublish())
        .function(publish::admitted())
        .function(functions::open_zone())
        .function(functions::php())
        .function(modules::page())
        .function(modules::releases())
        .function(modules::options())
        .function(modules::save())
        .function(modules::follow())
        .function(config::get(Arc::clone(&turn)))
        .function(config::set(Arc::clone(&turn)))
        .before(config::SET, {
            let turn = Arc::clone(&turn);
            move |call| config::trial(call, Arc::clone(&turn))
        })
        .view(
            config::VIEW,
            ViewSpec::new(Level::Admin).menu(
                MenuNode::new("monitor/config", config::VIEW)
                    .label("hosting.site.config-editor.title")
                    .icon("file-code")
                    .order(80),
            ),
        )
        .permission("hosting.site.read", &[Level::User, Level::Reseller])
        .permission("hosting.site.manage", &[Level::User, Level::Reseller])
        .menu(
            MenuNode::new("panel/web/sites", "hosting.site.list")
                .icon("globe")
                .order(10),
        )
        .section(MenuSection::new("panel/web", "hosting.site.menu.web", "globe").order(10))
        .within("hosting.site.create", limit::enforce)
        .within("hosting.user.delete", limit::refuse_busy_users)
        .within(own::SET, own::refuse_address)
        .contribute(
            LimitDef::new(LIMIT, Unit::Count)
                .default(LIMIT_DEFAULT)
                .unlimited(true),
        )
        .contribute(component::definition())
        .contribute(limit::usage())
        .contribute(figure::sites())
        .contribute(stats::sites(COUNT))
        .contribute(stats::total(TOTAL))
        .contribute(widget::widget())
        .contribute(widget::shortcut())
        .contribute(svc::kind(Arc::clone(&turn)))
        .contribute(problems::source(Arc::clone(&turn)))
        .contribute(problems::stuck())
        .contribute(problems::links(linked))
        .contribute(own::problem(named))
        .contribute(lifecycle::contribution(turn, emptying))
        .contribute(
            ConfigTemplate::new(
                SERVER_TEMPLATE,
                include_str!("../templates/panel/nginx-site.conf.j2"),
            )
            .validate(NGINX_CHECK),
        )
        .contribute(ConfigTemplate::new(
            POOL_TEMPLATE,
            include_str!("../templates/panel/php-fpm-pool.conf.j2"),
        ))
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .start(move |ctx| async move { started.attach(&ctx) })
        .ready(move |ctx| async move { catching_up.catch_up(ctx).await });
    Ok(())
}
