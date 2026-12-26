mod address;
pub mod api;
mod change;
mod charts;
mod command;
mod component;
mod entity;
mod flux;
mod keep;
mod page;
mod reader;
mod reason;
mod repositories;
mod verdict;
mod words;

use keel::prelude::*;
use keel::sdk::system::{AdvisoryLock, Caller, PermissionCatalogue, SecretCipher, Texts};
use keel_kube_clusters::api::{CHARTS_PATH, Charts, REPOSITORIES_PATH};

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_kube_chart");

pub static MODULE: ModuleDef = ModuleDef {
    id: "kube_chart",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["kube", "cron"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let reader = Arc::new(reader::Reader::default());
    let running = Arc::clone(&reader);
    r.require::<dyn AdvisoryLock>()
        .require::<dyn Caller>()
        .require::<dyn Components>()
        .require::<dyn PermissionCatalogue>()
        .require::<dyn SecretCipher>()
        .require::<dyn Texts>()
        .provide::<reader::Reader>(Arc::clone(&reader))
        .provide::<dyn Charts>(Arc::new(verdict::Verdicts))
        .function(reader::refreshed())
        .contribute(reader.job())
        .ready(move |ctx| async move {
            running.attach(&ctx)?;
            ctx.spawn(running.run());
            Ok(())
        })
        .function(charts::list())
        .function(page::get())
        .function(flux::get())
        .function(repositories::list())
        .function(repositories::get())
        .function(repositories::options())
        .function(change::create())
        .function(change::edit())
        .function(change::refresh())
        .function(change::delete())
        .before(change::CREATE, change::judge)
        .before(change::EDIT, change::judge)
        .permission(repositories::READ, &[])
        .permission(change::MANAGE, &[])
        .menu(MenuNode::new(CHARTS_PATH, charts::LIST).order(20))
        .menu(MenuNode::new(REPOSITORIES_PATH, repositories::LIST).order(30))
        .contribute(component::definition())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
