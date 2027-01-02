#[cfg(all(
    feature = "auth",
    feature = "settings",
    feature = "notify",
    feature = "webhooks",
    feature = "tasks"
))]
mod account_delete;
#[cfg(all(feature = "audit", feature = "tasks"))]
mod assistant_tasks;
#[cfg(all(feature = "auth", feature = "audit"))]
mod audit;
#[cfg(feature = "audit")]
mod audit_alone;
#[cfg(all(feature = "auth", feature = "settings"))]
mod auth_assistants;
#[cfg(feature = "auth")]
mod auth_grants;
#[cfg(all(feature = "auth", feature = "settings"))]
mod auth_group;
#[cfg(feature = "auth")]
mod auth_guards;
#[cfg(all(feature = "auth", feature = "settings", feature = "notify"))]
mod auth_identity;
#[cfg(feature = "auth")]
mod auth_keys;
#[cfg(all(feature = "auth", feature = "settings"))]
mod auth_methods;
#[cfg(feature = "auth")]
mod auth_origin;
#[cfg(all(
    feature = "auth",
    feature = "settings",
    feature = "audit",
    feature = "notify"
))]
mod auth_passkeys;
#[cfg(feature = "auth")]
mod auth_passwords;
#[cfg(feature = "auth")]
mod auth_pipes;
#[cfg(feature = "auth")]
mod auth_policy;
#[cfg(all(feature = "auth", feature = "settings", feature = "audit"))]
mod auth_provider;
#[cfg(feature = "auth")]
mod auth_retire;
#[cfg(feature = "auth")]
mod auth_session_list;
#[cfg(feature = "auth")]
mod auth_sessions;
#[cfg(feature = "auth")]
mod auth_standing;
#[cfg(feature = "auth")]
mod auth_su;
#[cfg(feature = "auth")]
mod auth_tokens;
#[cfg(feature = "auth")]
mod auth_totp;
#[cfg(feature = "backup")]
mod backup;
#[cfg(feature = "backup")]
mod backup_alone;
#[cfg(feature = "backup")]
mod backup_archives;
#[cfg(all(feature = "backup", feature = "audit"))]
mod backup_assistants;
#[cfg(feature = "backup")]
mod backup_copies;
#[cfg(feature = "backup")]
mod backup_found;
#[cfg(feature = "backup")]
mod backup_password;
#[cfg(feature = "backup")]
mod backup_schedule;
#[cfg(feature = "backup")]
mod backup_storages;
#[cfg(feature = "cluster")]
mod cluster;
#[cfg(feature = "cluster")]
mod cluster_links;
#[cfg(feature = "cluster")]
mod cluster_route;
#[cfg(all(
    feature = "cron",
    feature = "notify",
    feature = "settings",
    feature = "svc"
))]
mod components;
#[cfg(feature = "cron")]
mod cron;
#[cfg(feature = "cron")]
mod cron_alone;
#[cfg(all(
    feature = "auth",
    feature = "settings",
    feature = "audit",
    feature = "tasks",
    feature = "cron",
    feature = "notify",
    feature = "update"
))]
mod home;
#[cfg(feature = "auth")]
#[allow(dead_code)]
mod idp;
#[cfg(all(feature = "auth", feature = "settings"))]
mod mcp;
#[cfg(all(feature = "auth", feature = "settings", feature = "backup"))]
mod mcp_official;
#[cfg(any(
    all(feature = "auth", feature = "audit"),
    feature = "cron",
    feature = "tasks",
    feature = "webhooks"
))]
mod menu;
#[cfg(all(
    feature = "auth",
    feature = "settings",
    feature = "audit",
    feature = "tasks",
    feature = "cron",
    feature = "notify",
    feature = "webhooks",
    feature = "update",
    feature = "backup",
    feature = "peers",
    feature = "plugins"
))]
mod menu_tree;
#[cfg(feature = "notify")]
mod notify;
#[cfg(feature = "notify")]
mod notify_alone;
#[cfg(all(feature = "notify", feature = "audit"))]
mod notify_channels;
#[cfg(feature = "notify")]
mod notify_mail;
#[cfg(all(feature = "auth", feature = "notify", feature = "settings"))]
mod password_reset;
#[cfg(feature = "peers")]
mod peers;
#[cfg(feature = "peers")]
mod peers_delivery;
#[cfg(feature = "peers")]
mod peers_identity;
#[cfg(feature = "peers")]
mod peers_on_behalf;
#[cfg(feature = "plugins")]
mod plugins_frames;
#[cfg(feature = "plugins")]
mod plugins_manifest;
#[cfg(feature = "plugins")]
mod plugins_process;
#[cfg(all(
    feature = "auth",
    feature = "settings",
    feature = "notify",
    feature = "webhooks",
    feature = "tasks",
    feature = "audit",
    feature = "update",
    feature = "peers",
    feature = "plugins"
))]
mod principal_delete;
#[cfg(all(feature = "auth", feature = "webhooks"))]
mod pruning;
#[cfg(all(feature = "auth", feature = "settings"))]
mod settings;
#[cfg(feature = "settings")]
mod settings_alone;
#[cfg(all(feature = "auth", feature = "settings"))]
mod settings_brand;
#[cfg(all(feature = "auth", feature = "settings"))]
mod settings_pref;
#[cfg(feature = "stats")]
mod stats;
#[cfg(feature = "svc")]
mod svc;
#[cfg(feature = "tasks")]
mod tasks;
#[cfg(feature = "tasks")]
mod tasks_alone;
#[cfg(feature = "tasks")]
mod tasks_download;
#[cfg(feature = "tasks")]
mod tasks_idempotency;
#[cfg(feature = "update")]
mod update;
#[cfg(feature = "update")]
mod update_alone;
#[cfg(feature = "webhooks")]
mod webhooks;
#[cfg(feature = "webhooks")]
mod webhooks_alone;
#[cfg(all(feature = "webhooks", feature = "audit", feature = "settings"))]
mod webhooks_secret;
