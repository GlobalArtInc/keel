mod entity;
mod functions;
mod input;
mod keeper;
mod lifecycle;
mod refusal;
mod timing;
mod words;

use keel::prelude::*;
use keel::sdk::limit::Unit;
use keel::sdk::schemars::json_schema;
use keel::sdk::system::ContextExt;
use keel_host::api::HostExecutor;
use keel_hosting_users::api::HostingUsers;

pub use keeper::{Keeper, stamped};

const READ: &str = "hosting.schedule.read";
const MANAGE: &str = "hosting.schedule.manage";
const LIMIT: &str = "hosting.schedule.max";
const LIMIT_DEFAULT: u64 = 20;
const COMPONENT: &str = "hosting.schedule";
const KEEP: &str = "hosting.schedule.keep";
const KEEP_DEFAULT: u64 = 50;
const STATE_PENDING: &str = "pending";
const STATE_ACTIVE: &str = "active";
const STATE_SUSPENDED: &str = "suspended";
const STATE_ERROR: &str = "error";

pub(crate) fn register(r: &mut Registrar) {
    r.for_assistants(
        AssistantRight::Read,
        &[functions::LIST, functions::RUN_LIST],
    );
    let keeper = Arc::new(Keeper::default());
    let started = Arc::clone(&keeper);
    let following = Arc::clone(&keeper);
    r.require::<dyn HostExecutor>()
        .require::<dyn HostingUsers>()
        .provide::<Keeper>(Arc::clone(&keeper))
        .function(functions::list())
        .function(functions::get())
        .function(functions::users())
        .function(functions::timezones())
        .function(functions::preview())
        .function(functions::form())
        .function(functions::recompute())
        .function(functions::create(Arc::clone(&keeper)))
        .function(functions::edit(Arc::clone(&keeper)))
        .function(functions::delete(Arc::clone(&keeper)))
        .function(functions::switch(Arc::clone(&keeper)))
        .function(functions::confirm(Arc::clone(&keeper)))
        .function(functions::run_list())
        .function(functions::run_get())
        .permission(READ, &[Level::User, Level::Reseller])
        .permission(MANAGE, &[Level::User, Level::Reseller])
        .menu(
            MenuNode::new("panel/schedule", functions::LIST)
                .icon("clock")
                .order(65),
        )
        .contribute(
            LimitDef::new(LIMIT, Unit::Count)
                .default(LIMIT_DEFAULT)
                .unlimited(true),
        )
        .contribute(
            SettingDef::new(
                KEEP,
                json_schema!({ "type": "integer", "minimum": 10, "maximum": 500 }),
            )
            .default(KEEP_DEFAULT),
        )
        .contribute(lifecycle::component())
        .contribute(lifecycle::usage())
        .contribute(lifecycle::account(Arc::clone(&keeper)))
        .contribute(lifecycle::users(keeper))
        .contribute(lifecycle::backup())
        .i18n("en", include_str!("../../i18n/en.json"))
        .i18n("ru", include_str!("../../i18n/ru.json"))
        .start(move |ctx| async move { started.attach(&ctx) })
        .ready(move |ctx| async move {
            ctx.spawn(following.follow(ctx.db()));
            Ok(())
        });
}
