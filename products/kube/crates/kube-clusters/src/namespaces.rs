use std::collections::BTreeSet;

use keel::prelude::*;
use keel_kube_client::{Namespace, Scope};

use crate::object_list::{READ, Reader, Reads};
use crate::object_place::Gate;

pub(crate) const OPTIONS: &str = "kube.namespace.options";
const MAX_OPTIONS: u32 = 100;
const READS: Reads = Reads {
    section: OPTIONS,
    kinds: &["namespace"],
    columns: &[],
    own: None,
};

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
    let Some((_, gate)) = Gate::chosen(call.db(), &query.scope).await? else {
        return Ok(choices([], false));
    };
    if !query.values.is_empty() {
        let known = query
            .values
            .iter()
            .filter_map(|value| Namespace::parse(value).ok());
        return Ok(choices(known, false));
    }
    let names = match gate.readable()? {
        Scope::Named(names) => names,
        reading @ (Scope::All | Scope::Except(_)) => reader
            .sheet(call.db(), &gate, READS, &BTreeSet::new())
            .await??
            .sheet
            .lines
            .iter()
            .filter_map(|line| Namespace::parse(&line.name).ok())
            .filter(|name| reading.covers(name))
            .collect(),
    };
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
    Ok(choices(found, more))
}

fn choices(names: impl IntoIterator<Item = Namespace>, more: bool) -> Choices {
    Choices {
        data: names
            .into_iter()
            .map(|name| Choice::new(name.as_str(), name.as_str()))
            .collect(),
        more,
    }
}
