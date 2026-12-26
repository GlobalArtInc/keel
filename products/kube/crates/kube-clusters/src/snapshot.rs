use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, EntityTrait, QuerySelect};
use keel_kube_client::{Namespace, Scope};
use sha2::{Digest as _, Sha256};

use crate::access::Granted;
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
    Ok(stored.filter(|stored| same(polled, stored)))
}

pub(crate) fn same(one: &cluster::Model, other: &cluster::Model) -> bool {
    one.server == other.server
        && one.authority == other.authority
        && one.credential_sealed == other.credential_sealed
        && one.access == other.access
        && one.namespaces == other.namespaces
        && one.secrets == other.secrets
}

pub(crate) fn print(row: &cluster::Model) -> [u8; 32] {
    let seen = json!([
        row.server,
        row.authority,
        row.credential_sealed,
        row.access,
        row.namespaces,
        row.secrets,
    ]);
    Sha256::digest(seen.to_string().as_bytes()).into()
}

pub(crate) fn listed(row: &cluster::Model) -> Option<BTreeSet<Namespace>> {
    match Granted::stored(row) {
        Ok(Granted {
            scope: Scope::Named(names),
            ..
        }) => Some(names),
        _ => None,
    }
}
