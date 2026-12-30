pub mod access;
pub mod address;
pub mod backup;
pub mod clock;
pub mod component;
pub mod config;
pub mod context;
pub mod dashboard;
pub mod db;
pub mod download;
pub mod error;
pub mod function;
pub mod guard;
pub mod host;
pub mod lifecycle;
pub mod limit;
pub mod list;
pub mod module;
pub mod multipart;
pub mod prelude;
pub mod product;
pub mod registrar;
pub mod secret;
pub mod settings;
pub mod svc;
pub mod task;
pub mod terminal;
pub mod ui;

mod call;
mod instance;
mod mail;
mod node;
mod services;
mod stat;
mod stream;

#[doc(hidden)]
pub mod runtime;
#[doc(hidden)]
pub mod system;

pub use async_trait;
pub use bytes;
pub use chrono;
pub use chrono_tz;
pub use futures;
pub use keel_types as types;
pub use migrator;
pub use schemars;
pub use sea_orm;
pub use serde;
pub use serde_json;
pub use tokio;

pub use access::{AccountScope, DefaultScopePolicy, Owned, ScopePolicy, scope_by_account};
pub use address::{AddressRecords, RecordCount, ServerAddress, ServerAddresses};
pub use backup::{BackupDir, BackupSource};
pub use call::{AfterContext, Call};
pub use clock::Clock;
pub use component::{
    ComponentDef, ComponentFacts, ComponentPrograms, ComponentServices, ProgramNow, ProgramOpen,
    ProgramRemoval, ProgramState, ProgramSwitch, ProgramTarget, ServiceNow, ServiceOutcome,
    ServiceTarget,
};
pub use config::ConfigSection;
pub use context::Context;
pub use dashboard::{DashboardShortcut, DashboardWidget};
pub use db::{Db, referenced};
pub use download::{Download, DownloadOutcome};
pub use error::{KeelError, Result};
pub use function::{FunctionBuilder, FunctionDef, function};
pub use guard::Guard;
pub use host::{
    AgentAccess, AgentCaller, AgentCheck, AgentChecks, AgentCommand, AgentConsole, AgentContact,
    AgentDuty, AgentHold, AgentHome, AgentJobs, AgentLeaving, AgentOp, AgentOpError, AgentScope,
    AgentSelf, AgentStream, AgentTool, CheckContext, CheckStage, CheckStatus, ConfigTemplate,
};
pub use instance::InstanceInfoSource;
pub use keel_types::{
    Account, AgentAccount, AgentJob, AssistantRight, Choice, Choices, FileAttrs, GroupResult, Id,
    Idempotency, JobCredential, JobFile, JobFileMode, JobLimits, JobNetwork, JobPhase, JobState,
    JobUser, Level, ListQuery, OptionsQuery, Page, Principal,
};
pub use list::{
    EntitySource, ListSource, ListSpec, count_rows, entity_source, escape_like, fetch_page,
};
pub use mail::{MailTemplate, MailText};
pub use module::ModuleDef;
pub use node::{NodeCheck, NodeHeld, NodeHold, NodeProduct};
pub use product::{
    Asset, Brand, Bridge, LevelLabels, MenuGroup, Phrase, ProductManifest, ProductSetup,
    ProgramOffer, ProgramPackage, ProgramPolicy, ProgramPresence, ProgramRefusal, ProgramSystem,
    SetupWords, WindowWords,
};
pub use registrar::{
    Before, DescriptorPatch, MenuGrowth, MenuNarrow, MenuNode, MenuSection, MenuSwitcher, Registrar,
};
pub use secret::Secret;
pub use services::ProgramSetup;
pub use settings::{SettingDef, SettingsSource};
pub use stat::StatCollector;
pub use stream::{ByteStream, Lines, Piped};
pub use svc::{ServiceKind, ServiceKindDef};
pub use system::{Components, ServiceOwner};
pub use task::{TaskHandle, TaskOutput, TaskStop};
pub use ui::{Action, ActionScreen, Column, Form, List, ObjectScreen, ViewSpec};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use keel_types::{Level, Principal, Scope, Via};
    use sea_orm::DatabaseConnection;

    use crate::call::{CallBuilder, CallHandle};

    pub fn principal(level: Level) -> Principal {
        Principal {
            id: "01J9Q3W6B1R8N5X2K4T7M0V9A1".parse().unwrap(),
            login: "alice".into(),
            level,
            account_id: "01J8A0000000000000000000A1".parse().unwrap(),
            role: "owner".into(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Http,
            external_id: None,
            origin: None,
            lang: "en".into(),
            grants: BTreeMap::new(),
        }
    }

    pub fn read_handle() -> CallHandle {
        CallBuilder::new(principal(Level::User), "req-1").read(DatabaseConnection::Disconnected)
    }
}
