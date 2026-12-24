use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::serde_json;
use keel::sdk::system::{AccountSource, PrincipalSource};
use keel::types::{AccountState, TaskRef};

use crate::functions::{MANAGE, Pick};
use crate::{FEATURE, user};

pub(crate) const CLOSE: &str = "hosting.user.close";
const ACCOUNT_DELETE: &str = "keel.account.delete";
const USER_KIND: &str = "user";
const OWN: &str = "hosting.user.error.close_own";
const KIND: &str = "hosting.user.error.close_kind";
const ROWS: &str = "hosting.user.error.close_rows";
const NO_SIGN_IN: &str = "hosting.user.error.close_no_sign_in";
const LOGINS: &str = "hosting.user.error.close_logins";
const DELETING: &str = "keel.account.error.deleting";

pub(crate) fn close() -> FunctionDef {
    function::<Pick, TaskRef>(CLOSE)
        .kind(Kind::Action)
        .access(Level::Reseller, MANAGE)
        .feature(FEATURE)
        .owned::<user::Entity>()
        .handler(|call: Call<Pick>| async move { closed(&call).await })
}

async fn closed(call: &Call<Pick>) -> Result<TaskRef> {
    let id = call.params().id.to_string();
    let tx = call.tx()?;
    let found = user::Entity::find_by_id(id.as_str())
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
    let account: Id = found.account_id.parse().map_err(|_| {
        KeelError::internal("hosting.user.error.account")
            .param("account", found.account_id.as_str())
    })?;
    let held = of_account(tx, &found.account_id, true).await?;
    let row = held
        .iter()
        .find(|row| row.id == id)
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
    if account == call.principal().account_id {
        return Err(KeelError::conflict(OWN).param("name", row.name.as_str()));
    }
    let standing = call
        .require::<dyn AccountSource>()?
        .held_by_id(account, tx)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.account_not_found"))?;
    if standing.parent_id.is_none() || standing.kind != USER_KIND {
        return Err(KeelError::conflict(KIND)
            .param("name", row.name.as_str())
            .param("kind", standing.kind.as_str()));
    }
    if standing.state == AccountState::Deleting {
        return Err(KeelError::conflict(DELETING).param("id", account.to_string()));
    }
    let Some(linked) = row.principal_id.clone() else {
        return Err(KeelError::conflict(NO_SIGN_IN).param("name", row.name.as_str()));
    };
    let name = row.name.clone();
    alone(&held, &name)?;
    let queued = call
        .invoke(ACCOUNT_DELETE, json!({ "id": account }))
        .await?;
    alone(&of_account(tx, &found.account_id, false).await?, &name)?;
    let principals = call
        .require::<dyn PrincipalSource>()?
        .of_account(account, tx)
        .await?;
    let others = principals
        .iter()
        .filter(|principal| principal.id.to_string() != linked)
        .count();
    if others > 0 || principals.len() != 1 {
        return Err(KeelError::conflict(LOGINS)
            .param("name", name.as_str())
            .param("count", others));
    }
    Ok(serde_json::from_value(queued)?)
}

async fn of_account(tx: &Db, account: &str, lock: bool) -> Result<Vec<user::Model>> {
    let select = user::Entity::find()
        .filter(user::Column::AccountId.eq(account))
        .order_by_asc(user::Column::Id);
    let rows = if lock {
        select.lock_exclusive().all(tx).await?
    } else {
        select.all(tx).await?
    };
    Ok(rows)
}

fn alone(rows: &[user::Model], name: &str) -> Result<()> {
    if rows.len() == 1 {
        return Ok(());
    }
    Err(KeelError::conflict(ROWS)
        .param("name", name)
        .param("count", rows.len().saturating_sub(1)))
}
