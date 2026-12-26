mod charts;
mod component;
mod installed;
mod poll;
mod release;
mod releases;

use keel::prelude::*;
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel_kube_clusters::api::{Clusters, RELEASES_PATH, Releases};

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_kube_release");

pub static MODULE: ModuleDef = ModuleDef {
    id: "kube_release",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["kube", "cron"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let poller = Arc::new(poll::Poller::default());
    let (polling, stopping) = (Arc::clone(&poller), Arc::clone(&poller));
    r.require::<dyn Clusters>()
        .require::<dyn Components>()
        .require::<dyn Texts>()
        .require::<dyn PermissionCatalogue>()
        .provide::<poll::Poller>(Arc::clone(&poller))
        .provide::<dyn Releases>(Arc::new(installed::Installed {
            poller: Arc::clone(&poller),
        }))
        .function(poll::polled())
        .contribute(poller.job())
        .attach(move |ctx| async move { polling.attach(&ctx) })
        .stop(move || async move {
            stopping.stop().await;
            Ok(())
        })
        .function(releases::list())
        .function(releases::namespaces())
        .permission("kube.release.read", &[])
        .menu(MenuNode::new(RELEASES_PATH, "kube.release.list").order(10))
        .contribute(component::definition())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
