use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::prelude::Json;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel_kube_charts::index::newer;
use keel_kube_clusters::api::{ChartUse, ChartVerdict, Charts, Newest};

use crate::entity::{chart, repository};

pub(crate) struct Offer {
    pub chart_id: String,
    pub repository: String,
    pub chart: String,
    pub versions: Vec<String>,
}

pub(crate) struct Judged<'a> {
    pub offers: Vec<&'a Offer>,
    pub is_known: bool,
    pub newest: Newest,
}

impl Offer {
    fn holds(&self, version: &str) -> bool {
        self.versions.iter().any(|kept| bare(kept) == bare(version))
    }

    fn newest_over(&self, installed: &str) -> Newest {
        self.versions
            .iter()
            .find(|version| newer(version, installed))
            .map_or(Newest::Installed, |version| Newest::Newer(version.clone()))
    }
}

pub(crate) fn bare(version: &str) -> &str {
    version.strip_prefix('v').unwrap_or(version)
}

pub(crate) fn judged<'a>(offers: &'a [Offer], chart: &str, version: &str) -> Judged<'a> {
    let named: Vec<&Offer> = offers.iter().filter(|offer| offer.chart == chart).collect();
    let holding: Vec<&Offer> = named
        .iter()
        .copied()
        .filter(|offer| offer.holds(version))
        .collect();
    let Some((first, others)) = holding.split_first() else {
        return Judged {
            offers: named,
            is_known: false,
            newest: Newest::Unknown,
        };
    };
    let newest = first.newest_over(version);
    let is_agreed = others
        .iter()
        .all(|other| other.newest_over(version) == newest);
    Judged {
        newest: if is_agreed { newest } else { Newest::Unknown },
        is_known: true,
        offers: holding,
    }
}

pub(crate) async fn offers(db: &Db, names: BTreeSet<&str>) -> Result<Vec<Offer>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let repositories: BTreeMap<String, String> = repository::Entity::find()
        .select_only()
        .column(repository::Column::Id)
        .column(repository::Column::Name)
        .into_tuple::<(String, String)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let rows = chart::Entity::find()
        .select_only()
        .column(chart::Column::Id)
        .column(chart::Column::RepositoryId)
        .column(chart::Column::Name)
        .column(chart::Column::Versions)
        .filter(chart::Column::Name.is_in(names))
        .into_tuple::<(String, String, String, Json)>()
        .all(db)
        .await?;
    let mut offers: Vec<Offer> = rows
        .into_iter()
        .filter_map(|(chart_id, repository_id, chart, versions)| {
            Some(Offer {
                chart_id,
                repository: repositories.get(&repository_id)?.clone(),
                chart,
                versions: versions
                    .as_array()?
                    .iter()
                    .filter_map(|kept| kept["version"].as_str())
                    .map(str::to_owned)
                    .collect(),
            })
        })
        .collect();
    offers.sort_by(|left, right| left.repository.cmp(&right.repository));
    Ok(offers)
}

pub(crate) struct Verdicts;

#[async_trait]
impl Charts for Verdicts {
    async fn verdicts(&self, db: &Db, used: &[ChartUse]) -> Result<Vec<ChartVerdict>> {
        let offers = offers(db, used.iter().map(|used| used.chart.as_str()).collect()).await?;
        Ok(used
            .iter()
            .map(|used| {
                let judged = judged(&offers, &used.chart, &used.version);
                ChartVerdict {
                    chart_id: judged
                        .offers
                        .first()
                        .filter(|_| judged.is_known)
                        .map(|offer| offer.chart_id.clone()),
                    newest: judged.newest,
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(repository: &str, chart: &str, versions: &[&str]) -> Offer {
        Offer {
            chart_id: format!("{repository}/{chart}"),
            repository: repository.to_owned(),
            chart: chart.to_owned(),
            versions: versions
                .iter()
                .map(|version| (*version).to_owned())
                .collect(),
        }
    }

    #[test]
    fn a_newer_version_is_named_only_by_repositories_that_hold_the_installed_one_and_agree() {
        let offers = [
            offer("a", "agreed", &["2.0.0", "1.0.0"]),
            offer("b", "agreed", &["2.0.0", "1.0.0"]),
            offer("a", "differs", &["2.0.0", "1.0.0"]),
            offer("b", "differs", &["3.0.0", "1.0.0"]),
            offer("a", "namesake", &["2.0.0", "1.0.0"]),
            offer("b", "namesake", &["9.0.0"]),
            offer("a", "marked", &["v1.1.0", "v1.0.0"]),
            offer("a", "preview", &["2.0.0-rc.2", "2.0.0-rc.1", "1.0.0"]),
        ];
        let newer = |version: &str| Newest::Newer(version.to_owned());
        for (chart, version, newest, places) in [
            ("agreed", "1.0.0", newer("2.0.0"), vec!["a", "b"]),
            ("agreed", "2.0.0", Newest::Installed, vec!["a", "b"]),
            ("agreed", "1.5.0", Newest::Unknown, vec!["a", "b"]),
            ("differs", "1.0.0", Newest::Unknown, vec!["a", "b"]),
            ("namesake", "1.0.0", newer("2.0.0"), vec!["a"]),
            ("marked", "1.0.0", newer("v1.1.0"), vec!["a"]),
            ("preview", "1.0.0", Newest::Installed, vec!["a"]),
            ("preview", "2.0.0-rc.1", newer("2.0.0-rc.2"), vec!["a"]),
            ("absent", "1.0.0", Newest::Unknown, vec![]),
        ] {
            let judged = judged(&offers, chart, version);
            assert_eq!(judged.newest, newest, "{chart} {version}");
            let found: Vec<&str> = judged
                .offers
                .iter()
                .map(|offer| offer.repository.as_str())
                .collect();
            assert_eq!(found, places, "{chart} {version}");
            let is_known = !matches!((chart, version), ("agreed", "1.5.0") | ("absent", _));
            assert_eq!(judged.is_known, is_known, "{chart} {version}");
        }
    }
}
