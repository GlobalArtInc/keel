use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
};
use keel_vm_addresses::api::{AddressRef, Addresses};
use keel_vm_nodes::api::Nodes;

use crate::create::SUBJECT;
use crate::delete::gone;
use crate::history::{self, Entry, EventKind};
use crate::operation::{self, CANCELLED, DONE, FAILED, OperationKind, STOPPER, Stage, row};
use crate::state::State;
use crate::view::{not_found, reached};
use crate::{disk, interface, machine, secret};

pub(crate) const CANCEL: &str = "vm.machine.cancel";
const CHANGED: &str = "vm.machine.changed";
const ADDRESS_BUSY: &str = "vm.address.error.busy";
const COMMITTED: &str = "vm.machine.error.committed";
const NOTHING: &str = "vm.machine.error.nothing_to_cancel";
pub(crate) const ORDER: &str = "vm.machine.error.order";
const STILL_ON: &str = "vm.machine.error.still_on";
pub(crate) const DELETED: &str = "deleted";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Cancel {
    id: Id,
}

pub(crate) fn cancel() -> FunctionDef {
    function::<Cancel, ()>(CANCEL)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, crate::MANAGE)
        .owned::<machine::Entity>()
        .key("id")
        .handler(|call: Call<Cancel>| async move { asked(&call).await })
}

async fn asked(call: &Call<Cancel>) -> Result<()> {
    let tx = call.tx()?;
    let nothing = || KeelError::conflict(NOTHING);
    let machine = reached(call, &call.params().id.to_string()).await?;
    let seen = operation::open(tx, &machine.id).await?;
    let seen = seen.ok_or_else(nothing)?;
    let open = operation::hold(tx, &seen.id).await?.ok_or_else(nothing)?;
    if open.kind()? != OperationKind::Create {
        return Err(nothing());
    }
    if open.is_undone() && open.may_be_on_the_node() {
        return Ok(());
    }
    if open.is_committed() {
        return Err(KeelError::conflict(COMMITTED));
    }
    if cancelled(call, open).await?.is_some() {
        poke(call, &machine)?;
    }
    Ok(())
}

pub(crate) fn poke<P: Send + Sync>(call: &Call<P>, machine: &machine::Model) -> Result<()> {
    let nodes = call.require::<dyn Nodes>()?;
    let node = machine.node()?;
    call.after_commit(move |_| async move {
        nodes.poke(&node);
        Ok(())
    });
    Ok(())
}

pub(crate) async fn cancelled<P: Send + Sync>(
    call: &Call<P>,
    open: row::Model,
) -> Result<Option<row::Model>> {
    let open = row::Model {
        cancel_requested: true,
        ..open
    };
    if open.may_be_on_the_node() {
        operation::keep(call.tx()?, open.clone()).await?;
        return Ok(Some(open));
    }
    undone(call, open).await?;
    Ok(None)
}

pub(crate) async fn undone<P: Send + Sync>(call: &Call<P>, open: row::Model) -> Result<()> {
    if !matches!(open.way_back()?, None | Some(Stage::Drop)) {
        return Err(disordered(&open));
    }
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let machine = held(tx, &open).await?;
    let id = open.number("machine_id", &machine.id)?;
    let addresses = call.require::<dyn Addresses>()?;
    let let_go = addresses.by_holder(tx, &id).await?;
    for address in &let_go {
        addresses.release(tx, address, now).await?;
    }
    if open.error.as_deref() == Some(ADDRESS_BUSY) {
        match busy(open.first_told(), &let_go) {
            Some(AddressRef { network, ip, .. }) => {
                let blocked = addresses.block(tx, Some(network), *ip, ADDRESS_BUSY);
                for blocked in blocked.await? {
                    blocked.announce(call)?;
                }
            }
            None => {
                tracing::error!(operation = %open.id, "the node named no address of the machine as taken, so none is set aside");
            }
        }
    }
    interface::Entity::delete_many()
        .filter(interface::Column::MachineId.eq(machine.id.as_str()))
        .exec(tx)
        .await?;
    disk::Entity::delete_many()
        .filter(disk::Column::MachineId.eq(machine.id.as_str()))
        .exec(tx)
        .await?;
    secret::forget(tx, &id).await?;
    let (state, kind, end) = if open.is_deletion() {
        (State::Stopped, EventKind::Deleted, DONE)
    } else if open.error.is_some() {
        (State::Error, EventKind::Failed, FAILED)
    } else {
        (State::Stopped, EventKind::Deleted, CANCELLED)
    };
    let machine = machine::ActiveModel {
        id: Set(machine.id),
        state: Set(state.as_str().to_owned()),
        want: Set(DELETED.to_owned()),
        deleted_at: Set(Some(now)),
        ..Default::default()
    }
    .update(tx)
    .await?;
    noted(tx, &open, &machine, (kind, open.error.as_deref()), now).await?;
    announce(call, &machine)?;
    operation::keep(tx, open.ended(end, now)).await
}

pub(crate) async fn unsure<P: Send + Sync + 'static>(
    call: &Call<P>,
    open: row::Model,
    detail: Option<String>,
) -> Result<()> {
    let error = open.error.clone().unwrap_or_else(|| STILL_ON.to_owned());
    let detail = open.also_told(detail);
    let state = if open.is_deletion() {
        State::Error
    } else {
        State::Unknown
    };
    left(call, open.refused(&error, detail), state, &error).await
}

pub(crate) async fn stuck<P: Send + Sync + 'static>(
    call: &Call<P>,
    open: row::Model,
    error: &str,
    detail: Option<String>,
) -> Result<()> {
    let reason = open.error.clone().unwrap_or_else(|| error.to_owned());
    left(call, open.refused(error, detail), State::Error, &reason).await
}

pub(crate) async fn left<P: Send + Sync + 'static>(
    call: &Call<P>,
    open: row::Model,
    state: State,
    reason: &str,
) -> Result<()> {
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let mut change = machine::ActiveModel {
        id: Set(held(tx, &open).await?.id),
        state: Set(state.as_str().to_owned()),
        ..Default::default()
    };
    if state == State::Stopped {
        change.restart_needed = Set(false);
    }
    let machine = change.update(tx).await?;
    let event = (EventKind::Failed, Some(reason));
    noted(tx, &open, &machine, event, now).await?;
    announce(call, &machine)?;
    ended(call, open.ended(FAILED, now), &machine).await
}

pub(crate) async fn ended<P: Send + Sync + 'static>(
    call: &Call<P>,
    open: row::Model,
    machine: &machine::Model,
) -> Result<()> {
    operation::keep(call.tx()?, open.clone()).await?;
    if machine.want != DELETED || open.is_deletion() {
        return Ok(());
    }
    let asked_by = open.stopper().map(|id| open.number(STOPPER, id));
    gone(call, machine, asked_by.transpose()?.as_ref()).await
}

fn busy<'a>(detail: Option<&str>, held: &'a [AddressRef]) -> Option<&'a AddressRef> {
    let ip: IpAddr = detail?.parse().ok()?;
    held.iter().find(|address| address.ip == ip)
}

pub(crate) fn disordered(open: &row::Model) -> KeelError {
    KeelError::internal(ORDER).param("id", open.id.as_str())
}

pub(crate) async fn held(tx: &Db, open: &row::Model) -> Result<machine::Model> {
    machine::Entity::find_by_id(open.machine_id.as_str())
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(not_found)
}

pub(crate) async fn wants(tx: &Db, machine: &str, want: &str) -> Result<()> {
    machine::ActiveModel {
        id: Set(machine.to_owned()),
        want: Set(want.to_owned()),
        off_seen_at: Set(None),
        ..Default::default()
    }
    .update(tx)
    .await?;
    Ok(())
}

pub(crate) async fn noted(
    tx: &Db,
    open: &row::Model,
    machine: &machine::Model,
    (kind, reason): (EventKind, Option<&str>),
    at: DateTime<Utc>,
) -> Result<()> {
    let id = open.number("machine_id", &machine.id)?;
    let operation = open.number("id", &open.id)?;
    let node = open.number("node_id", &machine.node_id)?;
    let principal = open.asked_by();
    let principal = principal.map(|principal| open.number("principal", principal));
    let principal = principal.transpose()?;
    let entry = Entry {
        machine: &id,
        kind,
        reason,
        operation: Some(&operation),
        principal: principal.as_ref(),
        node: Some(&node),
        at,
    };
    history::record(tx, entry).await?;
    Ok(())
}

pub(crate) fn announce<P>(call: &Call<P>, machine: &machine::Model) -> Result<()> {
    let own = |member: &str, id: &str| id.parse::<Id>().map_err(|_| machine.unreadable(member));
    let id = own("id", &machine.id)?;
    let subject = EventSubject {
        kind: SUBJECT.to_owned(),
        id,
        account_id: Some(own("account", &machine.account_id)?),
    };
    let told = json!({ "id": id, "name": machine.name, "state": machine.state });
    call.emit_about(CHANGED, subject, &told)
}
