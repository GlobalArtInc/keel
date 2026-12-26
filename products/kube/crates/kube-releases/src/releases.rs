use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel_kube_clusters::api::{CLUSTER_PARAM, inside, scoped_cluster, snapshots};

use crate::{poll, release};

const READ: &str = "kube.release.read";
const NAMESPACE: &str = "namespace";
const MAX_OPTIONS: u32 = 100;
pub(crate) const STATUSES: [(&str, Tone); 9] = [
    ("deployed", Tone::Success),
    ("failed", Tone::Danger),
    ("pending-install", Tone::Warning),
    ("pending-upgrade", Tone::Warning),
    ("pending-rollback", Tone::Warning),
    ("uninstalling", Tone::Warning),
    ("uninstalled", Tone::Neutral),
    ("superseded", Tone::Neutral),
    ("unknown", Tone::Neutral),
];

struct Releases;

pub(crate) async fn readable(db: &Db) -> Result<Condition> {
    let mut readable = Condition::all();
    for (cluster, snapshot) in snapshots(db).await? {
        let elsewhere = release::Column::ClusterId.ne(cluster);
        readable = match snapshot.reading() {
            None => readable.add(elsewhere),
            Some(scope) => match inside(&scope, release::Column::Namespace) {
                None => readable,
                Some(inside) => readable.add(Condition::any().add(elsewhere).add(inside)),
            },
        };
    }
    Ok(readable)
}

#[async_trait]
impl ListSource for Releases {
    type Row = release::Model;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<release::Model>> {
        let mut select = release::Entity::find().filter(readable(call.db()).await?);
        if let Some(cluster) = scoped_cluster(&call.params().scope) {
            select = select.filter(release::Column::ClusterId.eq(cluster));
        }
        let page = fetch_page(select, call, spec).await?;
        Ok(page.notes(poll::notes(call).await?))
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<release::Model>>("kube.release.list")
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("kube.release.list.title")
            .scope([CLUSTER_PARAM])
            .search(["name", "chart", "namespace"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(
                Column::new("status", ColumnType::Status)
                    .sortable()
                    .filter_options(STATUSES.map(|(status, _)| status))
                    .map(STATUSES)
                    .beside(),
            )
            .column(
                Column::new("clusterId", ColumnType::Text).filter_remote("kube.cluster.options"),
            )
            .column(
                Column::new(NAMESPACE, ColumnType::Text)
                    .sortable()
                    .filter_remote("kube.release.namespaces"),
            )
            .column(Column::new("chart", ColumnType::Text).sortable())
            .column(Column::new("chartVersion", ColumnType::Text))
            .column(Column::new("revision", ColumnType::Number).sortable())
            .column(Column::new("changedAt", ColumnType::Datetime).sortable())
            .empty("kube.release.empty", None)
            .invalidate_on(["kube.release.*", "kube.cluster.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Releases)
}

pub(crate) fn namespaces() -> FunctionDef {
    function::<OptionsQuery, Choices>("kube.release.namespaces")
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = release::Entity::find()
                .select_only()
                .column(release::Column::Namespace)
                .filter(readable(call.db()).await?)
                .distinct();
            if let Some(cluster) = scoped_cluster(&query.scope) {
                select = select.filter(release::Column::ClusterId.eq(cluster));
            }
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select = select
                        .filter(Expr::col(release::Column::Namespace).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(release::Column::Namespace.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select.filter(
                    release::Column::Namespace.is_in(query.values.iter().map(String::as_str)),
                );
                MAX_OPTIONS
            };
            let mut names: Vec<String> = select
                .order_by_asc(release::Column::Namespace)
                .limit(u64::from(limit) + 1)
                .into_tuple()
                .all(call.db())
                .await?;
            let more = names.len() > limit as usize;
            names.truncate(limit as usize);
            Ok(Choices {
                data: names
                    .into_iter()
                    .map(|name| Choice::new(name.clone(), name))
                    .collect(),
                more,
            })
        })
}
