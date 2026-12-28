use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::FunctionBuilder;
use keel::sdk::sea_orm::{ActiveModelTrait, Set};
use keel::sdk::system::{SecretCipher, Texts};
use keel_containers_compose::{Service, Stack};
use keel_containers_core::api::{
    Accepted, Present, Publications, StackOrder, StackStep, StackValues, Until, known, may_listen,
    start_stack,
};
use keel_containers_publish::api::withdraw_all;
use keel_containers_rules::names::NetworkId;
use keel_containers_rules::spec::Restart;
use keel_containers_servers::api::{Server, Servers};

use crate::check::{Applied, applied_of, look};
use crate::deeds::is_startable;
use crate::draft::{
    ID_MAX, MANAGE, Pick, changed, find, is_only_draft, locked, not_found, server_of,
};
use crate::entity::stack;
use crate::opens::{OpenRow, places};
use crate::ready::{container_id, remove as remove_step};
use crate::sight::{IN_PROGRESS, Sight, is_member};
use crate::spec::restart_of;
use crate::stored::{ERROR_STORED, Stored};
use crate::websites;

pub(crate) const APPLY: &str = "containers.stack.apply";
pub(crate) const START: &str = "containers.stack.start";
pub(crate) const STOP: &str = "containers.stack.stop";
pub(crate) const RESTART: &str = "containers.stack.restart";
pub(crate) const REMOVE: &str = "containers.stack.remove";
const REMOVE_PREVIEW: &str = "containers.stack.remove.preview";
const ERROR_PLAN_CHANGED: &str = "containers.stack.error.plan_changed";
const ERROR_NOT_APPLICABLE: &str = "containers.stack.error.not_applicable";
const ERROR_NOTHING_TO_DO: &str = "containers.stack.error.nothing_to_do";
const ERROR_OPENS: &str = "containers.stack.error.opens";
const REMOVING_PUBLISHED: &str = "containers.stack.confirm.remove_published";
const UNPUBLISH: &str = "unpublish";
const PLAN_MAX: usize = 64;
const GRACE_MAX: u32 = 600;

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackApply")]
struct StackApply {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    revision: i64,
    #[schemars(length(min = 1, max = PLAN_MAX))]
    plan: String,
    #[serde(default)]
    open: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackApplied")]
struct Begun {
    #[serde(flatten)]
    accepted: Accepted,
    opens: Vec<OpenRow>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackRemove")]
struct StackRemoval {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default)]
    unpublish: bool,
}

struct Held {
    row: stack::Model,
    server: Server,
    sight: Sight,
}

struct Seat {
    present: Present,
    service: Option<Service>,
}

impl Seat {
    fn service_name(&self) -> String {
        self.present.service.clone().unwrap_or_default()
    }

    fn restart(&self) -> Option<Restart> {
        let service = self.service.as_ref();
        service.map(|service| restart_of(service.restart))
    }

    fn grace(&self) -> Option<u32> {
        let grace = self.service.as_ref()?.stop_grace_period?;
        Some(grace.min(GRACE_MAX))
    }

    fn start(&self) -> Result<StackStep> {
        Ok(StackStep::Start {
            service: self.service_name(),
            name: self.present.name.clone(),
            id: container_id(&self.present)?,
        })
    }

    fn wait(&self) -> Result<StackStep> {
        Ok(StackStep::Wait {
            service: self.service_name(),
            name: self.present.name.clone(),
            id: Some(container_id(&self.present)?),
            until: Until::Up,
        })
    }

    fn stop(&self) -> Result<StackStep> {
        Ok(StackStep::Stop {
            service: self.service_name(),
            name: self.present.name.clone(),
            id: container_id(&self.present)?,
            grace: self.grace(),
        })
    }

    fn restarted(&self) -> Result<StackStep> {
        Ok(StackStep::Restart {
            service: self.service_name(),
            name: self.present.name.clone(),
            id: container_id(&self.present)?,
            grace: self.grace(),
        })
    }
}

pub(crate) fn apply() -> FunctionDef {
    function::<StackApply, Begun>(APPLY)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<StackApply>| async move {
            let asked = call.params();
            let Held { row, server, sight } = held(&call, &asked.id).await?;
            if row.revision != asked.revision {
                return Err(changed(&row));
            }
            let cipher = call.require::<dyn SecretCipher>()?;
            let stored = Stored::load(call.tx()?, &row.id, Arc::clone(&cipher)).await?;
            let applied = stored.applied(&row)?;
            let looked = look(stored.text(&row)?, applied, row.expected, sight).await?;
            let looked = websites::asked(&call, call.tx()?, &server, looked).await?;
            let plan = looked.plan(&row.id, row.revision)?;
            let (Some(plan), Some(ready)) = (plan, looked.ready) else {
                return Err(KeelError::conflict(ERROR_NOT_APPLICABLE).param("name", row.name));
            };
            if plan != asked.plan {
                return Err(KeelError::conflict(ERROR_PLAN_CHANGED).param("name", row.name));
            }
            let opens = looked.checked.opens;
            if !opens.is_empty() && !asked.open {
                return Err(KeelError::conflict(ERROR_OPENS)
                    .param("name", row.name)
                    .param("address", places(&opens)));
            }
            let order = ready.order(server, &row.id, APPLY)?;
            if order.steps.is_empty() && !looked.checked.unrecorded {
                return Err(nothing_to_do(&row));
            }
            let snapshot = ready.snapshot()?;
            let accepted = start_stack(&call, order).await?;
            stack::ActiveModel {
                id: Set(row.id),
                applying_sealed: Set(Some(snapshot.sealed(cipher.as_ref())?)),
                ..Default::default()
            }
            .update(call.tx()?)
            .await?;
            Ok(Begun { accepted, opens })
        })
}

pub(crate) fn start() -> FunctionDef {
    on_stack(START).handler(|call: Call<Pick>| async move {
        let held = held(&call, &call.params().id).await?;
        let seats = seats(&call, &held).await?;
        let seats: Vec<Seat> = seats
            .into_iter()
            .filter(|seat| is_startable(&seat.present, seat.restart()))
            .collect();
        may_wake(&call, &held.server, &seats).await?;
        let starts = seats.iter().map(Seat::start);
        let steps = starts.chain(seats.iter().map(Seat::wait));
        begin(&call, held, START, steps.collect::<Result<_>>()?).await
    })
}

pub(crate) fn stop() -> FunctionDef {
    on_stack(STOP).handler(|call: Call<Pick>| async move {
        let held = held(&call, &call.params().id).await?;
        let seats = seats(&call, &held).await?;
        let steps = seats.iter().rev().filter(|seat| seat.present.is_running);
        let steps = steps.map(Seat::stop).collect::<Result<_>>()?;
        begin(&call, held, STOP, steps).await
    })
}

pub(crate) fn restart() -> FunctionDef {
    on_stack(RESTART).handler(|call: Call<Pick>| async move {
        let held = held(&call, &call.params().id).await?;
        let seats = seats(&call, &held).await?;
        let seats: Vec<Seat> = seats
            .into_iter()
            .filter(|seat| seat.present.is_running)
            .collect();
        may_wake(&call, &held.server, &seats).await?;
        let steps = seats.iter().map(Seat::restarted).collect::<Result<_>>()?;
        begin(&call, held, RESTART, steps).await
    })
}

pub(crate) fn remove() -> FunctionDef {
    function::<StackRemoval, Accepted>(REMOVE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<StackRemoval>| async move {
            let asked = call.params();
            let held = held(&call, &asked.id).await?;
            let applied = applied_of(&call, &held.row).await?;
            let seats = seated(&held, &applied);
            if seats.is_empty() && is_only_draft(&held.row) {
                return Err(nothing_to_do(&held.row));
            }
            let running = seats.iter().rev().filter(|seat| seat.present.is_running);
            let mut steps: Vec<StackStep> = running.map(Seat::stop).collect::<Result<_>>()?;
            for seat in seats.iter().rev() {
                steps.push(remove_step(&seat.present)?);
            }
            for (name, id) in networks(&held, applied.stack.as_ref()) {
                let id = NetworkId::new(id.as_str())
                    .map_err(|_| KeelError::internal(ERROR_STORED).param("name", name.as_str()))?;
                steps.push(StackStep::RemoveNetwork { name, id });
            }
            let row = &held.row;
            let named: Vec<&str> = seats
                .iter()
                .map(|seat| seat.present.name.as_str())
                .collect();
            withdraw_all(&call, &row.server_id, &row.name, &named, asked.unpublish).await?;
            send(&call, held, REMOVE, steps).await
        })
}

pub(crate) fn remove_preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(REMOVE_PREVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = find(call.db(), &call.params().id).await?;
            let domains = domains(&call, &row).await?;
            if domains.is_empty() {
                return Ok(ConfirmPreview::default());
            }
            let texts = call.require::<dyn Texts>()?;
            let params = json!({ "domain": domains.join(", ") });
            let told = texts
                .text(&call.principal().lang, REMOVING_PUBLISHED, &params)
                .unwrap_or_else(|| REMOVING_PUBLISHED.to_owned());
            Ok(ConfirmPreview {
                banner: Some(told.clone()),
                banner_status: Some(NoteTone::Warning),
                option: Some(ConfirmOption {
                    param: UNPUBLISH.to_owned(),
                    label: told,
                    always: true,
                    ..ConfirmOption::default()
                }),
                ..ConfirmPreview::default()
            })
        })
}

async fn domains<P>(call: &Call<P>, row: &stack::Model) -> Result<Vec<String>> {
    let publications = call.require::<dyn Publications>()?;
    let known = known(call, &row.server_id).await?;
    let members = known.containers.iter();
    let members: Vec<&Present> = members.filter(|one| is_member(one, &row.name)).collect();
    let mut domains = BTreeSet::new();
    for one in members {
        let of_one = publications.domains(call.db(), call.principal(), &row.server_id, &one.name);
        domains.extend(of_one.await?);
    }
    Ok(domains.into_iter().collect())
}

fn on_stack(name: &'static str) -> FunctionBuilder<Pick, Accepted> {
    function::<Pick, Accepted>(name)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .audit_result()
}

async fn held<P>(call: &Call<P>, id: &str) -> Result<Held> {
    let tx = call.tx()?;
    let server = find(tx, id).await?.server_id;
    if !call.require::<dyn Servers>()?.lock(tx, &server).await? {
        return Err(not_found());
    }
    let row = locked(tx, id).await?;
    let server = server_of(call, &row).await?;
    let sight = Sight::of(call, &server, Some(id)).await?;
    if sight.is_busy(&row.name) {
        return Err(KeelError::conflict(IN_PROGRESS));
    }
    Ok(Held { row, server, sight })
}

async fn seats<P>(call: &Call<P>, held: &Held) -> Result<Vec<Seat>> {
    let applied = applied_of(call, &held.row).await?;
    Ok(seated(held, &applied))
}

async fn may_wake<P>(call: &Call<P>, server: &Server, seats: &[Seat]) -> Result<()> {
    for Seat { present, .. } in seats {
        if !present.holds_its_ports() {
            may_listen(call, server, &present.name, &present.ports).await?;
        }
    }
    Ok(())
}

fn seated(held: &Held, applied: &Applied) -> Vec<Seat> {
    let place = |service: Option<&str>| {
        let mut order = applied.stack.as_ref()?.order.iter();
        order.position(|name| Some(name.as_str()) == service)
    };
    let mut members = held.sight.members(&held.row.name);
    members.sort_by_key(|one| place(one.service.as_deref()).unwrap_or(usize::MAX));
    let seats = members.into_iter().map(|one| Seat {
        service: applied.service(one.service.as_deref()).cloned(),
        present: one.clone(),
    });
    seats.collect()
}

fn networks(held: &Held, applied: Option<&Stack>) -> Vec<(String, String)> {
    let own = format!("{}_", held.row.name);
    let named = applied.map(|applied| applied.networks.as_slice());
    let named = named.unwrap_or_default().iter().map(|one| &one.name);
    let named: Vec<&String> = named.filter(|name| name.starts_with(&own)).collect();
    let known = held.sight.known.networks.iter();
    let known = known.filter(|(name, _, is_own)| *is_own && named.contains(&name));
    known
        .map(|(name, id, _)| (name.clone(), id.clone()))
        .collect()
}

async fn begin(
    call: &Call<Pick>,
    held: Held,
    function: &'static str,
    steps: Vec<StackStep>,
) -> Result<Accepted> {
    if steps.is_empty() {
        return Err(nothing_to_do(&held.row));
    }
    send(call, held, function, steps).await
}

async fn send<P>(
    call: &Call<P>,
    held: Held,
    function: &'static str,
    steps: Vec<StackStep>,
) -> Result<Accepted> {
    let members = held.sight.members(&held.row.name);
    let awaits = if function == REMOVE {
        members.iter().map(|one| one.name.clone()).collect()
    } else {
        Vec::new()
    };
    let networks = steps.iter().filter_map(|step| match step {
        StackStep::RemoveNetwork { name, .. } => Some(name.clone()),
        _ => None,
    });
    let order = StackOrder {
        server: held.server,
        stack: held.row.id,
        name: held.row.name,
        function,
        values: StackValues::default(),
        containers: members.iter().map(|one| one.id.clone()).collect(),
        new_containers: Vec::new(),
        volumes: Vec::new(),
        networks: networks.collect(),
        awaits,
        steps,
    };
    start_stack(call, order).await
}

fn nothing_to_do(row: &stack::Model) -> KeelError {
    KeelError::conflict(ERROR_NOTHING_TO_DO).param("name", row.name.as_str())
}
