use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::tokio::time::Instant;
use keel_kube_client::catalog::{self, Entry, KINDS};
use keel_kube_client::{Client, Discovery, Found};

use crate::kinds::SECTIONS;
use crate::workload_page::within;
use crate::{cluster, probe, snapshot};

const EVERY: TimeDelta = TimeDelta::minutes(10);
const LIMIT: Duration = Duration::from_secs(10);
const ROOT: &str = "kube/resources";
const POD: &str = "pod";

type Kinds = BTreeSet<&'static str>;

struct Turn {
    print: [u8; 32],
    at: DateTime<Utc>,
}

#[derive(Default)]
pub(crate) struct Turns(Mutex<BTreeMap<String, Turn>>);

impl Turns {
    pub(crate) fn is_due(&self, row: &cluster::Model, now: DateTime<Utc>) -> bool {
        self.held().get(&row.id).is_none_or(|last| {
            last.print != snapshot::print(row)
                || !(TimeDelta::zero()..EVERY).contains(&(now - last.at))
        })
    }

    pub(crate) fn took(&self, row: &cluster::Model, now: DateTime<Utc>) {
        let turn = Turn {
            print: snapshot::print(row),
            at: now,
        };
        self.held().insert(row.id.clone(), turn);
    }

    pub(crate) fn keep(&self, clusters: &[String]) {
        self.held().retain(|id, _| clusters.contains(id));
    }

    fn held(&self) -> MutexGuard<'_, BTreeMap<String, Turn>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) async fn ask(client: &Client, cluster: &str, until: Instant) -> Option<Kinds> {
    let until = until.min(Instant::now() + LIMIT);
    match within(until, client.whole_discovery()).await {
        Ok(Discovery::Known(answer)) => {
            let kinds = known(&answer);
            if kinds.is_none() {
                tracing::warn!(
                    cluster,
                    "a cluster named its kinds without the pods; the former kinds stay"
                );
            }
            kinds
        }
        Ok(Discovery::Unknown) => {
            tracing::debug!(cluster, "a cluster does not name its kinds in one answer");
            None
        }
        Err(error) => {
            tracing::warn!(
                cluster,
                reason = probe::reason(&error),
                "the kinds of a cluster were not read; the former kinds stay"
            );
            None
        }
    }
}

fn known(answer: &Found) -> Option<Kinds> {
    let is_served = |entry: &Entry| {
        answer
            .resources
            .iter()
            .any(|served| served.group == entry.group && served.plural == entry.plural)
    };
    let is_silent = |entry: &Entry| answer.silent.iter().any(|group| group == entry.group);
    catalog::by_id(POD).is_some_and(is_served).then(|| {
        KINDS
            .iter()
            .filter(|entry| is_served(entry) || is_silent(entry))
            .map(|entry| entry.id)
            .collect()
    })
}

pub(crate) fn paths(kinds: Option<&Value>) -> Vec<&'static str> {
    let sections = SECTIONS.iter().map(|section| (section.path, section.kinds));
    hidden(sections, kinds)
}

fn hidden(
    sections: impl Iterator<Item = (&'static str, &'static [&'static str])>,
    kinds: Option<&Value>,
) -> Vec<&'static str> {
    let Some(kinds) = kinds.and_then(stored) else {
        return Vec::new();
    };
    let mut branches: BTreeMap<&str, Vec<(&str, bool)>> = BTreeMap::new();
    for (path, reads) in sections {
        let branch = path.rsplit_once('/').map_or(ROOT, |(branch, _)| branch);
        let is_there = reads.iter().any(|kind| kinds.contains(kind));
        branches.entry(branch).or_default().push((path, is_there));
    }
    branches
        .into_iter()
        .flat_map(|(branch, entries)| {
            if branch != ROOT && entries.iter().all(|(_, is_there)| !is_there) {
                return vec![branch];
            }
            entries
                .into_iter()
                .filter(|(_, is_there)| !is_there)
                .map(|(path, _)| path)
                .collect()
        })
        .collect()
}

pub(crate) fn may_have(kinds: Option<&Value>, id: &str) -> bool {
    kinds
        .and_then(stored)
        .is_none_or(|kinds| kinds.contains(id))
}

fn stored(kinds: &Value) -> Option<BTreeSet<&str>> {
    kinds.as_array()?.iter().map(Value::as_str).collect()
}

#[cfg(test)]
mod tests {
    use keel_kube_client::Served;

    use super::*;

    const SOURCES: &[&str] = &["git_repository", "helm_repository", "bucket"];
    const MENU: [(&str, &[&str]); 6] = [
        ("kube/resources/nodes", &["node"]),
        ("kube/resources/workloads/pods", &["pod"]),
        ("kube/resources/network/ingresses", &["ingress"]),
        ("kube/resources/network/services", &["service"]),
        ("kube/resources/flux/kustomizations", &["kustomization"]),
        ("kube/resources/flux/sources", SOURCES),
    ];

    fn gone(kinds: &Value) -> Vec<&'static str> {
        hidden(MENU.into_iter(), Some(kinds))
    }

    fn answer(served: &[(&str, &str)], silent: &[&str]) -> Found {
        Found {
            resources: served
                .iter()
                .map(|(group, plural)| Served {
                    group: (*group).to_owned(),
                    plural: (*plural).to_owned(),
                    kind: String::new(),
                    versions: Vec::new(),
                    namespaced: true,
                })
                .collect(),
            silent: silent.iter().map(|group| (*group).to_owned()).collect(),
        }
    }

    #[test]
    fn an_entry_without_a_kind_is_hidden_and_a_branch_without_entries_as_a_whole() {
        let built_in = json!(["ingress", "node", "pod", "service"]);
        assert_eq!(gone(&built_in), ["kube/resources/flux"]);
        assert_eq!(
            gone(&json!(["git_repository", "node", "pod", "service"])),
            [
                "kube/resources/flux/kustomizations",
                "kube/resources/network/ingresses",
            ]
        );
        assert_eq!(
            gone(&json!(["pod"])),
            [
                "kube/resources/nodes",
                "kube/resources/flux",
                "kube/resources/network",
            ]
        );
    }

    #[test]
    fn autoscaling_stays_without_its_add_ons_and_flux_goes_with_its_overview() {
        let is_an_add_on = |entry: &&Entry| {
            ["keda.sh", "autoscaling.k8s.io"].contains(&entry.group)
                || entry.group.ends_with(".toolkit.fluxcd.io")
        };
        let served = KINDS.iter().filter(|entry| !is_an_add_on(entry));
        let kinds = json!(served.map(|entry| entry.id).collect::<Vec<_>>());
        assert_eq!(
            paths(Some(&kinds)),
            [
                "kube/resources/autoscaling/scaled-objects",
                "kube/resources/autoscaling/scaled-jobs",
                "kube/resources/autoscaling/trigger-authentications",
                "kube/resources/config/vertical-autoscalers",
                "kube/resources/flux",
            ]
        );
    }

    #[test]
    fn nothing_is_hidden_while_the_kinds_are_not_known() {
        assert!(hidden(MENU.into_iter(), None).is_empty());
        for crooked in [json!({ "pod": true }), json!(["pod", 7]), Value::Null] {
            assert!(gone(&crooked).is_empty(), "{crooked}");
        }
        assert!(paths(None).is_empty());
    }

    #[test]
    fn kinds_are_told_apart_by_the_group_and_a_silent_group_counts_as_there() {
        let source = "source.toolkit.fluxcd.io";
        let served = [
            ("", "pods"),
            ("example.com", "gateways"),
            (source, "buckets"),
        ];
        assert_eq!(
            known(&answer(&served, &["policy", "metrics.k8s.io"])),
            Some(BTreeSet::from(["bucket", "disruption_budget", "pod"]))
        );
    }

    #[test]
    fn an_answer_without_the_pods_says_nothing() {
        let served = [("apps", "deployments"), ("metrics.k8s.io", "pods")];
        assert_eq!(known(&answer(&served, &[""])), None);
    }

    #[test]
    fn a_cluster_is_asked_once_in_ten_minutes_and_at_once_after_a_change() {
        let turns = Turns::default();
        let row = cluster::sample("view");
        let now = row.created_at;
        assert!(turns.is_due(&row, now));
        turns.took(&row, now);
        assert!(!turns.is_due(&row, now + TimeDelta::minutes(9)));
        assert!(turns.is_due(&row, now + EVERY));
        assert!(turns.is_due(&row, now - TimeDelta::minutes(1)));
        let moved = cluster::Model {
            server: "https://10.0.0.8:6443".to_owned(),
            ..row.clone()
        };
        assert!(turns.is_due(&moved, now));
        turns.keep(&[]);
        assert!(turns.is_due(&row, now));
    }
}
