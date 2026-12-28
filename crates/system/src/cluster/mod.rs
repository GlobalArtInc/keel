mod admission;
pub mod api;
mod authority;
mod config;
mod entity;
mod functions;
mod gate;
mod holds;
mod links;
mod listener;
mod nodes;
mod number;
mod problems;
mod records;
mod restore;
mod sessions;
mod tell;

use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::time::Duration;

use keel_sdk::chrono::TimeDelta;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{DatabaseTransaction, TransactionTrait};
use keel_sdk::system::{Caller, ContextExt, Installation, SecretCipher};
use keel_sdk::types::InstanceInfo;
use keel_sdk::{NodeHold, NodeProduct};

use api::ClusterNodes;
use listener::Listener;
use tell::Herald;

pub use admission::{
    Applied, ERROR_ENTROPY, ERROR_FINGERPRINT, ERROR_REQUEST, KEY_PREFIX, KEY_SYMBOLS, SKEW,
    Server, TTL, Verdict, apply, close, standing,
};
pub use authority::{Authorities, Current, ERROR_AUTHORITY, PROBLEM_LOST};
pub use config::{ClusterConfig, ERROR_ADDRESS, PORT, SECTION};
pub use functions::{
    APPROVE, CONFIRM, ERROR_INSTALLATION, ERROR_NAME_FORM, ERROR_NOT_REPLACED, ERROR_ONE,
    ERROR_PRODUCT, ERROR_TYPED, EVENT_APPROVED, EVENT_CONFIRMED, EVENT_INVITED, EVENT_REJECTED,
    EVENT_REMOVED, EVENT_RENAMED, EVENT_REPLACED, EVENT_REVOKED, EVENT_TAKEN_OVER, GET, INVITE,
    LIST, REJECT, REMOVE, RENAME, REPLACE, REVOKE, TAKE_OVER,
};
pub use gate::{Keeper, Keeping};
pub use holds::{ERROR_HELD, HELD_UNKNOWN};
pub use links::{LINKS, Links, Routing};
pub use listener::PROBLEM_LISTEN;
pub use nodes::{
    ERROR_COPIED, ERROR_KEY, ERROR_LOCAL, Registry, approve, confirm, create, held, issue, remove,
    revoke,
};
pub use problems::{
    PROBLEM_CLOCK, PROBLEM_COPIED, PROBLEM_NODES, PROBLEM_POLICY, PROBLEM_RESTORED,
    PROBLEM_UNREACHABLE,
};
pub use restore::{BACKUP, BACKUP_FILE, ERROR_BACKUP, PROBLEM_REPLACED, RolledBack, rolled_back};
pub use tell::{EVENT_ONLINE, EVENT_UNREACHABLE, TOLD};

pub const ERROR_DUPLICATE: &str = "cluster.error.duplicate";
pub const ERROR_NOT_STARTED: &str = "cluster.error.not_started";
pub const ERROR_TRANSACTION: &str = "cluster.error.transaction";

const PATIENCE: Duration = Duration::from_secs(5);
const RETURNS_WITHIN: TimeDelta = TimeDelta::minutes(1);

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
    let listener = Arc::new(Listener::default());
    let keeper = Arc::new(OnceLock::<Arc<Keeper>>::new());
    let (kept, watched) = (keeper.clone(), registry.clone());
    let links = Arc::new(Links::new(registry.clone()));
    r.require::<dyn Caller>()
        .require::<dyn Clock>()
        .require::<dyn SecretCipher>()
        .require::<Installation>()
        .provide(offered)
        .provide(links.clone())
        .contribute(ConfigSection::new::<ClusterConfig>(SECTION))
        .contribute(authority::lost())
        .contribute(restore::source())
        .contribute(restore::replaced())
        .contribute(listener.problem())
        .contribute(problems::nodes(&registry))
        .function(functions::list())
        .function(functions::get(&registry))
        .function(functions::invite(&registry))
        .function(functions::approve(&registry))
        .function(functions::reject(&registry))
        .function(functions::revoke(&registry))
        .function(functions::remove(&registry))
        .function(functions::confirm(&registry))
        .function(functions::rename(&registry))
        .function(functions::replace(&registry))
        .function(functions::take_over(&registry))
        .function(tell::told())
        .i18n("en", include_str!("../../i18n/cluster/en.json"))
        .i18n("ru", include_str!("../../i18n/cluster/ru.json"))
        .start(move |ctx| async move {
            let products = products(&ctx)?;
            let clock = ctx.require::<dyn Clock>()?;
            let now = clock.now();
            restore::settle(&ctx.db(), now).await?;
            restore::begin(&ctx.db(), now).await?;
            let holds = ctx.contributions::<NodeHold>().cloned().collect();
            registry.attach(clock.clone(), products, holds);
            links.attach(Routing {
                db: ctx.db(),
                clock,
                keel: ctx.require::<InstanceInfo>()?.keel.clone(),
                operations: ctx.contributions::<AgentOp>().cloned().collect(),
            });
            Ok(())
        })
        .ready(move |ctx| async move {
            let instance = ctx
                .require::<Installation>()?
                .instance
                .ok_or_else(|| KeelError::internal(ERROR_NOT_STARTED))?;
            let clock = ctx.require::<dyn Clock>()?;
            let info = ctx.require::<InstanceInfo>()?;
            let authorities = Authorities::new(ctx.require::<dyn SecretCipher>()?, instance);
            authorities.current(&ctx.db(), clock.now()).await?;
            records::left(&ctx.db(), clock.now()).await?;
            let keeper = kept.get_or_init(|| {
                Arc::new(Keeper::new(Keeping {
                    db: ctx.db(),
                    clock: clock.clone(),
                    registry: watched.clone(),
                    authorities,
                    instance,
                    keel: info.keel.clone(),
                    patience: PATIENCE,
                }))
            });
            let address = ctx.config::<ClusterConfig>()?.listen;
            ctx.spawn(listener.run(keeper.clone(), clock, address));
            let herald = Herald {
                db: ctx.db(),
                registry: watched,
                caller: ctx.require::<dyn Caller>()?,
            };
            ctx.spawn(herald.run());
            Ok(())
        })
        .stop(move || async move {
            if let Some(keeper) = keeper.get() {
                keeper.stop().await;
            }
            Ok(())
        });
    Ok(())
}

fn products(ctx: &Context) -> Result<BTreeSet<String>> {
    let mut products = BTreeSet::new();
    for product in ctx.contributions::<NodeProduct>() {
        if !products.insert(product.id().to_owned()) {
            return Err(KeelError::internal(ERROR_DUPLICATE).param("product", product.id()));
        }
    }
    Ok(products)
}

fn transaction(tx: &Db) -> Result<()> {
    if tx.is_transaction() {
        Ok(())
    } else {
        Err(KeelError::internal(ERROR_TRANSACTION))
    }
}

async fn begin(db: &Db) -> Result<Db> {
    let connection = db
        .connection()
        .ok_or_else(|| KeelError::internal(ERROR_TRANSACTION))?;
    Ok(Db::from_transaction(connection.begin().await?))
}

async fn commit(tx: Db) -> Result<()> {
    Ok(whole(tx)?.commit().await?)
}

async fn rollback(tx: Db) -> Result<()> {
    Ok(whole(tx)?.rollback().await?)
}

fn whole(tx: Db) -> Result<DatabaseTransaction> {
    tx.into_transaction()
        .ok()
        .flatten()
        .ok_or_else(|| KeelError::internal(ERROR_TRANSACTION))
}
