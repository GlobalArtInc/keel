use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, EntityTrait, QuerySelect};
use keel_kube_client::{Kind as WorkloadKind, Namespace, Scope};
use sha2::{Digest as _, Sha256};

use crate::access::Granted;
use crate::cluster;
use crate::poll::Place;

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

fn common(one: Scope, other: Scope) -> Scope {
    match (one, other) {
        (Scope::All, scope) | (scope, Scope::All) => scope,
        (Scope::Named(one), Scope::Named(other)) => {
            Scope::Named(one.intersection(&other).cloned().collect())
        }
    }
}

pub(crate) fn workloads_read(complete: &BTreeSet<Place>) -> Option<Value> {
    let read = WorkloadKind::ALL.into_iter().map(|kind| {
        let mut names = BTreeSet::new();
        for (_, namespace) in complete.iter().filter(|(own, _)| *own == kind.as_str()) {
            match namespace {
                None => return Scope::All,
                Some(name) => names.extend(Namespace::parse(name).ok()),
            }
        }
        Scope::Named(names)
    });
    match read.reduce(common)? {
        Scope::All => Some(json!(true)),
        Scope::Named(names) => (!names.is_empty())
            .then(|| json!(names.iter().map(Namespace::as_str).collect::<Vec<_>>())),
    }
}

pub(crate) fn counted(row: &cluster::Model, reading: Scope) -> Option<Scope> {
    let read = match row.workloads_read.as_ref()? {
        Value::Bool(true) => Scope::All,
        Value::Array(names) => Scope::Named(
            names
                .iter()
                .filter_map(|name| Namespace::parse(name.as_str()?).ok())
                .collect(),
        ),
        _ => return None,
    };
    Some(common(reading, read))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(names: &[&str]) -> Scope {
        let named = |name: &&str| Namespace::parse(name).expect("a namespace");
        Scope::Named(names.iter().map(named).collect())
    }

    #[test]
    fn workloads_are_counted_only_where_every_kind_of_them_was_read() {
        let read = |places: &[Option<&str>], left_out: Option<WorkloadKind>| {
            let kinds = WorkloadKind::ALL.into_iter();
            let complete = kinds
                .filter(|kind| Some(*kind) != left_out)
                .flat_map(|kind| {
                    places
                        .iter()
                        .map(move |place| (kind.as_str(), place.map(str::to_owned)))
                })
                .collect();
            let row = cluster::Model {
                workloads_read: workloads_read(&complete),
                ..cluster::sample("view")
            };
            counted(&row, scope(&["bank", "shop"]))
        };
        let job = Some(WorkloadKind::Job);
        for (places, left_out, expected) in [
            (&[None][..], None, Some(scope(&["bank", "shop"]))),
            (&[None], job, None),
            (&[Some("shop"), Some("blog")], None, Some(scope(&["shop"]))),
            (&[Some("shop")], job, None),
            (&[], None, None),
        ] {
            assert_eq!(read(places, left_out), expected, "{places:?} {left_out:?}");
        }
    }

    #[test]
    fn a_kind_read_everywhere_leaves_the_namespaces_of_the_others() {
        let place = |kind: WorkloadKind| match kind {
            WorkloadKind::Job => (kind.as_str(), Some("shop".to_owned())),
            _ => (kind.as_str(), None),
        };
        let complete = WorkloadKind::ALL.into_iter().map(place).collect();
        assert_eq!(workloads_read(&complete), Some(json!(["shop"])));
    }
}
