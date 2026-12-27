use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel::sdk::tokio::time::timeout;
use keel_kube_client::{Namespace, Scope};

use crate::connect::MANAGE;
use crate::kinds::SECTIONS;
use crate::object_list::{Picked, READ, Reader, Reads};
use crate::object_place::Gate;
use crate::pod_list;
use crate::poll::is_system;
use crate::snapshots::Sheet;

pub(crate) const OPTIONS: &str = "kube.namespace.options";
const MAX_OPTIONS: u32 = 1000;
const ALL: &str = "all";
const PODS: &str = "kube.namespace.hint.pods";
const PODS_ONE: &str = "kube.namespace.hint.pods_one";
const SYSTEM: &str = "kube.namespace.tag.system";
const WAIT: Duration = Duration::from_secs(2);
const READS: Reads = Reads {
    section: OPTIONS,
    kinds: &["namespace"],
    columns: &[],
    own: None,
};

struct Pods {
    counts: BTreeMap<Namespace, usize>,
    closed: BTreeSet<Namespace>,
    reading: Scope,
}

impl Pods {
    async fn read(db: &Db, gate: &Gate, reader: &Reader) -> Result<Option<Self>> {
        let Ok(reading) = gate.readable() else {
            return Ok(None);
        };
        let Some(section) = SECTIONS
            .iter()
            .find(|section| section.function == pod_list::LIST)
        else {
            return Ok(None);
        };
        let everywhere = Picked::default();
        let read = reader.sheet(db, gate, section.reads(), &everywhere);
        let cluster = gate.row().id.as_str();
        Ok(match timeout(WAIT, read).await {
            Ok(read) => match read? {
                Ok(found) => Self::of(&found.sheet, reading),
                Err(refusal) => {
                    let reason = refusal.reason();
                    tracing::debug!(
                        cluster,
                        reason,
                        "the pods of the namespaces were not counted"
                    );
                    None
                }
            },
            Err(_) => {
                tracing::debug!(cluster, "the pods of the namespaces are still being read");
                None
            }
        })
    }

    fn of(sheet: &Sheet, reading: Scope) -> Option<Self> {
        if sheet.cut || !sheet.missed.is_empty() {
            return None;
        }
        let mut counts = BTreeMap::new();
        for pod in &sheet.lines {
            *counts.entry(pod.namespace.clone()?).or_default() += 1;
        }
        Some(Self {
            counts,
            closed: sheet.closed.clone(),
            reading,
        })
    }

    fn within(&self, name: &Namespace) -> Option<usize> {
        let is_counted = self.reading.covers(name) && !self.closed.contains(name);
        is_counted.then(|| self.counts.get(name).copied().unwrap_or_default())
    }
}

pub(crate) fn options(reader: Reader) -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(move |call: Call<OptionsQuery>| {
            let reader = reader.clone();
            async move { offered(&call, &reader).await }
        })
}

async fn offered(call: &Call<OptionsQuery>, reader: &Reader) -> Result<Choices> {
    let query = call.params();
    let is_all = asks_for_all(call)?;
    let Some((_, gate)) = Gate::chosen(call.db(), &query.scope).await? else {
        return Ok(Choices::default());
    };
    if !query.values.is_empty() {
        let known = query
            .values
            .iter()
            .filter_map(|value| Namespace::parse(value).ok())
            .map(|name| Choice::new(name.as_str(), name.as_str()));
        return Ok(Choices {
            data: known.collect(),
            more: false,
            total: None,
        });
    }
    let offered = if is_all {
        gate.permitted()?
    } else {
        gate.readable()?
    };
    let names = match offered {
        Scope::Named(names) => names,
        Scope::All | Scope::Except(_) => {
            let read = if is_all {
                reader.whole(call.db(), &gate, READS).await
            } else {
                reader
                    .sheet(call.db(), &gate, READS, &Picked::default())
                    .await
            };
            read??
                .sheet
                .lines
                .iter()
                .filter_map(|line| Namespace::parse(&line.name).ok())
                .filter(|name| offered.covers(name))
                .collect()
        }
    };
    let total = names.len() as u64;
    let search = query.search.trim().to_lowercase();
    let after = query.cursor.as_deref().unwrap_or_default();
    let limit = query.limit.clamp(1, MAX_OPTIONS) as usize;
    let mut found: Vec<Namespace> = names
        .into_iter()
        .filter(|name| name.as_str() > after && name.as_str().contains(&search))
        .take(limit + 1)
        .collect();
    let more = found.len() > limit;
    found.truncate(limit);
    let pods = if found.is_empty() {
        None
    } else {
        Pods::read(call.db(), &gate, reader).await?
    };
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let choice = |name: &Namespace| {
        let mut choice = Choice::new(name.as_str(), name.as_str());
        if is_system(name.as_str()) {
            choice = choice.tag(SYSTEM);
        }
        match pods.as_ref().and_then(|pods| pods.within(name)) {
            Some(count) => choice.hint(hint(count, texts.as_ref(), lang)),
            None => choice,
        }
    };
    Ok(Choices {
        data: found.iter().map(choice).collect(),
        more,
        total: Some(total),
    })
}

fn asks_for_all(call: &Call<OptionsQuery>) -> Result<bool> {
    match call.params().scope.get(ALL) {
        None | Some(Value::Null | Value::Bool(false)) => Ok(false),
        Some(Value::Bool(true)) => {
            let catalogue = call.require::<dyn PermissionCatalogue>()?;
            if catalogue.holds(call.principal(), MANAGE) {
                Ok(true)
            } else {
                Err(KeelError::forbidden("keel.error.permission").param("permission", MANAGE))
            }
        }
        Some(_) => Err(KeelError::validation("keel.error.validation").field("scope.all")),
    }
}

fn hint(count: usize, texts: &dyn Texts, lang: &str) -> String {
    let key = if count == 1 { PODS_ONE } else { PODS };
    texts
        .text(lang, key, &json!({ "count": count }))
        .unwrap_or_else(|| key.to_owned())
}
