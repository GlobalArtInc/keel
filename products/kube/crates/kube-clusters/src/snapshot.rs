use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, EntityTrait, QuerySelect};
use keel_kube_client::Namespace;

use crate::cluster;

pub struct Snapshot(cluster::Model);

pub async fn all(db: &Db) -> Result<BTreeMap<String, Snapshot>> {
    let rows = cluster::Entity::find().all(db).await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.id.clone(), Snapshot(row)))
        .collect())
}

impl Snapshot {
    pub fn namespaces(&self) -> Option<BTreeSet<Namespace>> {
        listed(&self.0)
    }

    pub async fn holds<C: ConnectionTrait>(&self, tx: &C) -> Result<bool> {
        Ok(locked(tx, &self.0).await?.is_some())
    }
}

pub(crate) async fn locked<C: ConnectionTrait>(
    tx: &C,
    polled: &cluster::Model,
) -> Result<Option<cluster::Model>> {
    let stored = cluster::Entity::find_by_id(polled.id.as_str())
        .lock_exclusive()
        .one(tx)
        .await?;
    Ok(stored.filter(|stored| {
        polled.server == stored.server
            && polled.authority == stored.authority
            && polled.credential_sealed == stored.credential_sealed
            && polled.access == stored.access
            && polled.namespaces == stored.namespaces
            && polled.secrets == stored.secrets
    }))
}

pub(crate) fn listed(row: &cluster::Model) -> Option<BTreeSet<Namespace>> {
    let names: Option<BTreeSet<Namespace>> = row
        .namespaces
        .as_ref()?
        .as_array()?
        .iter()
        .map(|name| Namespace::parse(name.as_str()?).ok())
        .collect();
    names.filter(|names| !names.is_empty())
}
