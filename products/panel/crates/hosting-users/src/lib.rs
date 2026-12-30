pub mod api;
mod asked;
mod close;
mod component;
mod config;
mod confirm;
mod edit;
mod files;
mod form;
mod functions;
mod hints;
mod host;
mod lifecycle;
mod limit;
mod lookup;
mod making;
mod naming;
mod password;
mod provision;
mod removal;
mod repair;
mod rows;
mod user;
mod watch;

use keel::prelude::*;
use keel::sdk::limit::Unit;
use keel::sdk::system::TaskRunner;
use keel_host::api::HostExecutor;

use api::{
    HostNaming, HostingHomes, HostingTransfer, HostingUserFigure, HostingUserWatch, HostingUsers,
};
use asked::Asked;
use config::{HostingConfig, SECTION};
use form::Offered;
use lookup::Lookup;
use making::Making;
use naming::Policy;
use rows::Figures;
use watch::Watches;

const PRODUCT: &str = "panel";
const LIMIT: &str = "hosting.users";
const LIMIT_DEFAULT: u64 = 10;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_hosting");

pub static MODULE: ModuleDef = ModuleDef {
    id: "hosting",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["auth", "host", "notify", "task"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(
        AssistantRight::Read,
        &["hosting.user.list", "hosting.user.get"],
    );
    let policy = Arc::new(Policy::default());
    let started = Arc::clone(&policy);
    let checking = Arc::clone(&policy);
    let provisioning = Arc::clone(&policy);
    let asked = Arc::new(Asked::default());
    let asked_by_create = Arc::clone(&asked);
    let asked_by_provision = Arc::clone(&asked);
    let asked_by_repair = Arc::clone(&asked);
    let offered = Arc::new(Offered::default());
    let filling = Arc::clone(&offered);
    let figures = Arc::new(Figures::default());
    let counting = Arc::clone(&figures);
    let watches = Arc::new(Watches::default());
    let watching = Arc::clone(&watches);
    let homes = Arc::new(files::Homes::default());
    let housing = Arc::clone(&homes);
    let transfer = Arc::clone(&homes);
    r.require::<dyn HostExecutor>()
        .require::<dyn TaskRunner>()
        .provide::<dyn HostingUsers>(Arc::new(Lookup))
        .provide::<dyn HostNaming>(policy)
        .provide::<dyn HostingHomes>(homes)
        .provide::<dyn HostingTransfer>(transfer)
        .provide::<Making>(Arc::new(Making::default()))
        .provide::<Watches>(watches)
        .function(functions::list(figures))
        .function(functions::get())
        .function(functions::create())
        .function(edit::edit(Arc::clone(&offered)))
        .function(edit::values(Arc::clone(&offered)))
        .function(password::password())
        .function(provision::provision(Arc::clone(&offered)))
        .function(provision::defaults(offered))
        .function(repair::repair(asked))
        .function(close::close())
        .function(functions::delete())
        .function(functions::options())
        .function(files::list())
        .function(files::mkdir())
        .function(files::rename())
        .function(files::delete())
        .function(files::chmod())
        .function(files::upload())
        .function(files::download())
        .function(files::apply())
        .view(
            files::VIEW,
            ViewSpec::new(Level::User).permission(files::READ).menu(
                MenuNode::new("panel/files", files::VIEW)
                    .label("hosting.file-manager.title")
                    .icon("folder")
                    .order(20),
            ),
        )
        .permission("hosting.user.read", &[Level::User, Level::Reseller])
        .permission("hosting.user.manage", &[Level::User, Level::Reseller])
        .permission(files::READ, &[Level::User, Level::Reseller])
        .permission(files::MANAGE, &[Level::User, Level::Reseller])
        .menu(
            MenuNode::new("panel/users", "hosting.user.list")
                .icon("users")
                .order(70),
        )
        .before(functions::CREATE, move |call| {
            functions::check_name(call, Arc::clone(&checking), Arc::clone(&asked_by_create))
        })
        .before(provision::PROVISION, move |call| {
            functions::check_login(
                call,
                Arc::clone(&provisioning),
                Arc::clone(&asked_by_provision),
            )
        })
        .before(repair::REPAIR, move |call| {
            repair::check(call, Arc::clone(&asked_by_repair))
        })
        .within(functions::CREATE, limit::enforce)
        .contribute(
            LimitDef::new(LIMIT, Unit::Count)
                .default(LIMIT_DEFAULT)
                .unlimited(true),
        )
        .contribute(
            DashboardShortcut::new(
                "hosting.user.create",
                "hosting.user.shortcut.create",
                "user-plus",
            )
            .order(20),
        )
        .contribute(component::definition())
        .contribute(lifecycle::contribution())
        .contribute(confirm::source())
        .contribute(removal::problems())
        .contribute(ConfigSection::new::<HostingConfig>(SECTION))
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .start(move |ctx| async move {
            lifecycle::interrupted(&ctx).await?;
            filling.fill(
                ctx.contributions::<LimitDef>(),
                ctx.contributions::<LimitUsage>(),
            );
            counting.fill(ctx.contributions::<HostingUserFigure>())?;
            watching.fill(ctx.contributions::<HostingUserWatch>());
            housing.attach(&ctx)?;
            started.attach(ctx.require::<dyn HostExecutor>()?);
            ctx.spawn(started.follow());
            Ok(())
        })
        .ready(lifecycle::unfinished);
    Ok(())
}
