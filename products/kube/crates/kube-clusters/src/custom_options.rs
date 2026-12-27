use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio::time::Instant;

use crate::api::scoped_cluster;
use crate::definition_list::{self, Named};
use crate::object_list::{Picked, READ, Reader};
use crate::object_place::{Gate, Refusal};
use crate::search::folded;
use crate::snapshots::Sheet;
use crate::{cluster, probe, snapshot};

pub(crate) const OPTIONS: &str = "kube.custom.options";
const MAX_OPTIONS: u32 = 1000;
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Offered {
    name: String,
    group: String,
    kind: String,
    label: String,
    list: Option<&'static str>,
}

impl Offered {
    fn all(sheet: &Sheet) -> Arc<[Self]> {
        let mut found: Vec<Self> = sheet
            .lines
            .iter()
            .filter_map(|line| {
                let Named { name, group, list } = definition_list::named(line)?;
                Some(Self {
                    name,
                    group,
                    kind: line.name.clone(),
                    label: worded(&line.name),
                    list,
                })
            })
            .collect();
        found.sort_by_cached_key(|own| {
            let group = own.group.clone();
            (group, own.label.to_lowercase(), own.name.clone())
        });
        found.into()
    }

    fn holds(&self, needle: &str) -> bool {
        [&self.name, &self.kind, &self.label]
            .iter()
            .any(|text| folded(text).contains(needle))
    }

    fn choice(&self) -> Choice {
        Choice {
            group: Some(self.group.clone()),
            to: self.list.map(str::to_owned),
            ..Choice::new(self.name.as_str(), self.label.as_str())
        }
    }
}

struct Held {
    print: [u8; 32],
    since: Instant,
    kinds: Arc<[Offered]>,
}

impl Held {
    fn is_young(&self, now: Instant) -> bool {
        now.duration_since(self.since) < KEPT
    }
}

#[derive(Default)]
struct Last(Mutex<BTreeMap<String, Held>>);

impl Last {
    fn keep(&self, row: &cluster::Model, kinds: &Arc<[Offered]>, now: Instant) {
        let mut held = self.locked();
        held.retain(|_, own| own.is_young(now));
        held.insert(
            row.id.clone(),
            Held {
                print: snapshot::print(row),
                since: now,
                kinds: Arc::clone(kinds),
            },
        );
    }

    fn find(&self, row: &cluster::Model, now: Instant) -> Option<Arc<[Offered]>> {
        let held = self.locked();
        let own = held.get(&row.id)?;
        let is_same = own.print == snapshot::print(row);
        (is_same && own.is_young(now)).then(|| Arc::clone(&own.kinds))
    }

    fn instead_of(
        &self,
        refusal: &Refusal,
        row: &cluster::Model,
        now: Instant,
    ) -> Option<Arc<[Offered]>> {
        match refusal {
            Refusal::Silent(reason) if probe::is_out_of_reach(reason) => self.find(row, now),
            _ => None,
        }
    }

    fn locked(&self) -> MutexGuard<'_, BTreeMap<String, Held>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) fn options(reader: Reader) -> FunctionDef {
    let last = Arc::new(Last::default());
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(move |call: Call<OptionsQuery>| {
            let (reader, last) = (reader.clone(), Arc::clone(&last));
            async move { offered(&call, &reader, &last).await }
        })
}

async fn offered(call: &Call<OptionsQuery>, reader: &Reader, last: &Last) -> Result<Choices> {
    let query = call.params();
    if scoped_cluster(&query.scope).is_none() {
        return Ok(Choices::default());
    }
    let Some((_, gate)) = Gate::chosen(call.db(), &query.scope).await? else {
        return Ok(Choices::default());
    };
    let kinds = read(call.db(), &gate, reader, last).await?;
    if !query.values.is_empty() {
        let asked = kinds.iter().filter(|own| query.values.contains(&own.name));
        return Ok(Choices {
            data: asked.map(Offered::choice).collect(),
            more: false,
            total: None,
        });
    }
    let passed = match query.cursor.as_deref() {
        None | Some("") => 0,
        Some(cursor) => after(&kinds, cursor)?,
    };
    let needle = folded(query.search.trim());
    let limit = query.limit.clamp(1, MAX_OPTIONS) as usize;
    let mut found: Vec<Choice> = kinds
        .iter()
        .skip(passed)
        .filter(|own| own.holds(&needle))
        .take(limit + 1)
        .map(Offered::choice)
        .collect();
    let more = found.len() > limit;
    found.truncate(limit);
    Ok(Choices {
        data: found,
        more,
        total: Some(kinds.len() as u64),
    })
}

async fn read(db: &Db, gate: &Gate, reader: &Reader, last: &Last) -> Result<Arc<[Offered]>> {
    let read = reader
        .sheet(db, gate, definition_list::READS, &Picked::default())
        .await?;
    match read {
        Ok(found) => {
            let kinds = Offered::all(&found.sheet);
            last.keep(gate.row(), &kinds, Instant::now());
            Ok(kinds)
        }
        Err(refusal) => {
            let kept = last.instead_of(&refusal, gate.row(), Instant::now());
            kept.ok_or_else(|| refusal.into())
        }
    }
}

fn after(kinds: &[Offered], cursor: &str) -> Result<usize> {
    let (_, group) = cursor
        .split_once('.')
        .ok_or_else(|| KeelError::validation("keel.error.validation").field("cursor"))?;
    let place = kinds.iter().position(|own| own.name == cursor);
    Ok(place.map_or_else(
        || kinds.partition_point(|own| own.group.as_str() < group),
        |place| place + 1,
    ))
}

fn worded(kind: &str) -> String {
    let mut words = String::with_capacity(kind.len() + 4);
    let mut before: Option<char> = None;
    let mut letters = kind.chars().peekable();
    while let Some(letter) = letters.next() {
        let is_last_capital = letters.peek().is_some_and(|next| next.is_lowercase());
        let starts_a_word = letter.is_uppercase()
            && before.is_some_and(|before| {
                before.is_lowercase()
                    || before.is_numeric()
                    || (before.is_uppercase() && is_last_capital)
            });
        if starts_a_word {
            words.push(' ');
        }
        words.push(letter);
        before = Some(letter);
    }
    words
}

#[cfg(test)]
mod tests {
    use keel_kube_client::{CertificateFault, Error};

    use super::*;

    fn kinds(names: &[(&str, &str)]) -> Arc<[Offered]> {
        names
            .iter()
            .map(|(group, plural)| Offered {
                name: format!("{plural}.{group}"),
                group: (*group).to_owned(),
                kind: "Backup".to_owned(),
                label: "Backup".to_owned(),
                list: None,
            })
            .collect()
    }

    #[test]
    fn a_kind_is_told_in_words_and_an_abbreviation_is_one_of_them() {
        for (kind, words) in [
            ("Certificate", "Certificate"),
            (
                "VerticalPodAutoscalerCheckpoint",
                "Vertical Pod Autoscaler Checkpoint",
            ),
            ("HTTPRoute", "HTTP Route"),
            ("BGPPeer", "BGP Peer"),
            ("L2Advertisement", "L2 Advertisement"),
            ("OCIRepository", "OCI Repository"),
            ("IPAddressPool", "IP Address Pool"),
            ("CiliumBGPClusterConfig", "Cilium BGP Cluster Config"),
            ("DNS", "DNS"),
            ("backups.example.com", "backups.example.com"),
            ("", ""),
        ] {
            assert_eq!(worded(kind), words);
        }
    }

    #[test]
    fn a_page_goes_on_after_its_cursor_or_from_the_group_of_one_that_is_gone() {
        let kinds = kinds(&[
            ("a.example.com", "zones"),
            ("b.example.com", "backups"),
            ("b.example.com", "plans"),
        ]);
        for (cursor, place) in [
            ("zones.a.example.com", Some(1)),
            ("plans.b.example.com", Some(3)),
            ("gone.b.example.com", Some(1)),
            ("gone.c.example.com", Some(3)),
            ("plans", None),
            ("", None),
        ] {
            assert_eq!(after(&kinds, cursor).ok(), place, "{cursor}");
        }
    }

    #[test]
    fn the_last_answer_stands_in_for_a_cluster_out_of_reach_and_not_for_one_that_refuses() {
        let (last, now) = (Last::default(), Instant::now());
        let gate = Gate::of(cluster::sample("view"));
        last.keep(gate.row(), &kinds(&[("example.com", "backups")]), now);
        let text = String::new;
        for (error, is_kept) in [
            (Error::Timeout { sent: true }, true),
            (
                Error::Unreachable {
                    sent: false,
                    text: text(),
                },
                true,
            ),
            (Error::Unauthorized { text: text() }, false),
            (Error::Certificate(CertificateFault::ClientRefused), false),
            (
                Error::Forbidden {
                    verb: "list",
                    resource: "customresourcedefinitions".to_owned(),
                    namespace: None,
                    text: text(),
                },
                false,
            ),
            (
                Error::Broken {
                    status: Some(500),
                    text: text(),
                },
                false,
            ),
        ] {
            let kept = last.instead_of(&gate.refusal(&error), gate.row(), now);
            assert_eq!(kept.is_some(), is_kept, "{error:?}");
        }
    }

    #[test]
    fn the_last_answer_serves_the_same_connection_and_rights_for_a_day() {
        let (last, start) = (Last::default(), Instant::now());
        let row = cluster::sample("view");
        let kinds = kinds(&[("example.com", "backups")]);
        assert_eq!(last.find(&row, start), None);

        last.keep(&row, &kinds, start);

        assert_eq!(last.find(&row, start + KEPT / 2), Some(Arc::clone(&kinds)));
        assert_eq!(last.find(&row, start + KEPT), None);
        assert_eq!(last.find(&cluster::sample("full"), start), None);
        let other = cluster::Model {
            id: "00000000000000000000000002".to_owned(),
            ..row.clone()
        };
        assert_eq!(last.find(&other, start), None);
        last.keep(&other, &kinds, start + KEPT);
        assert_eq!(last.locked().len(), 1);
    }
}
