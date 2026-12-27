use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio::sync::OnceCell;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::account::CustomKind;
use keel_kube_client::{Discovery, Error, ObjectKind};

use crate::object_list::Reader;
use crate::object_place::{Gate, Refusal, foreign_kind};
use crate::workload_page::within;
use crate::{cluster, snapshot};

const EVERY: Duration = Duration::from_secs(600);
const AGAIN: Duration = Duration::from_secs(15);
const ANSWER: Duration = Duration::from_secs(10);
pub(crate) const UNNAMED: &str = "kube.custom.error.unnamed";
const SECRET: &str = "secret";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declared {
    name: CustomKind,
    kind: String,
    namespaced: bool,
    served: Vec<ObjectKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unfound {
    Absent,
    Unnamed,
    Closed,
}

pub(crate) fn is_secret(kind: &str) -> bool {
    kind.eq_ignore_ascii_case(SECRET)
}

impl Declared {
    pub(crate) fn find(answer: &Discovery, name: &CustomKind) -> Result<Self, Unfound> {
        let Discovery::Known(found) = answer else {
            return Err(Unfound::Unnamed);
        };
        let (group, plural) = (name.group(), name.plural());
        let own = found
            .resources
            .iter()
            .find(|own| own.group == group && own.plural == plural);
        let Some(own) = own else {
            let is_silent = found.silent.iter().any(|silent| silent == group);
            return Err(if is_silent {
                Unfound::Unnamed
            } else {
                Unfound::Absent
            });
        };
        if is_secret(&own.kind) {
            return Err(Unfound::Closed);
        }
        let served = own.versions.iter().map(|version| {
            ObjectKind::parse(group, version, plural, &own.kind, own.namespaced)
                .map_err(|_| Unfound::Closed)
        });
        Ok(Self {
            name: name.clone(),
            kind: own.kind.clone(),
            namespaced: own.namespaced,
            served: served.collect::<Result<_, _>>()?,
        })
    }

    pub(crate) fn name(&self) -> &CustomKind {
        &self.name
    }

    pub(crate) fn kind(&self) -> &str {
        &self.kind
    }

    pub(crate) fn is_namespaced(&self) -> bool {
        self.namespaced
    }

    pub(crate) fn served(&self) -> &[ObjectKind] {
        &self.served
    }

    pub(crate) fn print(&self) -> String {
        let versions: Vec<&str> = self.served.iter().map(ObjectKind::version).collect();
        let place = if self.namespaced { "placed" } else { "whole" };
        format!("{}/{place}/{}", self.name, versions.join(","))
    }
}

struct Answer {
    since: Instant,
    named: Discovery,
}

impl Answer {
    fn settles(&self, name: &CustomKind, now: Instant) -> Option<Result<Declared, Unfound>> {
        let found = Declared::find(&self.named, name);
        (found.is_ok() || now.duration_since(self.since) < AGAIN).then_some(found)
    }
}

type Reading = Arc<OnceCell<Arc<Answer>>>;

struct Held {
    print: [u8; 32],
    last: Option<Arc<Answer>>,
    lost: BTreeSet<CustomKind>,
    next: Reading,
}

impl Held {
    fn new(print: [u8; 32]) -> Self {
        Self {
            print,
            last: None,
            lost: BTreeSet::new(),
            next: Reading::default(),
        }
    }

    fn settle(&mut self, now: Instant) {
        if let Some(answer) = self.next.get() {
            self.last = Some(Arc::clone(answer));
            self.lost.clear();
            self.next = Reading::default();
        }
        let is_young = |last: &Arc<Answer>| now.duration_since(last.since) < EVERY;
        self.last = self.last.take().filter(is_young);
    }

    fn is_needed(&self) -> bool {
        self.last.is_some() || Arc::strong_count(&self.next) > 1
    }
}

#[derive(Default)]
pub(crate) struct CustomKinds(Mutex<BTreeMap<String, Held>>);

impl CustomKinds {
    pub(crate) async fn find(
        &self,
        reader: &Reader,
        db: &Db,
        gate: &Gate,
        name: &CustomKind,
    ) -> Result<Result<Declared, Refusal>> {
        let now = Instant::now();
        let (last, next) = self.held(gate.row(), name, now);
        let found = match last.and_then(|last| last.settles(name, now)) {
            Some(found) => found,
            None => {
                let until = now + ANSWER;
                let client = match reader.client(db, gate, until).await? {
                    Ok(client) => client,
                    Err(refusal) => return Ok(Err(refusal)),
                };
                let read = next
                    .get_or_try_init(|| async {
                        let since = Instant::now();
                        within(until, client.discovery()).await.map(|answer| {
                            Arc::new(Answer {
                                since,
                                named: narrowed(answer),
                            })
                        })
                    })
                    .await;
                match read {
                    Ok(answer) => Declared::find(&answer.named, name),
                    Err(error) => return Ok(Err(unread(gate, &error))),
                }
            }
        };
        match found {
            Ok(own) => Ok(Ok(own)),
            Err(Unfound::Absent) => Ok(Err(Refusal::Absent)),
            Err(Unfound::Unnamed) => Ok(Err(Refusal::Silent(UNNAMED.to_owned()))),
            Err(Unfound::Closed) => Err(foreign_kind()),
        }
    }

    pub(crate) fn lose(&self, cluster: &str, name: &CustomKind) {
        if let Some(own) = self.locked().get_mut(cluster) {
            own.settle(Instant::now());
            own.lost.insert(name.clone());
        }
    }

    fn held(
        &self,
        row: &cluster::Model,
        name: &CustomKind,
        now: Instant,
    ) -> (Option<Arc<Answer>>, Reading) {
        let print = snapshot::print(row);
        let mut held = self.locked();
        held.retain(|_, own| {
            own.settle(now);
            own.is_needed()
        });
        let own = held
            .entry(row.id.clone())
            .or_insert_with(|| Held::new(print));
        if own.print != print {
            *own = Held::new(print);
        }
        let last = own.last.clone().filter(|_| !own.lost.contains(name));
        (last, Arc::clone(&own.next))
    }

    fn locked(&self) -> MutexGuard<'_, BTreeMap<String, Held>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn unread(gate: &Gate, error: &Error) -> Refusal {
    let refusal = gate.refusal(error);
    tracing::warn!(cluster = gate.id(), error = %error, "the kinds a cluster defines itself were not read");
    refusal
}

fn narrowed(answer: Discovery) -> Discovery {
    match answer {
        Discovery::Unknown => Discovery::Unknown,
        Discovery::Known(mut found) => {
            found
                .resources
                .retain(|own| CustomKind::new(&own.group, &own.plural).is_ok());
            found.resources.shrink_to_fit();
            Discovery::Known(found)
        }
    }
}

#[cfg(test)]
pub(crate) fn sample(plural: &str, namespaced: bool) -> Declared {
    let name = CustomKind::new("example.com", plural).expect("an own kind");
    let served = tests::served(plural, "Backup", namespaced);
    Declared::find(&tests::answer(vec![served]), &name).expect("a declared kind")
}

#[cfg(test)]
mod tests {
    use keel_kube_client::{Found, Served};

    use super::*;

    pub(super) fn served(plural: &str, kind: &str, namespaced: bool) -> Served {
        Served {
            group: "example.com".to_owned(),
            plural: plural.to_owned(),
            kind: kind.to_owned(),
            versions: vec!["v2".to_owned(), "v1".to_owned()],
            namespaced,
        }
    }

    pub(super) fn answer(resources: Vec<Served>) -> Discovery {
        Discovery::Known(Found {
            resources,
            silent: vec!["late.example.com".to_owned()],
        })
    }

    #[test]
    fn a_kind_is_taken_from_what_the_cluster_names_and_never_a_secret() {
        let named = answer(vec![
            served("backups", "Backup", true),
            served("vaults", "Secret", true),
            served("boxes", "SECRET", true),
            served("watch", "Watch", true),
        ]);
        let find = |answer: &Discovery, group: &str, plural: &str| {
            let name = CustomKind::new(group, plural).expect("an own kind");
            Declared::find(answer, &name)
        };
        let own = find(&named, "example.com", "backups").expect("a declared kind");
        let versions: Vec<&str> = own.served().iter().map(ObjectKind::version).collect();
        assert_eq!((own.kind(), versions), ("Backup", vec!["v2", "v1"]));
        assert_eq!(own.print(), "backups.example.com/placed/v2,v1");
        for (answer, group, plural, expected) in [
            (&named, "example.com", "gadgets", Unfound::Absent),
            (&named, "other.example.com", "backups", Unfound::Absent),
            (&named, "late.example.com", "backups", Unfound::Unnamed),
            (&named, "example.com", "vaults", Unfound::Closed),
            (&named, "example.com", "boxes", Unfound::Closed),
            (&named, "example.com", "watch", Unfound::Closed),
            (
                &Discovery::Unknown,
                "example.com",
                "backups",
                Unfound::Unnamed,
            ),
        ] {
            let found = find(answer, group, plural);
            assert_eq!(found, Err(expected), "{plural}.{group}");
        }
    }

    #[test]
    fn what_a_cluster_named_is_kept_until_it_names_its_kinds_anew() {
        let kinds = CustomKinds::default();
        let (row, start) = (cluster::sample("view"), Instant::now());
        let after = |seconds| start + Duration::from_secs(seconds);
        let name = |plural| CustomKind::new("example.com", plural).expect("an own kind");
        let (backups, gadgets) = (name("backups"), name("gadgets"));
        let reads = |reading: &Reading, plural, seconds| {
            let named = answer(vec![served(plural, "Backup", true)]);
            let since = after(seconds);
            assert!(reading.set(Arc::new(Answer { since, named })).is_ok());
        };
        let knows = |row: &cluster::Model, name: &CustomKind, seconds| {
            let (last, _) = kinds.held(row, name, after(seconds));
            let found = last.and_then(|last| last.settles(name, after(seconds)));
            found.map(|found| found.is_ok())
        };
        let (_, first) = kinds.held(&row, &backups, start);
        assert_eq!(knows(&row, &backups, 0), None);
        reads(&first, "backups", 0);
        assert_eq!(knows(&row, &gadgets, 14), Some(false));
        assert_eq!(knows(&row, &gadgets, 15), None);

        let (_, second) = kinds.held(&row, &gadgets, after(16));
        let (_, same) = kinds.held(&row, &gadgets, after(17));
        assert!(Arc::ptr_eq(&second, &same));
        assert_eq!(knows(&row, &backups, 599), Some(true));
        assert_eq!(knows(&row, &backups, 600), None);
        reads(&second, "gadgets", 600);
        assert_eq!(knows(&row, &gadgets, 1199), Some(true));

        kinds.lose(&row.id, &gadgets);
        assert_eq!(knows(&row, &gadgets, 601), None);
        assert_eq!(knows(&row, &backups, 601), Some(false));
        let changed = cluster::Model {
            access: "full".to_owned(),
            ..row.clone()
        };
        assert_eq!(knows(&changed, &backups, 601), None);
    }
}
