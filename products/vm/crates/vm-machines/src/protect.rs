use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, ConnectionTrait, DbBackend, Set, Statement};
use keel::sdk::system::AccountSource;
use keel::types::AccountState;

use crate::close::{DELETED, announce};
use crate::machine;
use crate::operation;
use crate::power::HALF_DELETED;
use crate::view::{not_found, reached, within_transaction};

const PROTECT: &str = "vm.machine.protect";
const HOLD: &str = "SELECT pg_advisory_xact_lock(hashtextextended('vm:protection:' || $1, 0))";
const ACCOUNT_DELETING: &str = "keel.account.error.deleting";
const PROTECTED: &str = "vm.machine.error.protected";
pub(crate) const CANNOT_PROTECT: &str = "operation || protected";
pub(crate) const CANNOT_UNPROTECT: &str = "operation || !protected";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineProtection",
    rename_all = "lowercase"
)]
enum Protection {
    On,
    Off,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Protect {
    id: Id,
    to: Protection,
}

pub(crate) fn protect_action() -> Action {
    Action::new("protect", ActionRole::Button)
        .function(PROTECT)
        .icon("lock")
}

pub(crate) fn unprotect_action() -> Action {
    Action::new("unprotect", ActionRole::Button)
        .function(PROTECT)
        .icon("lock-open")
}

pub(crate) fn protect() -> FunctionDef {
    function::<Protect, ()>(PROTECT)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Protect>| async move { switched(&call).await })
}

pub(crate) fn refusal(machine: &machine::Model) -> Option<KeelError> {
    let is_kept = machine.protected && machine.want != DELETED;
    is_kept.then(|| KeelError::conflict(PROTECTED).param("name", machine.name.as_str()))
}

pub(crate) async fn held(tx: &Db, account: &str) -> Result<()> {
    within_transaction(tx)?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        HOLD,
        [account.into()],
    ))
    .await?;
    Ok(())
}

async fn switched(call: &Call<Protect>) -> Result<()> {
    let tx = call.tx()?;
    let Protect { id, to } = call.params();
    let seen = reached(call, &id.to_string()).await?;
    held(tx, &seen.account_id).await?;
    let machine = operation::locked(tx, &seen.id).await?;
    operation::refuse_busy(tx, &machine.id).await?;
    if machine.want == DELETED {
        return Err(KeelError::conflict(HALF_DELETED));
    }
    let is_protected = *to == Protection::On;
    if machine.protected == is_protected {
        return Ok(());
    }
    if is_protected {
        let account = machine.account_id.parse();
        let account = account.map_err(|_| machine.unreadable("account"))?;
        refuse_deleting(call, tx, account).await?;
    }
    let machine = machine::ActiveModel {
        id: Set(machine.id),
        protected: Set(is_protected),
        ..Default::default()
    }
    .update(tx)
    .await?;
    announce(call, &machine)
}

async fn refuse_deleting(call: &Call<Protect>, tx: &Db, account: Id) -> Result<()> {
    let accounts = call.require::<dyn AccountSource>()?;
    let found = accounts.by_id(account, tx).await?.ok_or_else(not_found)?;
    if found.state == AccountState::Deleting {
        return Err(KeelError::conflict(ACCOUNT_DELETING).param("id", account.to_string()));
    }
    Ok(())
}
