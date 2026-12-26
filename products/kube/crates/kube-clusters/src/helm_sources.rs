use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::futures::future::join_all;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::catalog::{self, Entry};
use keel_kube_client::{
    Cell, Client, Error, FluxSource, FluxSources, Namespace, ObjectKind, Scope,
};

use crate::api::Stored;
use crate::flux_page::{CLOSED, refused};
use crate::helm::{FoundSources, HelmSource, HelmSources};
use crate::object_place::{Gate, Refusal};
use crate::served::ServedKinds;
use crate::snapshots::{Key, Line, Missed, Sheet, Sheets};
use crate::workload_page::within;

const SECTION: &str = "kube.chart.flux";
const KINDS: [&str; 2] = ["helm_repository", "oci_repository"];
const MOST: usize = 5000;

type Step = (&'static Entry, Scope);

pub(crate) struct Sources {
    stored: Arc<Stored>,
    sheets: Arc<Sheets>,
}

impl Sources {
    pub(crate) fn new(stored: Arc<Stored>, sheets: Arc<Sheets>) -> Self {
        Self { stored, sheets }
    }
}

#[async_trait]
impl HelmSources for Sources {
    async fn used_by_flux(&self, db: &Db, gate: &Gate) -> Result<Result<FoundSources, Refusal>> {
        let mut steps: Vec<Step> = Vec::new();
        for entry in KINDS.iter().filter_map(|id| catalog::by_id(id)) {
            match gate.list(entry, &BTreeSet::new()) {
                Ok(scope) => steps.push((entry, scope)),
                Err(refusal) => return Ok(Err(refusal)),
            }
        }
        let reads = steps.iter().map(|(entry, scope)| (entry.id, scope));
        let key = Key::new(gate.row(), SECTION, reads);
        let loaded = match self.sheets.fresh(&key) {
            Some(sheet) => Ok(sheet),
            None => {
                let opening = self.stored.opening(db, gate.row().clone()).await?;
                let gate = gate.clone();
                let load = move |until: Instant| async move {
                    let client = opening.client().await?;
                    gathered(&client, &gate, &steps, until).await
                };
                self.sheets.read(key, load).await
            }
        };
        Ok(loaded.map(|sheet| FoundSources {
            sources: sheet.lines.iter().filter_map(told).collect(),
            is_cut: sheet.cut,
        }))
    }
}

async fn gathered(
    client: &Client,
    gate: &Gate,
    steps: &[Step],
    until: Instant,
) -> Result<Sheet, Refusal> {
    let served = ServedKinds::default();
    let parts: Vec<_> = steps
        .iter()
        .map(|(entry, scope)| part(client, gate, entry, scope, &served, until))
        .collect();
    let (mut lines, mut missed) = (Vec::new(), Vec::new());
    let (mut is_read, mut is_cut) = (false, false);
    for ((entry, _), read) in steps.iter().zip(join_all(parts).await) {
        match read {
            Ok(found) => {
                is_read = true;
                is_cut |= found.cut;
                if !found.closed.is_empty() {
                    missed.push(Missed {
                        kind: entry.kind,
                        refusal: Refusal::Silent(CLOSED.to_owned()),
                    });
                }
                lines.extend(found.sources.into_iter().map(|source| kept(entry, source)));
            }
            Err(Refusal::Absent) => {}
            Err(refusal) => missed.push(Missed {
                kind: entry.kind,
                refusal,
            }),
        }
    }
    if is_cut {
        let cluster = gate.row().id.as_str();
        tracing::warn!(
            cluster,
            most = MOST,
            "a cluster has more Helm sources of Flux than are read"
        );
    }
    if lines.is_empty()
        && let Some(first) = missed.first()
    {
        return Err(first.refusal.clone());
    }
    if !is_read {
        return Err(Refusal::Absent);
    }
    Ok(Sheet::new(lines, is_cut, missed))
}

async fn part(
    client: &Client,
    gate: &Gate,
    entry: &'static Entry,
    wanted: &Scope,
    served: &ServedKinds,
    until: Instant,
) -> Result<FluxSources, Refusal> {
    let scope = gate.way(entry, wanted)?;
    match within(until, sources(client, entry, &scope, wanted)).await {
        Ok(found) => Ok(found),
        Err(error) => Err(refused(client, gate, entry, served, until, &error).await),
    }
}

async fn sources(
    client: &Client,
    entry: &'static Entry,
    scope: &Scope,
    wanted: &Scope,
) -> Result<FluxSources, Error> {
    let mut read = Err(Error::NotFound {
        text: entry.kind.to_owned(),
    });
    for &version in entry.versions {
        let kind = ObjectKind::new(
            entry.group,
            version,
            entry.plural,
            entry.kind,
            entry.namespaced,
        );
        read = client.flux_sources(&kind, scope, wanted, MOST).await;
        if !matches!(read, Err(Error::NotFound { .. })) {
            break;
        }
    }
    read
}

fn kept(kind: &'static Entry, source: FluxSource) -> Line {
    Line {
        pause_unread: false,
        kind,
        uid: String::new(),
        name: source.name,
        object: None,
        namespace: source.namespace,
        created_at: None,
        cells: vec![Some(Cell::Text(source.address))],
    }
}

fn told(line: &Line) -> Option<HelmSource> {
    let Cell::Text(address) = line.cell(0)? else {
        return None;
    };
    let namespace = line.namespace.as_ref().map_or("", Namespace::as_str);
    Some(HelmSource {
        object: line.kind.kind,
        name: line.name.clone(),
        namespace: namespace.to_owned(),
        address: address.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kinds_read_for_charts_are_in_the_catalogue() {
        for id in KINDS {
            assert!(
                catalog::by_id(id).is_some_and(|entry| entry.namespaced),
                "{id}"
            );
        }
    }
}
