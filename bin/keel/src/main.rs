fn main() -> keel::ExitCode {
    let runtime = keel::Runtime::new()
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
        .frontend(keel::embed_frontend!("../../frontend/dist/shell"));
    #[cfg(feature = "cluster")]
    let runtime = runtime
        .module(&keel_system::cluster::MODULE)
        .module(&keel_system::cluster::LINKS);
    #[cfg(feature = "plugins")]
    let runtime = runtime.module(&keel_system::plugins::MODULE);
    #[cfg(feature = "demo")]
    let runtime = runtime.product(&keel_demo::MANIFEST);
    #[cfg(feature = "dns")]
    let runtime = runtime
        .product(&keel_dns::MANIFEST)
        .command(&keel_dns::COMMAND);
    #[cfg(feature = "kube")]
    let runtime = runtime.product(&keel_kube::MANIFEST);
    #[cfg(feature = "panel")]
    let runtime = runtime
        .product(&keel_panel::MANIFEST)
        .command(&keel_panel::COMMAND);
    #[cfg(feature = "webmail")]
    let runtime = runtime.mount(&keel_panel::WEBMAIL);
    #[cfg(feature = "containers")]
    let runtime = runtime
        .product(&keel_containers::MANIFEST)
        .command(&keel_containers::COMMAND);
    #[cfg(feature = "guard")]
    let runtime = runtime
        .product(&keel_guard::MANIFEST)
        .command(&keel_guard::COMMAND);
    #[cfg(feature = "vm")]
    let runtime = runtime
        .product(&keel_vm::MANIFEST)
        .command(&keel_vm::COMMAND);
    runtime.run()
}
