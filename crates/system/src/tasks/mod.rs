pub mod api;

mod config;
mod download;
mod entity;
mod functions;
mod leader;
mod log;
mod order;
mod runner;
mod sink;
mod worker;

use keel_sdk::prelude::*;
use keel_sdk::system::{
    AdvisoryLock, Caller, ContextExt, LiveEvents, ParamMasker, TaskGate, TaskRunner,
};

pub use config::SECTION;
pub use download::{ERROR_NO_FILE, FUNCTION as DOWNLOAD_FUNCTION};
pub use functions::{LOG_TAIL, PERMISSION_MANAGE as MANAGE, PERMISSION_READ as READ};
pub use leader::LOCK_KEY;
pub use log::{
    DIRECTORY as LOG_DIRECTORY, LOG_EXTENSION, OUTPUT_EXTENSION, log_path, output_path,
    tail as log_tail,
};
pub use order::OUTSIDE_CEILING;
pub use runner::{
    ERROR_FINISHED, ERROR_INTERRUPTED, ERROR_NOT_FOUND, ERROR_NOT_LOCAL, ERROR_NOT_RUNNING,
    FRAME_KIND,
};
pub use worker::{POLL, STOP_GRACE};

pub const FUNCTIONS: [&str; 4] = ["task.list", "task.get", "task.cancel", "task.download"];
pub const MENU_PATH: &str = "monitor/tasks";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations/tasks").table("keel_migration_task");

pub static MODULE: ModuleDef = ModuleDef {
    id: "task",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.for_assistants(AssistantRight::Read, &["task.list"]);
    let runner = Arc::new(runner::Runner::new());
    let provided: Arc<dyn TaskRunner> = runner.clone();
    let started = runner.clone();
    let readied = runner.clone();
    let stopped = runner.clone();
    r.provide::<dyn TaskRunner>(provided)
        .provide::<api::Drain>(Arc::new(api::Drain::new(runner)))
        .require::<dyn Caller>()
        .require::<dyn AdvisoryLock>()
        .require::<dyn LiveEvents>()
        .require::<dyn ParamMasker>()
        .require::<dyn TaskGate>()
        .contribute(ConfigSection::new::<config::TaskConfig>(SECTION))
        .contribute(
            DashboardWidget::list("task.list", 5)
                .order(40)
                .columns(["function", "createdAt", "finishedAt", "state"])
                .row_action("open"),
        )
        .function(functions::list())
        .function(functions::get())
        .function(functions::cancel())
        .function(download::download())
        .permission(READ, &[Level::User, Level::Reseller])
        .permission(MANAGE, &[Level::User, Level::Reseller])
        .menu(
            MenuNode::new(MENU_PATH, "task.list")
                .icon("list-checks")
                .order(40)
                .divided(),
        )
        .i18n("en", include_str!("../../i18n/tasks/en.json"))
        .i18n("ru", include_str!("../../i18n/tasks/ru.json"))
        .start(move |ctx| async move {
            started.start(runner::Seams {
                db: ctx.db(),
                clock: ctx.require::<dyn Clock>()?,
                live: ctx.require::<dyn LiveEvents>()?,
                masker: ctx.require::<dyn ParamMasker>()?,
                gate: ctx.require::<dyn TaskGate>()?,
                data_dir: ctx.data_dir().to_path_buf(),
                max_running: usize::from(ctx.config::<config::TaskConfig>()?.max_running),
            });
            Ok(())
        })
        .ready(move |ctx| async move {
            let worker = worker::Worker::new(
                readied.shared()?.clone(),
                ctx.clone(),
                ctx.require::<dyn Caller>()?,
                ctx.require::<dyn AdvisoryLock>()?,
            );
            ctx.spawn(worker.run());
            Ok(())
        })
        .stop(move || async move {
            match stopped.shared() {
                Ok(shared) => worker::drain(shared, STOP_GRACE).await,
                Err(_) => Ok(()),
            }
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_provides_the_runner_and_the_drain_and_requires_the_kernel_seams() {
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
                ("task.list", Kind::List, Mode::Read, Level::User),
                ("task.get", Kind::Get, Mode::Read, Level::User),
                ("task.cancel", Kind::Action, Mode::Write, Level::User),
                ("task.download", Kind::Download, Mode::Read, Level::User),
            ]
        );
        let names: Vec<&str> = functions.iter().map(|(name, ..)| *name).collect();
        assert_eq!(names, FUNCTIONS);
        for def in &registrations.functions {
            def.descriptor().expect("the descriptor compiles");
            assert_eq!(def.key(), Some("id"));
            assert_eq!(
                def.owned().map(|owned| owned.table.as_str()),
                Some("task_job")
            );
            let permission = if def.name() == "task.cancel" {
                MANAGE
            } else {
                READ
            };
            assert_eq!(def.access().permission.as_deref(), Some(permission));
        }
        let permissions: Vec<(&str, &[Level])> = registrations
            .permissions
            .iter()
            .map(|def| (def.key.as_str(), def.defaults.as_slice()))
            .collect();
        assert_eq!(
            permissions,
            [
                (READ, &[Level::User, Level::Reseller][..]),
                (MANAGE, &[Level::User, Level::Reseller][..]),
            ]
        );
        let sections: Vec<&str> = registrations
            .contributions
            .of::<ConfigSection>()
            .map(ConfigSection::key)
            .collect();
        assert_eq!(sections, [SECTION]);
        assert_eq!(registrations.menu.len(), 1);
        assert_eq!(registrations.menu[0].path(), MENU_PATH);
        assert_eq!(registrations.menu[0].func(), "task.list");
        assert!(registrations.provides.get::<dyn TaskRunner>().is_some());
        assert!(registrations.provides.get::<api::Drain>().is_some());
        let required: Vec<&str> = registrations
            .requires
            .iter()
            .map(|key| key.name())
            .collect();
        assert_eq!(required.len(), 5);
        assert!(required.iter().any(|name| name.ends_with("Caller")));
        assert!(required.iter().any(|name| name.ends_with("AdvisoryLock")));
        assert!(required.iter().any(|name| name.ends_with("LiveEvents")));
        assert!(required.iter().any(|name| name.ends_with("ParamMasker")));
        assert!(required.iter().any(|name| name.ends_with("TaskGate")));
        let languages: Vec<&str> = registrations
            .i18n
            .iter()
            .map(|bundle| bundle.lang.as_str())
            .collect();
        assert_eq!(languages, ["en", "ru"]);
        assert!(registrations.start.is_some());
        assert!(registrations.stop.is_some());
        assert_eq!(MODULE.id, "task");
        assert_eq!(MODULE.sdk, VERSION);
        assert_eq!(
            MODULE.migrations.map(|migrations| migrations.ledger()),
            Some("keel_migration_task")
        );
        assert_eq!(STOP_GRACE.as_secs(), 20);
    }
}
