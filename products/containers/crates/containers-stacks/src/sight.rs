use std::collections::BTreeSet;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel_containers_core::api::{Known, Present, Underway, known, stacks_underway, takes_actions};
use keel_containers_servers::api::Server;

use crate::spec::Whole;

const NOT_CONNECTED: &str = "containers.server.error.not_connected";
pub(crate) const IN_PROGRESS: &str = "containers.failed.in_progress";
const ADDRESS: &str = "containers.stack.error.address";
const NO_ADDRESS: &str = "containers.stack.error.no_address";
const FOREIGN: &str = "containers.stack.error.foreign";
const TAKEN: &str = "containers.container.error.taken";
const PORT_MOVES: &str = "containers.stack.error.port_moves";
const NETWORK_FOREIGN: &str = "containers.container.error.network_foreign";

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackMessage")]
pub(crate) struct Message {
    key: String,
    params: Map<String, Value>,
}

pub(crate) struct Sight {
    pub(crate) is_connected: bool,
    pub(crate) underway: Option<Underway>,
    pub(crate) known: Known,
}

impl Message {
    pub(crate) fn of(error: &KeelError) -> Self {
        Self {
            key: error.key().to_owned(),
            params: error.params().clone(),
        }
    }

    fn plain(key: &str) -> Self {
        Self {
            key: key.to_owned(),
            params: Map::new(),
        }
    }

    pub(crate) fn port_moves(port: u16, from: &str, to: &str) -> Self {
        let params = [
            ("port", port.to_string()),
            ("from", from.to_owned()),
            ("to", to.to_owned()),
        ];
        let params = params.map(|(name, value)| (name.to_owned(), json!(value)));
        Self {
            key: PORT_MOVES.to_owned(),
            params: params.into_iter().collect(),
        }
    }

    pub(crate) fn no_address(address: IpAddr, there: &[IpAddr]) -> Self {
        let mut params = Map::from_iter([("address".to_owned(), json!(address))]);
        let there: Vec<String> = there.iter().map(IpAddr::to_string).collect();
        let key = if there.is_empty() {
            NO_ADDRESS
        } else {
            params.insert("addresses".to_owned(), json!(there.join(", ")));
            ADDRESS
        };
        Self {
            key: key.to_owned(),
            params,
        }
    }

    fn about(key: &str, name: &str) -> Self {
        Self {
            key: key.to_owned(),
            params: Map::from_iter([("name".to_owned(), json!(name))]),
        }
    }
}

impl Sight {
    pub(crate) async fn of<P>(
        call: &Call<P>,
        server: &Server,
        stack: Option<&str>,
    ) -> Result<Self> {
        let underway = match stack {
            Some(id) => underway(call, id).await?,
            None => None,
        };
        Ok(Self {
            is_connected: takes_actions(&server.state),
            underway,
            known: known(call, &server.id).await?,
        })
    }

    pub(crate) fn members(&self, stack: &str) -> Vec<&Present> {
        let containers = self.known.containers.iter();
        containers.filter(|one| is_member(one, stack)).collect()
    }

    pub(crate) fn is_busy(&self, stack: &str) -> bool {
        self.underway.is_some() || self.members(stack).iter().any(|one| one.is_busy)
    }

    pub(crate) fn blocked(&self, whole: &Whole<'_>) -> Vec<Message> {
        let known = &self.known;
        let volumes = whole.volumes.iter().map(|one| one.name.as_str());
        let networks: BTreeSet<&str> = whole.networks.iter().map(|one| one.name.as_str()).collect();
        let mut held = volumes.chain(networks.iter().copied());
        let is_busy =
            self.is_busy(whole.name) || held.any(|name| known.busy.iter().any(|busy| busy == name));
        let services = whole.services.iter();
        let names: BTreeSet<&str> = services.map(|one| one.container.as_str()).collect();
        let mut taken = BTreeSet::new();
        let mut is_foreign = false;
        for one in &known.containers {
            if one.project.as_deref() == Some(whole.name) {
                is_foreign |= !one.is_own;
            } else if names.contains(one.name.as_str()) {
                taken.insert(one.name.as_str());
            }
        }
        let others = known.networks.iter().filter(|(_, _, is_own)| !is_own);
        let others = others.map(|(name, ..)| name.as_str());
        let strange: BTreeSet<&str> = others.filter(|name| networks.contains(name)).collect();
        let whole_set = [
            (!self.is_connected).then(|| Message::plain(NOT_CONNECTED)),
            is_busy.then(|| Message::plain(IN_PROGRESS)),
            is_foreign.then(|| Message::about(FOREIGN, whole.name)),
        ];
        let taken = taken.into_iter().map(|name| Message::about(TAKEN, name));
        let strange = strange.into_iter();
        let strange = strange.map(|name| Message::about(NETWORK_FOREIGN, name));
        whole_set
            .into_iter()
            .flatten()
            .chain(taken)
            .chain(strange)
            .collect()
    }
}

pub(crate) fn is_member(one: &Present, stack: &str) -> bool {
    one.is_own && one.project.as_deref() == Some(stack)
}

pub(crate) async fn underway<P>(call: &Call<P>, stack: &str) -> Result<Option<Underway>> {
    let mut underway = stacks_underway(call, &[stack.to_owned()]).await?;
    Ok(underway.remove(stack))
}
