mod absent;
mod access;
mod address;
pub mod api;
mod assigned;
mod autoscaling;
mod cluster;
mod cluster_page;
mod clusters;
mod component;
mod connect;
mod custom_kinds;
mod custom_list;
mod custom_options;
mod definition_list;
mod edit;
mod event_list;
mod flux_page;
mod given;
mod helm;
mod helm_sources;
mod kinds;
mod lanes;
mod load;
mod log_tail;
mod managers;
mod namespace_facts;
mod namespace_list;
mod namespaces;
mod node_facts;
mod node_list;
mod object_actions;
mod object_create;
mod object_draft;
mod object_facts;
mod object_list;
mod object_page;
mod object_place;
mod object_risks;
mod object_yaml;
mod pending_pods;
mod pod_list;
mod pod_log;
mod pod_terminal;
mod poll;
mod probe;
mod recheck;
mod rights;
mod samples;
mod search;
mod secrets;
mod served;
mod service_list;
mod showing;
mod snapshot;
mod snapshots;
mod standing;
mod store;
mod terminal_session;
mod workload;
mod workload_actions;
mod workload_diff;
mod workload_log;
mod workload_page;
mod workload_refusal;
mod workload_yaml;
mod workloads;

use keel::prelude::*;
use keel::sdk::system::SecretCipher;

use connect::{ClusterAccess, ClusterCheck, ClusterCreate};
use edit::{ClusterEdit, ClusterEditCheck};

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_kube");

pub static MODULE: ModuleDef = ModuleDef {
    id: "kube",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["cron"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let poller = Arc::new(poll::Poller::default());
    let stored = Arc::new(api::Stored::default());
    let (polling, stopping) = (Arc::clone(&poller), Arc::clone(&poller));
    let opening = Arc::clone(&stored);
    let reader = object_list::Reader::new(Arc::clone(&stored), poller.sheets());
    let flux = flux_page::Flux::new(Arc::clone(&stored), poller.sheets());
    let sources = helm_sources::Sources::new(Arc::clone(&stored), poller.sheets());
    let lanes = Arc::new(workload_actions::Lanes::new(poller.sheets()));
    r.require::<dyn SecretCipher>()
        .require::<dyn Components>()
        .require::<dyn SettingsSource>()
        .provide::<dyn api::Clusters>(stored)
        .provide::<dyn api::HelmSources>(Arc::new(sources))
        .function(poll::polled())
        .contribute(Arc::clone(&poller).job())
        .attach(move |ctx| async move {
            opening.attach(&ctx)?;
            polling.attach(&ctx)
        })
        .stop(move || async move {
            stopping.stop().await;
            Ok(())
        })
        .function(connect::manifest())
        .function(connect::get())
        .function(connect::check())
        .function(connect::create())
        .function(connect::access())
        .function(edit::edit())
        .function(edit::check())
        .function(recheck::recheck(&poller))
        .function(connect::delete())
        .before(connect::MANIFEST, given::declared_only::<given::Wanted>)
        .before(connect::CHECK, given::declared_only::<ClusterCheck>)
        .before(connect::CREATE, given::declared_only::<ClusterCreate>)
        .before(connect::CREATE, connect::probe_create)
        .before(connect::ACCESS, given::declared_only::<ClusterAccess>)
        .before(connect::ACCESS, connect::probe_access)
        .before(edit::EDIT, given::declared_only::<ClusterEdit>)
        .before(edit::EDIT, edit::probe)
        .before(edit::CHECK, given::declared_only::<ClusterEditCheck>)
        .function(clusters::list())
        .function(clusters::options())
        .function(cluster_page::overview())
        .function(load::get())
        .function(workloads::list())
        .function(workloads::namespaces())
        .function(workload_page::get())
        .function(workload_actions::restart(&lanes))
        .function(workload_actions::scale(&lanes))
        .function(workload_actions::delete_pod(&lanes))
        .function(workload_actions::rollback(&lanes))
        .function(workload_actions::changed())
        .function(workload_yaml::get())
        .function(workload_yaml::check())
        .function(workload_actions::apply_yaml(&lanes))
        .permission("kube.cluster.read", &[])
        .permission("kube.cluster.manage", &[])
        .permission("kube.pod.terminal", &[])
        .permission("kube.workload.read", &[])
        .permission("kube.workload.operate", &[])
        .permission("kube.workload.edit", &[])
        .permission("kube.workload.logs", &[])
        .permission("kube.secret.read", &[])
        .section(
            MenuSection::new("kube/resources", "kube.menu.title", "ship-wheel")
                .order(10)
                .own_menu()
                .switcher(
                    MenuSwitcher::new("kube.menu.cluster", clusters::OPTIONS, api::CLUSTER_PARAM)
                        .narrow(
                            "kube.menu.namespaces",
                            namespaces::OPTIONS,
                            api::NAMESPACES_PARAM,
                        )
                        .all(clusters::LIST, "kube.menu.all_clusters")
                        .edit(edit::EDIT, "kube.menu.edit_cluster")
                        .create(connect::CREATE, "kube.menu.connect_cluster"),
                ),
        )
        .menu(
            MenuNode::new("kube/resources/overview", cluster_page::OVERVIEW)
                .label("kube.menu.overview")
                .icon("layout-dashboard")
                .order(10),
        )
        .contribute(component::definition())
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    workload_log::register(r);
    object_page::register(r);
    pod_log::register(r);
    pod_terminal::register(r);
    object_yaml::register(r, &lanes);
    object_actions::register(r, &lanes);
    object_create::register(r, &lanes, &poller);
    kinds::register(r, &reader);
    secrets::register(r, &reader);
    custom_list::register(r, &reader);
    flux_page::register(r, flux);
    autoscaling::register(r, reader);
    rights::register(r);
    Ok(())
}
