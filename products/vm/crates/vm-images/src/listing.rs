use std::collections::{BTreeSet, HashMap};

use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::serde_json;
use keel::sdk::system::Texts;
use keel_vm_nodes::api::{NodeCard, NodeDirectory};

use crate::access::{StoredImages, copies_of};
use crate::api::{Arch, CopyState};
use crate::audience::{ACCOUNTS, ADMINS, EVERYONE};
use crate::catalog::titled;
use crate::functions::{ADD, DELETE, EDIT};
use crate::refresh::{REFRESH, RETRY};
use crate::{copy, image};

const LIST: &str = "vm.image.list";
const OPTIONS: &str = "vm.image.options";
const CLUSTERS: &str = "vm.node.cluster.options";
const TEXT: &str = "vm.image.text";
const UNIT: &str = "vm.image.unit";
const NOTE: &str = "vm.image.note";
const NO_NODE: &str = "vm.image.text.no_node";
const MAX_OPTIONS: u32 = 100;
const MIB_IN_GIB: i64 = 1024;
const WAITING: &str = "waiting";
const DELIVERING: &str = "delivering";
const READY: &str = "ready";
const FAILED: &str = "failed";
const DELETING: &str = "deleting";
const UNSUPPORTED: &str = "unsupported";
const FROM_CATALOG: &str = "catalog";
const FROM_LINK: &str = "link";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ImageRow {
    id: String,
    name: String,
    family: String,
    version: Option<String>,
    arch: String,
    login: String,
    firmware: String,
    min_disk: String,
    origin: Option<String>,
    audience: Option<String>,
    on_nodes: Option<String>,
    delivery: Option<String>,
    can_refresh: bool,
    can_retry: bool,
}

pub(crate) struct Words<'a> {
    texts: Arc<dyn Texts>,
    lang: &'a str,
}

impl<'a> Words<'a> {
    pub(crate) fn of<P: Send + Sync>(call: &'a Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.as_str(),
        })
    }

    fn say(&self, key: &str, params: &Value) -> String {
        self.texts
            .text(self.lang, key, params)
            .unwrap_or_else(|| key.to_owned())
    }

    pub(crate) fn size(&self, mib: i64) -> String {
        let (unit, number) = if mib % MIB_IN_GIB == 0 {
            ("gib", mib / MIB_IN_GIB)
        } else {
            ("mib", mib)
        };
        self.say(&format!("{UNIT}.{unit}"), &json!({ "number": number }))
    }

    pub(crate) fn no_node(&self) -> String {
        self.say(NO_NODE, &json!({}))
    }

    pub(crate) fn refreshed(&self, copies: u64) -> String {
        let name = if copies == 0 { "fresh" } else { "refreshed" };
        self.say(&format!("{TEXT}.{name}"), &json!({ "copies": copies }))
    }

    fn nodes(&self, ready: usize, total: usize) -> String {
        self.say(
            &format!("{TEXT}.nodes"),
            &json!({ "ready": ready, "total": total }),
        )
    }
}

struct Images {
    images: Arc<StoredImages>,
}

#[async_trait]
impl ListSource for Images {
    type Row = ImageRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<ImageRow>> {
        let admin = call.principal().level >= Level::Admin;
        let mut select = image::Entity::find();
        if !admin {
            let account = call.principal().account_id;
            select = select.filter(self.images.offered(call.db(), &account).await?);
        }
        let page = fetch_page(select, call, spec).await?;
        let total = page.total;
        let (mut copies, nodes) = if admin {
            (copies_of(call.db(), &page.data).await?, arches(call).await?)
        } else {
            (HashMap::new(), Vec::new())
        };
        let words = Words::of(call)?;
        let rows = page
            .data
            .into_iter()
            .map(|image| {
                let copies = copies.remove(&image.id).unwrap_or_default();
                let ready = copies
                    .iter()
                    .filter(|copy| copy.state == CopyState::Ready.as_str())
                    .map(|copy| copy.node_id.as_str())
                    .collect::<BTreeSet<_>>()
                    .len();
                let delivery = delivery(&image, &copies, &nodes);
                let is_kept = admin && image.state == image::ACTIVE;
                let suited = nodes.iter().filter(|arch| fits(arch, &image.arch)).count();
                let origin = match image.catalog {
                    Some(_) => FROM_CATALOG,
                    None => FROM_LINK,
                };
                ImageRow {
                    min_disk: words.size(image.min_disk_mib),
                    origin: admin.then(|| origin.to_owned()),
                    audience: admin.then_some(image.audience),
                    on_nodes: admin.then(|| words.nodes(ready, suited)),
                    delivery: admin.then(|| delivery.to_owned()),
                    can_refresh: is_kept && image.catalog.is_some(),
                    can_retry: copies
                        .iter()
                        .any(|copy| copy.has_failed() || copy.is_stuck()),
                    id: image.id,
                    name: image.name,
                    family: image.family,
                    version: image.version,
                    arch: image.arch,
                    login: image.login,
                    firmware: image.firmware,
                }
            })
            .collect();
        let notes = admin.then(|| words.say(NOTE, &json!({})));
        Ok(Page::new(rows, total).notes(notes))
    }
}

fn fits(node: &Option<String>, arch: &str) -> bool {
    node.as_deref().is_none_or(|told| told == arch)
}

pub(crate) fn lacking(nodes: &[Option<String>], arch: &str) -> bool {
    !nodes.iter().any(|node| fits(node, arch))
}

fn delivery(
    image: &image::Model,
    copies: &[copy::Model],
    nodes: &[Option<String>],
) -> &'static str {
    let undelivered = copies.iter().all(|copy| copy.is(CopyState::Dropping));
    if image.state == image::DELETING {
        DELETING
    } else if undelivered && lacking(nodes, &image.arch) {
        UNSUPPORTED
    } else if undelivered {
        WAITING
    } else if copies.iter().any(copy::Model::is_going) {
        DELIVERING
    } else if copies.iter().any(|copy| copy.is(CopyState::Ready)) {
        READY
    } else {
        FAILED
    }
}

pub(crate) async fn arches<P: Send + Sync>(call: &Call<P>) -> Result<Vec<Option<String>>> {
    let nodes = nodes(call).await?;
    Ok(nodes.into_iter().map(|node| node.arch).collect())
}

pub(crate) async fn nodes<P: Send + Sync>(call: &Call<P>) -> Result<Vec<NodeCard>> {
    let directory = call.require::<dyn NodeDirectory>()?;
    let mut nodes = Vec::new();
    let mut query = json!({ "limit": MAX_OPTIONS });
    loop {
        let answer = call.invoke(CLUSTERS, query.clone()).await?;
        let clusters: Choices = serde_json::from_value(answer)?;
        for cluster in &clusters.data {
            let id = cluster.value.parse().map_err(|_| {
                KeelError::internal("vm.image.error.row")
                    .param("id", cluster.value.as_str())
                    .param("member", "cluster")
            })?;
            nodes.extend(directory.nodes(call.db(), &id).await?);
        }
        match clusters.data.last() {
            Some(last) if clusters.more => query["cursor"] = json!(last.value),
            _ => return Ok(nodes),
        }
    }
}

pub(crate) fn list(images: Arc<StoredImages>) -> FunctionDef {
    function::<ListQuery, Page<ImageRow>>(LIST)
        .kind(Kind::List)
        .level(Level::User)
        .unowned()
        .ui(List::new("vm.image.list.title")
            .search(["name"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to_if("!empty(id)", EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("arch", ColumnType::Tag)
                    .filter_options([Arch::X86_64.as_str(), Arch::Aarch64.as_str()]),
            )
            .column(
                Column::new("delivery", ColumnType::Status)
                    .beside()
                    .map([
                        (WAITING, Tone::Neutral),
                        (DELIVERING, Tone::Info),
                        (READY, Tone::Success),
                        (FAILED, Tone::Danger),
                        (DELETING, Tone::Warning),
                        (UNSUPPORTED, Tone::Warning),
                    ])
                    .level(Level::Admin),
            )
            .column(Column::new("version", ColumnType::Text).sortable())
            .column(
                Column::new("origin", ColumnType::Status)
                    .map([(FROM_CATALOG, Tone::Info), (FROM_LINK, Tone::Neutral)])
                    .level(Level::Admin),
            )
            .column(
                Column::new("audience", ColumnType::Status)
                    .map([
                        (EVERYONE, Tone::Info),
                        (ACCOUNTS, Tone::Neutral),
                        (ADMINS, Tone::Neutral),
                    ])
                    .filter_options([EVERYONE, ACCOUNTS, ADMINS])
                    .level(Level::Admin),
            )
            .column(Column::new("minDisk", ColumnType::Text))
            .column(Column::new("onNodes", ColumnType::Text).level(Level::Admin))
            .action(Action::new("add", ActionRole::New).screen(ADD).icon("plus"))
            .action(Action::new("edit", ActionRole::Edit).screen(EDIT).default())
            .action(
                Action::new("refresh", ActionRole::Button)
                    .function(REFRESH)
                    .params([("id", "$id")])
                    .icon("rotate-cw")
                    .hidden_if("!canRefresh"),
            )
            .action(
                Action::new("retry", ActionRole::Group)
                    .function(RETRY)
                    .icon("play")
                    .hidden_if("!canRetry"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        from: None,
                    }),
            )
            .row_actions(["edit", "refresh", "retry", "delete"])
            .empty("vm.image.empty", Some("add"))
            .invalidate_on(["vm.image.*", "vm.node.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Images { images })
}

pub(crate) fn options(images: Arc<StoredImages>) -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .level(Level::User)
        .unowned()
        .handler(move |call: Call<OptionsQuery>| {
            let images = Arc::clone(&images);
            async move {
                let query = call.params();
                let limit = query.limit.clamp(1, MAX_OPTIONS);
                let mut select = image::Entity::find();
                select = if call.principal().level >= Level::Admin {
                    select.filter(image::Column::State.eq(image::ACTIVE))
                } else {
                    let account = call.principal().account_id;
                    select.filter(images.offered(call.db(), &account).await?)
                };
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select = select.filter(Expr::col(image::Column::Name).ilike(pattern.as_str()));
                }
                if !query.values.is_empty() {
                    select = select.filter(image::Column::Id.is_in(query.values.iter()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(image::Column::Id.gt(cursor.as_str()));
                }
                let mut rows = select
                    .order_by_asc(image::Column::Id)
                    .limit(u64::from(limit) + 1)
                    .all(call.db())
                    .await?;
                let more = rows.len() > limit as usize;
                rows.truncate(limit as usize);
                Ok(Choices {
                    data: rows
                        .into_iter()
                        .map(|row| {
                            let label = titled(&row.name, &row.arch);
                            Choice::new(row.id, label)
                        })
                        .collect(),
                    more,
                    total: None,
                })
            }
        })
}
