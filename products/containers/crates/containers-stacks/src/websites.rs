use std::collections::BTreeSet;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_containers_core::api::{HostPort, Publications};
use keel_containers_servers::api::Server;

use crate::check::Looked;
use crate::deeds::Deed;
use crate::ready::{Ready, Turn};
use crate::sight::Message;

const FIELD_PORTS: &str = "ports";

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackWebsite",
    rename_all = "camelCase"
)]
pub(crate) struct WebsiteRow {
    service: String,
    domain: String,
    from: u16,
    to: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to_address: Option<String>,
}

#[derive(Default)]
struct Told {
    blocked: Vec<Message>,
    websites: Vec<WebsiteRow>,
}

impl Told {
    fn unless_refused<T: Default>(&mut self, answer: Result<T>) -> Result<T> {
        match answer {
            Err(error) if error.code() == ErrorCode::Conflict => {
                self.blocked.push(Message::of(&error));
                Ok(T::default())
            }
            answer => answer,
        }
    }
}

pub(crate) async fn asked<P>(
    call: &Call<P>,
    db: &Db,
    server: &Server,
    mut looked: Looked,
) -> Result<Looked> {
    let Some(ready) = &looked.ready else {
        return Ok(looked);
    };
    let publications = call.require::<dyn Publications>()?;
    let told = told(publications.as_ref(), db, server, ready).await?;
    if !told.blocked.is_empty() {
        looked.ready = None;
    }
    looked.checked.blocked.extend(told.blocked);
    if publications.may_list(call.principal())? {
        looked.checked.websites = told.websites;
    }
    Ok(looked)
}

async fn told(
    publications: &dyn Publications,
    db: &Db,
    server: &Server,
    ready: &Ready,
) -> Result<Told> {
    let mut told = Told::default();
    let members = ready.members();
    for turn in ready.turns.iter().filter(|turn| turn.deed.makes()) {
        let ports = turn.described.spec.ports.iter();
        let ports = ports.map(|port| HostPort::at(server.site(), port));
        let ports: Vec<HostPort> = ports.collect();
        let is_of_another = members
            .iter()
            .any(|one| one.name == turn.name() && one.service.as_deref() != Some(turn.service()));
        let kept: &[HostPort] = if is_of_another { &[] } else { &ports };
        let change = publications.may_change(db, &server.id, turn.name(), kept);
        let moved = told.unless_refused(change.await)?.into_iter();
        told.websites.extend(moved.map(|moved| WebsiteRow {
            service: turn.service().to_owned(),
            domain: moved.domain,
            from: moved.from,
            to: moved.to,
            from_address: moved.from_address,
            to_address: moved.to_address,
        }));
        for port in &ports {
            let take = publications.may_take(db, server, turn.name(), port, FIELD_PORTS);
            told.unless_refused(take.await)?;
        }
    }
    for turn in ready.turns.iter().filter(|turn| turn.deed == Deed::Start) {
        let Some(one) = &turn.present else {
            continue;
        };
        for port in &one.ports {
            let take = publications.may_take(db, server, &one.name, port, FIELD_PORTS);
            told.unless_refused(take.await)?;
        }
    }
    let names: BTreeSet<&str> = ready.turns.iter().map(Turn::name).collect();
    let members = members.into_iter();
    for one in members.filter(|one| !names.contains(one.name.as_str())) {
        let change = publications.may_change(db, &server.id, &one.name, &[]);
        told.unless_refused(change.await)?;
    }
    Ok(told)
}
