#[cfg(any(feature = "notify", feature = "settings"))]
mod among;
#[cfg(feature = "audit")]
pub mod audit;
#[cfg(feature = "auth")]
pub mod auth;
#[cfg(feature = "backup")]
pub mod backup;
#[cfg(feature = "cluster")]
pub mod cluster;
#[cfg(feature = "cron")]
pub mod cron;
#[cfg(feature = "notify")]
pub mod notify;
#[cfg(any(
    feature = "audit",
    feature = "cron",
    feature = "notify",
    feature = "peers",
    feature = "tasks",
    feature = "webhooks"
))]
mod nul;
#[cfg(feature = "peers")]
pub mod peers;
#[cfg(feature = "plugins")]
pub mod plugins;
#[cfg(any(
    feature = "auth",
    feature = "backup",
    feature = "notify",
    feature = "settings"
))]
mod present;
#[cfg(feature = "settings")]
pub mod settings;
#[cfg(feature = "stats")]
pub mod stats;
#[cfg(feature = "svc")]
pub mod svc;
#[cfg(any(feature = "auth", feature = "notify"))]
mod sweep;
#[cfg(feature = "tasks")]
pub mod tasks;
#[cfg(feature = "update")]
pub mod update;
#[cfg(feature = "webhooks")]
pub mod webhooks;
#[cfg(feature = "notify")]
mod withheld;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
