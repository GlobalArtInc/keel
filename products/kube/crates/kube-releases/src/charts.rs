use std::collections::BTreeMap;

use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel_kube_client::{Client, Error, Name, Namespace, ReleaseChart, ReleaseEntry};

use crate::release;

const PER_POLL: usize = 20;
const AT_ONCE: usize = 4;
const RETRY: TimeDelta = TimeDelta::minutes(10);

pub(crate) type Key = (String, String);
pub(crate) type Latest<'a> = BTreeMap<(&'a str, &'a str), &'a ReleaseEntry>;
pub(crate) type Misses = BTreeMap<Key, Missed>;

#[derive(Clone)]
pub(crate) struct Missed {
    revision: i32,
    created_at: Option<DateTime<Utc>>,
    at: DateTime<Utc>,
}

pub(crate) struct Known {
    pub rows: BTreeMap<Key, release::Model>,
    pub missed: Misses,
    pub now: DateTime<Utc>,
}

#[derive(Default)]
pub(crate) struct Charts {
    pub read: BTreeMap<Key, ReleaseChart>,
    pub missed: Misses,
}

pub(crate) struct Wanted {
    key: Key,
    namespace: Namespace,
    secret: Name,
    miss: Missed,
}

impl Missed {
    fn is_of(&self, entry: &ReleaseEntry) -> bool {
        self.revision == entry.revision && self.created_at == entry.created_at
    }
}

pub(crate) fn is_of(row: &release::Model, entry: &ReleaseEntry) -> bool {
    row.revision == entry.revision && row.changed_at == entry.created_at
}

impl Known {
    pub(crate) fn wanted(&self, latest: &Latest<'_>) -> (Vec<Wanted>, Misses) {
        let mut missed = Misses::new();
        let mut wanted: Vec<(Option<DateTime<Utc>>, Wanted)> = Vec::new();
        for ((namespace, name), entry) in latest {
            let key = ((*namespace).to_owned(), (*name).to_owned());
            let is_read = self
                .rows
                .get(&key)
                .is_some_and(|row| is_of(row, entry) && !row.chart.is_empty());
            if is_read {
                continue;
            }
            let former = self.missed.get(&key).filter(|miss| miss.is_of(entry));
            if let Some(former) = former {
                missed.insert(key.clone(), former.clone());
                if self.now - former.at < RETRY {
                    continue;
                }
            }
            let (Ok(namespace), Ok(secret)) =
                (Namespace::parse(namespace), Name::parse(&entry.secret))
            else {
                continue;
            };
            let miss = Missed {
                revision: entry.revision,
                created_at: entry.created_at,
                at: self.now,
            };
            let wish = Wanted {
                key,
                namespace,
                secret,
                miss,
            };
            wanted.push((former.map(|former| former.at), wish));
        }
        wanted.sort_by_key(|(tried, _)| *tried);
        wanted.truncate(PER_POLL);
        (wanted.into_iter().map(|(_, wish)| wish).collect(), missed)
    }
}

pub(crate) async fn read(
    client: &Client,
    cluster: &str,
    wanted: Vec<Wanted>,
    missed: Misses,
    until: Instant,
) -> Charts {
    let asked: Vec<_> = wanted
        .into_iter()
        .map(|wish| asked(client, wish, until))
        .collect();
    let outcomes: Vec<_> = stream::iter(asked)
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    let mut charts = Charts {
        read: BTreeMap::new(),
        missed,
    };
    let mut unread = Vec::new();
    for (wish, outcome) in outcomes {
        match outcome {
            None => {}
            Some(Ok(chart)) => {
                charts.missed.remove(&wish.key);
                charts.read.insert(wish.key, chart);
            }
            Some(Err(error)) => {
                charts.missed.insert(wish.key, wish.miss);
                unread.push(error);
            }
        }
    }
    if let Some(error) = unread.first() {
        let releases = unread.len();
        tracing::warn!(cluster, releases, error = %error, "the charts of some releases were not read");
    }
    charts
}

async fn asked(
    client: &Client,
    wish: Wanted,
    until: Instant,
) -> (Wanted, Option<Result<ReleaseChart, Error>>) {
    if Instant::now() >= until {
        return (wish, None);
    }
    let read = timeout_at(until, client.release_chart(&wish.namespace, &wish.secret))
        .await
        .unwrap_or(Err(Error::Timeout { sent: true }));
    (wish, Some(read))
}
