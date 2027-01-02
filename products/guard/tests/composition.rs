use keel_testkit::{Builder, Harness, tokio};
use serde_json::json;

fn platform() -> Builder {
    Harness::new()
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::audit::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::webhooks::MODULE)
        .module(&keel_system::update::MODULE)
        .module(&keel_system::backup::MODULE)
        .module(&keel_system::peers::MODULE)
        .module(&keel_system::svc::MODULE)
        .module(&keel_system::stats::MODULE)
}

async fn modules(composed: Builder) -> Vec<String> {
    let harness = composed.boot().await;
    let modules = harness.modules();
    harness.finish().await;
    println!("composed: {}", modules.join(" "));
    modules
}

#[tokio::test]
async fn the_firewall_is_composed_alone_without_the_module_cluster() {
    let modules = modules(platform().product(&keel_guard::MANIFEST)).await;
    assert!(modules.iter().any(|id| id == "guard"));
    assert!(modules.iter().all(|id| id != "cluster"));
}

#[tokio::test]
async fn the_firewall_is_composed_with_the_products_of_a_release_without_the_module_cluster() {
    let transfer = tempfile::tempdir().unwrap();
    let released = platform()
        .product(&keel_dns::MANIFEST)
        .product(&keel_kube::MANIFEST)
        .product(&keel_panel::MANIFEST)
        .product(&keel_containers::MANIFEST)
        .product(&keel_guard::MANIFEST)
        .product(&keel_vm::MANIFEST)
        .section("hosting", json!({ "transfer_dir": transfer.path() }));
    let modules = modules(released).await;
    assert!(modules.iter().any(|id| id == "guard"));
    assert!(modules.iter().all(|id| id != "cluster"));
}
