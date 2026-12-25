use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::Query;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use super::entity::{delivery, subscription};
use crate::among::among;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    pub subscriptions: u64,
    pub deliveries: u64,
}

pub async fn drop_account(db: &Db, account: Id) -> Result<Dropped> {
    let account = account.to_string();
    let deliveries = delivery::Entity::delete_many()
        .filter(delivery::Column::AccountId.eq(account.clone()))
        .exec(db)
        .await?;
    let subscriptions = subscription::Entity::delete_many()
        .filter(subscription::Column::AccountId.eq(account))
        .exec(db)
        .await?;
    Ok(Dropped {
        subscriptions: subscriptions.rows_affected,
        deliveries: deliveries.rows_affected,
    })
}

pub(super) async fn forget(call: Call<Id>) -> Result<()> {
    let account = *call.params();
    let dropped = drop_account(call.tx()?, account).await?;
    if let Some(task) = call.task() {
        task.log(&format!(
            "removed {} subscription(s) and {} delivery(ies) of account {account}",
            dropped.subscriptions, dropped.deliveries
        ))
        .await?;
    }
    Ok(())
}

pub(super) async fn forget_principals(call: Call<Vec<Id>>) -> Result<()> {
    let leaving = call.params();
    let tx = call.tx()?;
    let held = Query::select()
        .column(subscription::Column::Id)
        .from(subscription::Entity)
        .and_where(among(subscription::Column::PrincipalId, leaving))
        .to_owned();
    delivery::Entity::delete_many()
        .filter(delivery::Column::SubscriptionId.in_subquery(held))
        .exec(tx)
        .await?;
    subscription::Entity::delete_many()
        .filter(among(subscription::Column::PrincipalId, leaving))
        .exec(tx)
        .await?;
    Ok(())
}
