use std::collections::BTreeSet;

use keel::prelude::*;
use keel_containers_servers::api::{STATE_CONNECTED, Servers};

use crate::entity::{container, image, network, volume};
use crate::store::UNKNOWN;

pub(crate) const OWN: &str = "own";
pub(crate) const FOREIGN: &str = "foreign";
pub(crate) const VIOLATOR: &str = "violator";
const UNUSED: &str = "unused";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Offers {
    pub(crate) start: bool,
    pub(crate) stop: bool,
    pub(crate) restart: bool,
    pub(crate) remove: bool,
    pub(crate) update: bool,
    pub(crate) revert: bool,
}

pub fn takes_actions(state: &str) -> bool {
    state == STATE_CONNECTED
}

pub(crate) struct OpenServers(BTreeSet<String>);

impl OpenServers {
    pub(crate) async fn now<P>(call: &Call<P>) -> Result<Self> {
        let servers = call.require::<dyn Servers>()?.list(call.db()).await?;
        let open = servers
            .into_iter()
            .filter(|server| takes_actions(&server.state));
        Ok(Self(open.map(|server| server.id).collect()))
    }

    pub(crate) fn has(&self, server: &str) -> bool {
        self.0.contains(server)
    }
}

pub(crate) fn container(row: &container::Model) -> Offers {
    if row.status == UNKNOWN {
        return Offers::default();
    }
    let is_there = row.engine_id.is_some();
    let may_run = is_there
        && match row.kind.as_str() {
            OWN => !row.shared_ids,
            FOREIGN | VIOLATOR => true,
            _ => false,
        };
    let may_change = is_there && row.kind == OWN && !row.shared_ids;
    Offers {
        update: may_change,
        revert: may_change && row.has_previous,
        start: may_run && !row.running,
        stop: is_there && row.running,
        restart: may_run && row.running,
        remove: match row.kind.as_str() {
            OWN => is_there || row.number.is_some(),
            FOREIGN => is_there && !row.running,
            _ => false,
        },
    }
}

pub(crate) fn image(row: &image::Model) -> bool {
    row.state == UNUSED
}

pub(crate) fn volume(row: &volume::Model) -> bool {
    row.own && row.used_by.0.is_empty()
}

pub(crate) fn network(row: &network::Model) -> bool {
    row.own && row.used_by.0.is_empty()
}
