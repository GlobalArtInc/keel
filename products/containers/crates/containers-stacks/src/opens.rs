use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_containers_compose as compose;
use keel_containers_core::api::server_addresses;
use keel_containers_rules::ports::Port;
use keel_containers_servers::api::Server;

use crate::check::Looked;
use crate::deeds::Deed;
use crate::ready::{Ready, Turn, service_of};
use crate::sight::Message;

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackOpen")]
pub(crate) struct OpenRow {
    service: String,
    container: String,
    #[schemars(with = "String")]
    address: IpAddr,
    port: u16,
    target: u16,
    protocol: &'static str,
}

pub(crate) fn opens(ready: &Ready) -> Vec<OpenRow> {
    let mut opens = Vec::new();
    for turn in ready.turns.iter().filter(|turn| turn.deed.makes()) {
        let new = outside(turn).filter(|(_, port)| !is_agreed(ready, turn, port));
        opens.extend(new.map(|(address, port)| OpenRow {
            service: turn.service().to_owned(),
            container: turn.name().to_owned(),
            address,
            port: port.server_port.get(),
            target: port.container_port.get(),
            protocol: port.protocol.as_str(),
        }));
    }
    opens
}

pub(crate) fn places(opens: &[OpenRow]) -> String {
    let places = opens.iter();
    let places: BTreeSet<SocketAddr> = places
        .map(|one| SocketAddr::new(one.address, one.port))
        .collect();
    let places: Vec<String> = places.iter().map(SocketAddr::to_string).collect();
    places.join(", ")
}

pub(crate) async fn nowhere<P>(
    call: &Call<P>,
    server: &Server,
    looked: &Looked,
) -> Result<Vec<Message>> {
    let turns = looked.ready.iter().flat_map(|ready| &ready.turns);
    let wanted: BTreeSet<IpAddr> = turns
        .filter(|turn| turn.deed.makes())
        .flat_map(outside)
        .map(|(address, _)| address.to_canonical())
        .collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let there = match server_addresses(call, server).await {
        Ok(there) => there,
        Err(error) if error.code() == ErrorCode::Unavailable => {
            return Ok(vec![Message::of(&error)]);
        }
        Err(error) => return Err(error),
    };
    let is_gone = |address: &IpAddr| there.iter().all(|one| one.to_canonical() != *address);
    let gone = wanted.into_iter().filter(is_gone);
    Ok(gone
        .map(|address| Message::no_address(address, &there))
        .collect())
}

fn outside(turn: &Turn) -> impl Iterator<Item = (IpAddr, &Port)> {
    let ports = turn.described.spec.ports.iter();
    ports.filter_map(|port| {
        let address = port.address.filter(|address| !address.is_loopback())?;
        Some((address, port))
    })
}

fn is_agreed(ready: &Ready, turn: &Turn, port: &Port) -> bool {
    let before = ready.before.as_ref();
    let before = before.filter(|_| turn.deed == Deed::Recreate);
    let before = before.and_then(|before| service_of(before, turn.service()));
    before.is_some_and(|before| before.ports.iter().any(|one| is_same(one, port)))
}

fn is_same(former: &compose::Port, port: &Port) -> bool {
    former.address == port.address
        && former.published == Some(port.server_port.get())
        && former.target == port.container_port.get()
        && former.protocol.as_str() == port.protocol.as_str()
}
