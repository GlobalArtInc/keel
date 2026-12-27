use serde::Deserialize;

use super::reader::{Added, ChartDraft, ReleaseDraft};
use super::{Error, Index, version};

pub const CONFIG_KIND: &str = "application/vnd.cncf.helm.config.v1+json";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Facts {
    pub name: String,
    pub app_version: Option<String>,
    pub deprecated: Option<bool>,
    pub description: Option<String>,
    pub home: Option<String>,
    pub kube_version: Option<String>,
}

pub fn newest(tags: &[String]) -> Option<&str> {
    tags.iter()
        .filter_map(|tag| {
            let text = version_of(tag);
            let version = version::parse(&text)?;
            Some((version::rank(version, text), tag.as_str()))
        })
        .max()
        .map(|(_, tag)| tag)
}

pub fn of_tags(tags: &[String], config: &[u8]) -> Result<Index, Error> {
    let facts: Facts = serde_json::from_slice(config).map_err(|_| Error::NotAChart)?;
    let newest = newest(tags).ok_or(Error::NotAChart)?;
    let mut chart = ChartDraft::named(&facts.name).ok_or(Error::NotAChart)?;
    let mut index = Index::default();
    for tag in tags {
        let release = ReleaseDraft::of(&version_of(tag), (tag == newest).then_some(&facts));
        if matches!(chart.add(release), Added::OverLimit) {
            index.over_limit.versions += 1;
        }
    }
    index.charts.extend(chart.finish());
    Ok(index)
}

fn version_of(tag: &str) -> String {
    tag.replace('_', "+")
}
