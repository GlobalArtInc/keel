use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::SimpleExpr;
use keel::sdk::sea_orm::{ColumnTrait, Condition, ConnectionTrait, EntityTrait, QuerySelect};
use keel::sdk::system::Texts;
use keel_kube_client::{Kind as WorkloadKind, Namespace, Scope, catalog};
use sha2::{Digest as _, Sha256};

use crate::access::Granted;
use crate::object_place::{Gate, Refusal};
use crate::poll::Place;
use crate::showing::Showing;
use crate::{cluster, workload};

const SECRET: &str = "secret";
const DEPLOYMENT: &str = "deployment";

pub struct Snapshot(cluster::Model);

pub async fn all(db: &Db) -> Result<BTreeMap<String, Snapshot>> {
    let rows = cluster::Entity::find().all(db).await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.id.clone(), Snapshot(row)))
        .collect())
}

pub async fn one(db: &Db, id: &str) -> Result<Option<Snapshot>> {
    let row = cluster::Entity::find_by_id(id).one(db).await?;
    Ok(row.map(Snapshot))
}

impl Snapshot {
    pub(crate) fn of(row: cluster::Model) -> Self {
        Self(row)
    }

    pub(crate) fn silence(&self) -> Option<Refusal> {
        Gate::of(self.0.clone()).silence()
    }

    pub fn reading(&self) -> Option<Scope> {
        Granted::stored(&self.0)
            .ok()
            .map(|granted| granted.placed())
    }

    pub fn told(
        &self,
        showing: &Showing,
        is_empty: bool,
        texts: &dyn Texts,
        lang: &str,
    ) -> Option<String> {
        let gate = Gate::of(self.0.clone());
        showing.told(&gate, catalog::by_id(SECRET)?, is_empty, texts, lang)
    }

    pub(crate) fn told_of_workloads(
        &self,
        showing: &Showing,
        is_empty: bool,
        texts: &dyn Texts,
        lang: &str,
    ) -> Option<String> {
        let reading = Granted::stored(&self.0).ok()?.reading();
        let is_known = is_empty
            && counted(&self.0, reading).is_some_and(|read| {
                let mut names = showing.names().into_iter().flatten();
                names.all(|name| read.covers(name))
            });
        let gate = Gate::of(self.0.clone());
        showing.told(&gate, catalog::by_id(DEPLOYMENT)?, is_known, texts, lang)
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
        && one.terminal == other.terminal
        && one.reads == other.reads
}

pub(crate) fn print(row: &cluster::Model) -> [u8; 32] {
    let seen = json!([
        row.server,
        row.authority,
        row.credential_sealed,
        row.access,
        row.namespaces,
        row.secrets,
        row.terminal,
        row.reads,
    ]);
    Sha256::digest(seen.to_string().as_bytes()).into()
}

pub fn inside(scope: &Scope, namespace: impl ColumnTrait) -> Option<SimpleExpr> {
    match scope {
        Scope::All => None,
        Scope::Named(names) => Some(namespace.is_in(texts(names))),
        Scope::Except(names) => Some(namespace.is_not_in(texts(names))),
    }
}

pub(crate) fn read_in(row: &cluster::Model, namespace: impl ColumnTrait) -> Option<SimpleExpr> {
    let reading = Granted::stored(row).map_or_else(
        |_| Scope::Named(BTreeSet::new()),
        |granted| granted.reading(),
    );
    inside(&reading, namespace)
}

pub(crate) fn workloads(row: &cluster::Model) -> Condition {
    Condition::all()
        .add(workload::Column::ClusterId.eq(row.id.as_str()))
        .add_option(read_in(row, workload::Column::Namespace))
}

pub fn outside(scope: &Scope, namespace: impl ColumnTrait) -> Option<SimpleExpr> {
    match scope {
        Scope::All => None,
        Scope::Named(names) => Some(namespace.is_not_in(texts(names))),
        Scope::Except(names) => Some(namespace.is_in(texts(names))),
    }
}

fn texts(names: &BTreeSet<Namespace>) -> Vec<&str> {
    names.iter().map(Namespace::as_str).collect()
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
    match read.reduce(Scope::common)? {
        Scope::All => Some(json!(true)),
        Scope::Except(_) => None,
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
    Some(reading.common(read))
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
    fn another_choice_of_what_is_read_or_allowed_makes_former_answers_useless() {
        let row = |mode: &str| cluster::Model {
            reads: Some(json!({ "mode": mode, "namespaces": ["shop"] })),
            ..cluster::sample("view")
        };
        let open = cluster::Model {
            terminal: true,
            ..cluster::sample("view")
        };
        let rows = [row("only"), row("except"), open, cluster::sample("view")];
        for (place, one) in rows.iter().enumerate() {
            for (other_place, other) in rows.iter().enumerate() {
                let is_same = place == other_place;
                assert_eq!(same(one, other), is_same, "{place} {other_place}");
                assert_eq!(print(one) == print(other), is_same);
            }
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
