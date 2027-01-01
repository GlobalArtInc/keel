use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, IntoCondition, SimpleExpr};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    SelectGetableTuple, Selector, Set,
};
use keel::sdk::serde_json;
use keel::sdk::system::{account_chain, account_in_service};

use crate::autostart::ACCOUNT;
use crate::close::{DELETED, announce, cancelled, poke, wants};
use crate::delete::gone;
use crate::history::{self, Entry, EventKind};
use crate::numbers::PowerNumbers;
use crate::operation::{self, OperationKind, row};
use crate::power::{Pick, begun, sent_off, taken};
use crate::state::State;
use crate::{machine, secret};

const PROTECTED: &str = "vm.machine.error.protected";

pub(crate) fn contribution() -> AccountLifecycle {
    AccountLifecycle::new()
        .on_suspend(|call: Call<Id>| async move { suspended(&call).await })
        .on_resume(|call: Call<Id>| async move { resumed(&call).await })
        .on_delete(|call: Call<Id>| async move { deleted(&call).await })
}

pub(crate) async fn refuse_protected(call: Call<Value>) -> Result<()> {
    let Pick { id } = serde_json::from_value(call.params().clone())?;
    let found = machine::Entity::find()
        .filter(machine::Column::AccountId.eq(id.to_string()))
        .filter(machine::Column::DeletedAt.is_null())
        .filter(machine::Column::Want.ne(DELETED))
        .filter(machine::Column::Protected.eq(true))
        .order_by_asc(machine::Column::Id)
        .limit(1)
        .one(call.tx()?)
        .await?;
    found.map_or(Ok(()), |machine| Err(protected(&machine)))
}

fn protected(machine: &machine::Model) -> KeelError {
    KeelError::conflict(PROTECTED).param("name", machine.name.as_str())
}

async fn suspended(call: &Call<Id>) -> Result<()> {
    let tx = call.tx()?;
    for id in ids(at_or_below(call.params())).all(tx).await? {
        if let Some((machine, open)) = taken(tx, &id).await? {
            held_off(call, machine, open).await?;
        }
    }
    Ok(())
}

async fn held_off(
    call: &Call<Id>,
    machine: machine::Model,
    open: Option<row::Model>,
) -> Result<()> {
    if machine.want == DELETED {
        return Ok(());
    }
    let tx = call.tx()?;
    let is_off_already = machine.held_by_account
        && machine.state == State::Stopped.as_str()
        && machine.want == State::Stopped.as_str();
    wants(tx, &machine.id, State::Stopped.as_str()).await?;
    let machine = if machine.hold {
        machine
    } else {
        let now = call.require::<dyn Clock>()?.now();
        marked(call, &machine, true, now).await?
    };
    match open {
        Some(open) if open.is_undone() => Ok(()),
        Some(open) => sent_off(call, &machine, open).await,
        None if is_off_already || machine.state == State::Error.as_str() => Ok(()),
        None => {
            let numbers = serde_json::to_value(PowerNumbers::fresh())?;
            let asked_by = Some(&call.principal().id);
            let (kind, want) = (OperationKind::Stop, State::Stopped.as_str());
            begun(call, &machine, kind, asked_by, numbers, want).await
        }
    }
}

async fn deleted(call: &Call<Id>) -> Result<()> {
    let tx = call.tx()?;
    let machines = ids(machine::Column::AccountId.eq(call.params().to_string()));
    let machines = machines.all(tx).await?;
    let count = machines.len();
    for id in machines {
        if let Some((machine, open)) = taken(tx, &id).await? {
            let_go(call, &machine, open).await?;
        }
    }
    if let Some(task) = call.task().filter(|_| count > 0) {
        let account = call.params();
        task.log(&format!(
            "{count} machine(s) of account {account} go off their nodes"
        ))
        .await?;
    }
    Ok(())
}

async fn let_go(call: &Call<Id>, machine: &machine::Model, open: Option<row::Model>) -> Result<()> {
    if machine.protected && machine.want != DELETED {
        return Err(protected(machine));
    }
    let tx = call.tx()?;
    secret::forget(tx, &machine.number()?).await?;
    let asked_by = &call.principal().id;
    let Some(open) = open else {
        return gone(call, machine, Some(asked_by)).await;
    };
    wants(tx, &machine.id, DELETED).await?;
    if open.is_undone() {
        return Ok(());
    }
    if open.can_be_cancelled() {
        if cancelled(call, open).await?.is_none() {
            return Ok(());
        }
    } else {
        operation::keep(tx, open.stopped_by(asked_by)?).await?;
    }
    poke(call, machine)
}

async fn resumed(call: &Call<Id>) -> Result<()> {
    let tx = call.tx()?;
    let held = machine::Entity::find()
        .filter(at_or_below(call.params()))
        .filter(machine::Column::DeletedAt.is_null())
        .filter(machine::Column::HeldByAccount.eq(true))
        .order_by_asc(machine::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    let in_service = machine::Entity::find()
        .filter(machine::Column::Id.is_in(held.iter().map(|machine| machine.id.as_str())))
        .filter(Expr::cust(account_in_service(ACCOUNT)))
        .order_by_asc(machine::Column::Id)
        .all(tx)
        .await?;
    let now = call.require::<dyn Clock>()?.now();
    for machine in in_service {
        marked(call, &machine, false, now).await?;
    }
    Ok(())
}

async fn marked(
    call: &Call<Id>,
    machine: &machine::Model,
    is_held: bool,
    at: DateTime<Utc>,
) -> Result<machine::Model> {
    let tx = call.tx()?;
    let machine = machine::ActiveModel {
        id: Set(machine.id.clone()),
        hold: Set(is_held),
        held_by_account: Set(is_held),
        ..Default::default()
    }
    .update(tx)
    .await?;
    let entry = Entry {
        machine: &machine.number()?,
        kind: if is_held {
            EventKind::Suspended
        } else {
            EventKind::Released
        },
        reason: None,
        operation: None,
        principal: Some(&call.principal().id),
        node: Some(&machine.node()?),
        at,
    };
    history::record(tx, entry).await?;
    announce(call, &machine)?;
    Ok(machine)
}

fn ids(whose: impl IntoCondition) -> Selector<SelectGetableTuple<String>> {
    machine::Entity::find()
        .select_only()
        .column(machine::Column::Id)
        .filter(whose)
        .filter(machine::Column::DeletedAt.is_null())
        .order_by_asc(machine::Column::Id)
        .into_tuple::<String>()
}

fn at_or_below(account: &Id) -> SimpleExpr {
    let chain = account_chain("own");
    Expr::cust_with_values(
        format!(
            "EXISTS (SELECT 1 FROM keel_account own WHERE own.id = {ACCOUNT} AND $1 = ANY({chain}))"
        ),
        [account.to_string()],
    )
}
