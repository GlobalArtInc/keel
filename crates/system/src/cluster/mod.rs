pub mod api;
mod authority;
mod config;
mod entity;
mod nodes;
mod restore;

use keel_sdk::prelude::*;
use keel_sdk::system::{ContextExt, Installation, SecretCipher};

use api::ClusterNodes;

pub use authority::{Authorities, Current, ERROR_AUTHORITY, PROBLEM_LOST};
pub use config::{ClusterConfig, PORT, SECTION};
pub use nodes::{
    ERROR_COPIED, ERROR_KEY, ERROR_LOCAL, Registry, approve, confirm, create, held, issue, revoke,
};
pub use restore::{BACKUP, BACKUP_FILE, ERROR_BACKUP, RolledBack, rolled_back};

pub const ERROR_NOT_STARTED: &str = "cluster.error.not_started";
pub const ERROR_TRANSACTION: &str = "cluster.error.transaction";

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations/cluster").table("keel_migration_cluster");

pub static MODULE: ModuleDef = ModuleDef {
    id: "cluster",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["auth", "notify"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let registry = Arc::new(Registry::default());
    let offered: Arc<dyn ClusterNodes> = registry.clone();
    r.require::<dyn Clock>()
        .require::<dyn SecretCipher>()
        .require::<Installation>()
        .provide(offered)
        .contribute(ConfigSection::new::<ClusterConfig>(SECTION))
        .contribute(authority::lost())
        .contribute(restore::source())
        .i18n("en", include_str!("../../i18n/cluster/en.json"))
        .i18n("ru", include_str!("../../i18n/cluster/ru.json"))
        .start(move |ctx| async move {
            let clock = ctx.require::<dyn Clock>()?;
            restore::settle(&ctx.db(), clock.now()).await?;
            registry.attach(clock);
            Ok(())
        })
        .ready(|ctx| async move {
            let instance = ctx
                .require::<Installation>()?
                .instance
                .ok_or_else(|| KeelError::internal(ERROR_NOT_STARTED))?;
            let now = ctx.require::<dyn Clock>()?.now();
            Authorities::new(ctx.require::<dyn SecretCipher>()?, instance)
                .current(&ctx.db(), now)
                .await?;
            Ok(())
        });
    Ok(())
}

fn transaction(tx: &Db) -> Result<()> {
    if tx.is_transaction() {
        Ok(())
    } else {
        Err(KeelError::internal(ERROR_TRANSACTION))
    }
}
