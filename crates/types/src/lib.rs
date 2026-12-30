pub mod account;
pub mod boot;
pub mod check;
pub mod decode;
pub mod descriptor;
pub mod envelope;
pub mod event;
pub mod expr;
pub mod home;
pub mod id;
pub mod instance;
pub mod job;
pub mod level;
pub mod list;
pub mod log;
pub mod net;
pub mod options;
pub mod pipe;
pub mod principal;
pub mod task;
pub mod texts;
pub mod ui;
pub mod way;

pub use account::AgentAccount;
pub use boot::{
    Badge, Boot, BootBrand, BootMenuGroup, BootMenuGrowth, BootMenuItem, BootPrincipal,
    BootProblems, BootProduct, BootShortcut, BootSwitcher, BootSwitcherLink, BootSwitcherNarrow,
    BootWidget, DASHBOARD_REFRESH_DEFAULT, DASHBOARD_REFRESH_MAX, DASHBOARD_REFRESH_MIN,
    DashboardLayout, Platform, StatValue, WidgetKind, WidgetQuery, WidgetSeries,
};
pub use check::{Check, quote_text};
pub use decode::without_value;
pub use descriptor::{
    Access, CheckBy, Control, DESCRIPTOR_VERSION, Descriptor, FileAttrs, IDEMPOTENCY_KEY_MAX_LEN,
    Idempotency, KeelAttrs, Kind, MemberAccess, Mode, OptionsBy, POST_ONLY, UiAttrs, X_KEEL, X_UI,
    is_post_only,
};
pub use envelope::{CallError, Envelope, ErrorCode, FieldError, Meta, MetaActor, MetaPrincipal};
pub use event::{
    Event, EventActor, EventActorKind, EventSubject, NotificationFrame, NotificationLevel,
    UnknownNotificationLevel,
};
pub use expr::{Context, Expr};
pub use home::{
    HomeBody, HomeCard, HomeLine, HomeOffer, HomeOfferItem, HomePayload, HomePoint, HomeQuery,
    HomeRange, HomeState,
};
pub use id::Id;
pub use instance::{
    CHALLENGE_MAX_LEN, CHALLENGE_MIN_LEN, CHALLENGE_PARAM, InstanceInfo, PROOF_CONTEXT,
    PROOF_SCHEME, ProvenInstance, is_challenge,
};
pub use job::{
    AgentJob, JobCredential, JobFile, JobFileMode, JobLimits, JobNetwork, JobPhase, JobState,
    JobUser,
};
pub use level::Level;
pub use list::{
    Filter, FilterOp, FilterValue, ListQuery, Notice, NoticeLink, NoticeTone, Page, PageColumn,
    PageColumnType, PageColumns, Sort, SortDir,
};
pub use log::{LogLevel, LogLine};
pub use options::{Choice, Choices, OptionsQuery};
pub use pipe::PipeTicket;
pub use principal::{
    Account, AccountState, ActorVia, AssistantRight, AssistantScope, EXTERNAL_MAX_LEN,
    EXTERNAL_PATTERN, NotDelegated, PeerScope, Principal, Scope, Via, is_mask,
};
pub use task::{
    DOWNLOAD_FUNCTION, DownloadFile, DownloadLink, DownloadRef, GroupResult, InvalidTitle,
    TaskLink, TaskProgress, TaskRef, TaskState, TaskTitle, TitleValue, UnknownTaskState,
};
pub use texts::{SHARED_PREFIX, is_key, is_placeholder, shared_keys};
pub use ui::{
    Action, ActionRole, AfterAction, ChartType, Column, ColumnFilter, ColumnType, Confirm,
    ConfirmContent, ConfirmDetails, ConfirmInput, ConfirmOption, ConfirmPreview, Empty,
    ExportFormat, FieldUi, InlineEdit, Layout, Link, NoteTone, PageNote, Paging, ScreenPage,
    ScreenResult, ScreenUi, Tone, Total,
};

pub const PROTOCOL: u32 = 1;

pub(crate) fn is_false(value: &bool) -> bool {
    !*value
}
