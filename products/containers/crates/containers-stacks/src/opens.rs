use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_containers_core::api::{HostPort, server_addresses};
use keel_containers_rules::ports::{Port, Protocol};
use keel_containers_servers::api::Server;

use crate::check::Looked;
use crate::deeds::Deed;
use crate::ready::{Ready, Turn};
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
        let new = outside(turn).filter(|(address, port)| !is_agreed(turn, *address, port));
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
    let places: BTreeSet<(SocketAddr, &str)> = places
        .map(|one| (SocketAddr::new(one.address, one.port), one.protocol))
        .collect();
    let places = places.into_iter().map(|(place, protocol)| {
        if protocol == Protocol::Udp.as_str() {
            format!("{place}/{protocol}")
        } else {
            place.to_string()
        }
    });
    places.collect::<Vec<_>>().join(", ")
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

fn is_agreed(turn: &Turn, address: IpAddr, port: &Port) -> bool {
    let present = turn.present.as_ref();
    let present = present.filter(|one| turn.deed == Deed::Recreate && one.is_running);
    present.is_some_and(|present| present.ports.iter().any(|one| is_same(one, address, port)))
}

fn is_same(open: &HostPort, address: IpAddr, port: &Port) -> bool {
    let wanted = HostPort::at(address, port);
    let stands = open.address.parse::<IpAddr>();
    stands.is_ok_and(|stands| stands.to_canonical() == address.to_canonical())
        && open.server_port == wanted.server_port
        && open.container_port == wanted.container_port
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_protocol_of_a_place_is_named_and_always_in_the_same_order() {
        let row = |address: &str, protocol: &'static str| OpenRow {
            service: "dns".to_owned(),
            container: "shop-dns".to_owned(),
            address: address.parse().expect("an address"),
            port: 5353,
            target: 5353,
            protocol,
        };
        let told = places(&[
            row("2001:db8::10", "udp"),
            row("203.0.113.10", "udp"),
            row("203.0.113.10", "tcp"),
        ]);
        let wanted = "203.0.113.10:5353, 203.0.113.10:5353/udp, [2001:db8::10]:5353/udp";
        assert_eq!(told, wanted);
    }
}
