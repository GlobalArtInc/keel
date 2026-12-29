use std::collections::{BTreeMap, BTreeSet};

use keel_containers_engine::{Network, Volume};
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::lock::Guard;
use crate::store::Store;
use crate::stored;

pub(crate) const FILE: &str = "ours.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ours {
    volumes: BTreeMap<String, String>,
    networks: BTreeSet<String>,
}

#[derive(Clone, Copy)]
pub(crate) struct OursList<'a> {
    store: &'a Store,
}

impl Ours {
    pub(crate) fn has_volume(&self, volume: &Volume) -> bool {
        self.volumes
            .get(&volume.name)
            .is_some_and(|created| *created == volume.created_at)
    }

    pub(crate) fn volume_names(&self) -> impl Iterator<Item = &String> {
        self.volumes.keys()
    }

    pub(crate) fn has_network(&self, id: &str) -> bool {
        self.networks.contains(id)
    }
}

impl<'a> OursList<'a> {
    pub(crate) fn new(store: &'a Store) -> Self {
        Self { store }
    }

    pub(crate) fn get(self) -> Result<Ours, Error> {
        let root = &self.store.root;
        stored::load(root, FILE)?.ok_or(Error::Missing {
            path: root.path_of(FILE)?,
        })
    }

    pub(crate) fn add_volume(self, guard: &Guard<'_>, volume: &Volume) -> Result<(), Error> {
        self.change(guard, |ours| {
            ours.volumes
                .insert(volume.name.clone(), volume.created_at.clone());
        })
    }

    pub(crate) fn forget_volume(self, guard: &Guard<'_>, name: &str) -> Result<(), Error> {
        self.change(guard, |ours| {
            ours.volumes.remove(name);
        })
    }

    pub(crate) fn add_network(self, guard: &Guard<'_>, id: &str) -> Result<(), Error> {
        self.change(guard, |ours| {
            ours.networks.insert(id.to_owned());
        })
    }

    pub(crate) fn forget_gone(
        self,
        guard: &Guard<'_>,
        volumes: &[Volume],
        networks: &[Network],
    ) -> Result<(), Error> {
        self.change(guard, |ours| {
            ours.volumes
                .retain(|name, _| volumes.iter().any(|volume| volume.name == *name));
            ours.networks
                .retain(|id| networks.iter().any(|network| network.id == *id));
        })
    }

    fn change(self, guard: &Guard<'_>, change: impl FnOnce(&mut Ours)) -> Result<(), Error> {
        guard.holds(self.store)?;
        let before = self.get()?;
        let mut after = before.clone();
        change(&mut after);
        if after != before {
            stored::save(&self.store.root, FILE, &after)?;
        }
        Ok(())
    }
}
