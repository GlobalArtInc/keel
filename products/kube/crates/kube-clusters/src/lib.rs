mod cluster;
mod clusters;
mod component;
mod workload;
mod workloads;

use keel::prelude::*;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_kube");

pub static MODULE: ModuleDef = ModuleDef {
    id: "kube",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.function(clusters::list())
        .function(clusters::options())
        .function(workloads::list())
        .function(workloads::namespaces())
        .permission("kube.cluster.read", &[])
        .permission("kube.cluster.manage", &[])
        .permission("kube.workload.read", &[])
        .permission("kube.workload.operate", &[])
        .permission("kube.workload.edit", &[])
        .permission("kube.workload.logs", &[])
        .permission("kube.secret.read", &[])
        .section(MenuSection::new("kube/resources", "kube.menu.title", "cloud").order(10))
        .menu(
            MenuNode::new("kube/resources/clusters", "kube.cluster.list")
                .icon("cloud")
                .order(10),
        )
        .menu(
            MenuNode::new("kube/resources/workloads", "kube.workload.list")
                .icon("boxes")
                .order(20),
        )
        .contribute(component::definition())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}
