use std::collections::BTreeMap;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_vm_addresses::api::{Addresses, PoolOffer};
use keel_vm_images::api::{CopyState, ImageRef, Images};
use keel_vm_networks::api::{NetworkRef, Networks};
use keel_vm_nodes::api::NodeDirectory;

use crate::listing::MAX_OPTIONS;
use crate::view::{Words, clusters, nodes};

pub(crate) const NETWORKS: &str = "vm.machine.network.options";
pub(crate) const POOLS: &str = "vm.machine.pool.options";
pub(crate) const STORAGES: &str = "vm.machine.storage.options";
const IMAGES: &str = "vm.machine.image.options";
const ACCOUNT: &str = "account";
const NETWORK: &str = "network";
const NEXT: &str = "vm.machine.text.next_address";
const EXHAUSTED: &str = "vm.machine.text.no_address_left";

pub(crate) fn offered(query: &OptionsQuery, mut data: Vec<Choice>) -> Choices {
    let limit = query.limit.clamp(1, MAX_OPTIONS) as usize;
    let search = query.search.trim().to_lowercase();
    data.retain(|choice| {
        let found = search.is_empty()
            || choice.label.to_lowercase().contains(&search)
            || choice.value.eq_ignore_ascii_case(&search);
        let named = query.values.is_empty() || query.values.contains(&choice.value);
        let next = query.cursor.as_ref();
        found && named && next.is_none_or(|cursor| choice.value > *cursor)
    });
    data.sort_by(|one, other| one.value.cmp(&other.value));
    let more = data.len() > limit;
    data.truncate(limit);
    Choices {
        data,
        more,
        total: None,
    }
}

pub(crate) fn is_ready(image: &ImageRef) -> bool {
    let mut copies = image.copies.iter();
    copies.any(|copy| copy.state == CopyState::Ready)
}

pub(crate) async fn network_choices<P: Send + Sync>(
    call: &Call<P>,
    account: &Id,
) -> Result<Vec<Choice>> {
    let networks = call.require::<dyn Networks>()?;
    let networks = networks.usable_by(call.db(), account).await?;
    let clusters = clusters(call).await?;
    let several = clusters.len() > 1;
    let choice = |network: NetworkRef| {
        let home = network.cluster.to_string();
        let mut clusters = clusters.iter().filter(|_| several);
        Choice {
            group: clusters
                .find(|cluster| cluster.value == home)
                .map(|cluster| cluster.label.clone()),
            ..Choice::new(network.id.to_string(), network.name)
        }
    };
    Ok(networks.into_iter().map(choice).collect())
}

pub(crate) fn pool_choice(offer: &PoolOffer, words: &Words<'_>) -> Choice {
    let choice = Choice::new(offer.pool.to_string(), offer.subnet.as_str());
    match offer.next {
        Some(next) if next.is_ipv4() => choice.hint(words.say(NEXT, &json!({ "ip": next }))),
        None if offer.reserved.is_empty() => choice.hint(words.say(EXHAUSTED, &json!({}))),
        _ => choice,
    }
}

async fn asked_for(call: &Call<OptionsQuery>) -> Result<Option<Id>> {
    let named = call.params().scope.get(ACCOUNT);
    let Some(named) = named.filter(|named| !named.is_null()) else {
        return call.resolve_account(None).await.map(Some);
    };
    let Some(named) = id(named) else {
        return Ok(None);
    };
    match call.resolve_account(Some(named)).await {
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        resolved => resolved.map(Some),
    }
}

fn id(value: &Value) -> Option<Id> {
    value.as_str()?.parse().ok()
}

pub(crate) fn networks() -> FunctionDef {
    function::<OptionsQuery, Choices>(NETWORKS)
        .kind(Kind::Options)
        .access(Level::User, crate::MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let choices = match asked_for(&call).await? {
                Some(account) => network_choices(&call, &account).await?,
                None => Vec::new(),
            };
            Ok(offered(call.params(), choices))
        })
}

pub(crate) fn images() -> FunctionDef {
    function::<OptionsQuery, Choices>(IMAGES)
        .kind(Kind::Options)
        .access(Level::User, crate::MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let images = match asked_for(&call).await? {
                Some(account) => {
                    let images = call.require::<dyn Images>()?;
                    images.usable_by(call.db(), &account).await?
                }
                None => Vec::new(),
            };
            let choices = images
                .into_iter()
                .filter(is_ready)
                .map(|image| {
                    Choice::new(image.id.to_string(), image.name).hint(image.arch.as_str())
                })
                .collect();
            Ok(offered(call.params(), choices))
        })
}

pub(crate) fn pools() -> FunctionDef {
    function::<OptionsQuery, Choices>(POOLS)
        .kind(Kind::Options)
        .access(Level::User, crate::MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let choices = match asked_for(&call).await? {
                Some(account) => pools_of(&call, &account).await?,
                None => Vec::new(),
            };
            Ok(offered(call.params(), choices))
        })
}

pub(crate) fn storages() -> FunctionDef {
    function::<OptionsQuery, Choices>(STORAGES)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let directory = call.require::<dyn NodeDirectory>()?;
            let mut storages = BTreeMap::new();
            for node in nodes(&call).await? {
                let rooms = directory.room(call.db(), &node.id).await?;
                storages.extend(rooms.into_iter().map(|room| (room.storage, room.name)));
            }
            let choices = storages
                .into_iter()
                .map(|(id, name)| Choice::new(id.to_string(), name))
                .collect();
            Ok(offered(call.params(), choices))
        })
}

async fn pools_of(call: &Call<OptionsQuery>, account: &Id) -> Result<Vec<Choice>> {
    let db = call.db();
    let addresses = call.require::<dyn Addresses>()?;
    let mut networks = call
        .require::<dyn Networks>()?
        .usable_by(db, account)
        .await?;
    if let Some(named) = call.params().scope.get(NETWORK) {
        let named = id(named);
        networks.retain(|network| Some(network.id) == named);
    }
    let words = Words::of(call)?;
    let mut choices = Vec::new();
    for network in networks {
        for offer in addresses.offer(db, &network.id, account).await? {
            choices.push(Choice {
                group: Some(network.name.clone()),
                ..pool_choice(&offer, &words)
            });
        }
    }
    Ok(choices)
}
