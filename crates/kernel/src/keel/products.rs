use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use futures::future::join_all;
use keel_sdk::prelude::*;
use keel_sdk::system::{TaskRunner, TaskSpec, Texts, call_with};
use keel_sdk::types::TaskLink;
use keel_types::ui::{Action as WireAction, ColumnLink, Confirm, ScreenUi};
use keel_types::{CallError, Expr};
use serde_json::Map;

use super::components::button;
use super::product_setup::{
    DISABLE_PREVIEW, ENABLE_PREVIEW, Fate, Words, begin, fate, installing, lacking, needed,
};
use super::restart::{CLASS as RESTART_CLASS, RESTART};
use crate::product_setup::{self, Attempts, Steps};
use crate::products::{self, Composed, EnabledSet, ProductsError};

pub(crate) const LIST: &str = "keel.product.list";
const ENABLE: &str = "keel.product.enable";
const DISABLE: &str = "keel.product.disable";
pub(crate) const TASK: &str = "task.get";
const STATE: &str = "state";
const STATE_TEXT: &str = "stateText";
const TASK_ID: &str = "taskId";
const FINISH: &str = "finish";

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct ProductPick {
    pub id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct ProductEnable {
    id: String,
    #[serde(default = "installs")]
    install: bool,
}

fn installs() -> bool {
    true
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProductDisable {
    id: String,
    #[serde(default)]
    switch_remote: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProductState {
    Enabled,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProductStanding {
    Enabled,
    Disabled,
    Installing,
    Failed,
    Unfinished,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProductRow {
    pub id: String,
    pub name: String,
    pub version: String,
    pub state: ProductStanding,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<Id>,
    pub enabled_at: Option<DateTime<Utc>>,
    pub enabled_by: Option<String>,
    pub modules: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct ProductChange {
    pub id: String,
    pub state: ProductState,
    pub changed: bool,
    pub restart: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs: Option<ProductNeeds>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct ProductNeeds {
    pub programs: Vec<String>,
    pub checked: bool,
}

impl ProductChange {
    pub(super) fn of(id: &str, state: ProductState) -> Self {
        Self {
            id: id.to_owned(),
            state,
            changed: false,
            restart: false,
            task: None,
            needs: None,
        }
    }
}

pub fn list() -> FunctionDef {
    function::<ListQuery, Page<ProductRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("keel.product.list.title")
            .column(Column::new("id", ColumnType::Text).primary())
            .column(Column::new("name", ColumnType::Text))
            .column(Column::new("version", ColumnType::Text))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([("enabled", Tone::Success), ("disabled", Tone::Neutral)]),
            )
            .column(Column::new("enabledAt", ColumnType::Datetime))
            .column(Column::new("enabledBy", ColumnType::Text))
            .column(Column::new("modules", ColumnType::Text))
            .action(
                Action::new("enable", ActionRole::Button)
                    .function(ENABLE)
                    .params([("id", "$id")])
                    .confirm(),
            )
            .action(
                Action::new("disable", ActionRole::Button)
                    .function(DISABLE)
                    .params([("id", "$id")])
                    .confirm(),
            )
            .row_actions(["enable", "disable"])
            .empty("keel.product.empty", None)
            .invalidate_on(["keel.product.*"]))
        .handler(|call: Call<ListQuery>| async move { listed(&call).await })
}

pub(crate) fn link_setups(ui: &mut ScreenUi, tasks: bool) {
    let is = |state: ProductStanding| Expr::Eq(STATE.to_owned(), json!(state));
    for column in ui.columns.iter_mut().filter(|column| column.key == STATE) {
        column.map.get_or_insert_with(BTreeMap::new).extend([
            ("installing".to_owned(), Tone::Info),
            ("failed".to_owned(), Tone::Danger),
            ("unfinished".to_owned(), Tone::Warning),
        ]);
        column.text_from = Some(STATE_TEXT.to_owned());
        if tasks {
            column.links = vec![ColumnLink {
                when: Expr::Truthy(TASK_ID.to_owned()),
                screen: Some(TASK.to_owned()),
                params: Map::from_iter([("id".to_owned(), json!(format!("${TASK_ID}")))]),
            }];
        }
    }
    let asks = |preview: &str| {
        Some(Confirm::Detailed(ConfirmDetails {
            from: Some(preview.to_owned()),
            ..ConfirmDetails::default()
        }))
    };
    for action in &mut ui.actions {
        match action.function.as_deref() {
            Some(ENABLE) => {
                action.confirm = asks(ENABLE_PREVIEW);
                action.hidden_if = Some(Expr::Or(vec![
                    is(ProductStanding::Enabled),
                    is(ProductStanding::Installing),
                    is(ProductStanding::Unfinished),
                ]));
            }
            Some(DISABLE) => {
                action.confirm = asks(DISABLE_PREVIEW);
                action.hidden_if = Some(Expr::Or(vec![
                    is(ProductStanding::Disabled),
                    is(ProductStanding::Failed),
                    is(ProductStanding::Installing),
                ]));
            }
            _ => {}
        }
    }
    ui.actions.push(WireAction {
        function: Some(ENABLE.to_owned()),
        params: Map::from_iter([("id".to_owned(), json!("$id"))]),
        confirm: asks(ENABLE_PREVIEW),
        hidden_if: Some(Expr::Ne(
            STATE.to_owned(),
            json!(ProductStanding::Unfinished),
        )),
        ..button(FINISH)
    });
    ui.row_actions.push(FINISH.to_owned());
}

struct Trouble {
    task: Id,
    reason: Option<CallError>,
}

async fn listed(call: &Call<ListQuery>) -> Result<Page<ProductRow>> {
    let composed = call.require::<Composed>()?;
    let enabled = products::enabled(call.db()).await.map_err(stored)?;
    let lang = call.principal().lang.as_str();
    let prepared = composed
        .manifests()
        .iter()
        .any(|known| known.setup.is_some());
    if !prepared {
        let rows: Vec<ProductRow> = composed
            .manifests()
            .iter()
            .map(|manifest| row(manifest, &enabled, lang))
            .collect();
        let total = rows.len() as u64;
        return Ok(Page::new(rows, total));
    }
    let attempts = product_setup::attempts(call.db()).await.map_err(stored)?;
    let texts = call.require::<dyn Texts>()?;
    let looked = composed.manifests().iter().copied().map(|manifest| {
        let words = Words {
            texts: texts.as_ref(),
            lang,
            manifest,
        };
        let row = row(manifest, &enabled, lang);
        let attempts = &attempts;
        async move { standing(call, attempts, &words, row).await }
    });
    let mut rows = Vec::new();
    let mut notice = None;
    for looked in join_all(looked).await {
        let (row, told) = looked?;
        rows.push(row);
        notice = notice.or(told);
    }
    let total = rows.len() as u64;
    let page = Page::new(rows, total);
    Ok(match notice {
        Some(notice) => page.notice(notice),
        None => page,
    })
}

async fn standing(
    call: &Call<ListQuery>,
    attempts: &Attempts,
    words: &Words<'_>,
    mut row: ProductRow,
) -> Result<(ProductRow, Option<Notice>)> {
    let Some(setup) = &words.manifest.setup else {
        return Ok((row, None));
    };
    let on = row.state == ProductStanding::Enabled;
    let trouble = match fate(call, attempts, words.manifest.id).await? {
        Fate::Live(task) => {
            row.state = ProductStanding::Installing;
            row.task_id = Some(task);
            row.state_text = call.require::<Steps>()?.of(task).map(|step| {
                words.say(
                    "keel.product.setup.step",
                    json!({ "step": step.current(), "steps": step.total }),
                )
            });
            return Ok((row, None));
        }
        Fate::Failed(task, reason) => Some(Trouble { task, reason }),
        Fate::Cancelled(task) if on => Some(Trouble { task, reason: None }),
        Fate::Cancelled(_) | Fate::Over => None,
    };
    if on {
        let programs = needed(call, words.manifest, setup).await?;
        let lacks = lacking(&call_with(call, ()), &programs).await;
        let lacks = lacks.is_some_and(|programs| !programs.is_empty());
        if !lacks && trouble.is_none() {
            return Ok((row, None));
        }
        row.state = ProductStanding::Unfinished;
        if lacks {
            row.state_text = (setup.tell)(&[])
                .unfinished
                .map(|phrase| words.phrase(&phrase));
        }
    }
    let Some(trouble) = trouble else {
        return Ok((row, None));
    };
    if !on {
        row.state = ProductStanding::Failed;
    }
    row.task_id = Some(trouble.task);
    let notice = told(words, on, &trouble);
    Ok((row, Some(notice)))
}

fn told(words: &Words<'_>, on: bool, trouble: &Trouble) -> Notice {
    let (title, text) = if on {
        (
            "keel.product.setup.unfinished",
            "keel.product.setup.unfinished_text",
        )
    } else {
        (
            "keel.product.setup.failed",
            "keel.product.setup.failed_text",
        )
    };
    let mut text = words.named(text);
    if let Some(reason) = &trouble.reason {
        let reason = words.say(
            "keel.product.setup.reason",
            json!({ "why": words.reason(reason).trim_end_matches('.') }),
        );
        text = format!("{reason} {text}");
    }
    Notice::new(words.named(title))
        .tone(NoticeTone::Danger)
        .text(text)
        .open(
            words.say("keel.product.setup.open_task", Value::Null),
            TASK,
            [("id".to_owned(), json!(trouble.task))],
        )
}

pub fn enable() -> FunctionDef {
    function::<ProductEnable, ProductChange>(ENABLE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<ProductEnable>| async move {
            let id = call.params().id.as_str();
            let manifest = carried(&call, id)?;
            let Some(setup) = &manifest.setup else {
                return change(&call, id, ProductState::Enabled, false).await;
            };
            let programs = needed(&call, manifest, setup).await?;
            let lacks = lacking(&call_with(&call, ()), &programs).await;
            let tx = call.tx()?;
            let mut attempts = product_setup::locked(tx).await.map_err(stored)?;
            let on = products::enabled(tx)
                .await
                .map_err(stored)?
                .contains_key(id);
            let (live, broken) = match fate(&call, &attempts, id).await? {
                Fate::Live(task) => (Some(task), false),
                Fate::Failed(..) | Fate::Cancelled(_) => (None, true),
                Fate::Over => (None, false),
            };
            if !call.params().install {
                if let Some(task) = live {
                    return Err(installing(manifest, &call.principal().lang, task));
                }
                let needs = ProductNeeds {
                    checked: lacks.is_some(),
                    programs: lacks
                        .as_deref()
                        .unwrap_or(&programs)
                        .iter()
                        .map(|program| (*program).to_owned())
                        .collect(),
                };
                return Ok(ProductChange {
                    needs: (!needs.programs.is_empty()).then_some(needs),
                    ..change(&call, id, ProductState::Enabled, false).await?
                });
            }
            let state = if on {
                ProductState::Enabled
            } else {
                ProductState::Disabled
            };
            let task = match live {
                Some(task) => task,
                None if on && !broken && lacks.is_some_and(|programs| programs.is_empty()) => {
                    return Ok(ProductChange::of(id, state));
                }
                None => begin(&call, &mut attempts, manifest, on).await?,
            };
            Ok(ProductChange {
                task: Some(TaskLink { id: task }),
                ..ProductChange::of(id, state)
            })
        })
}

pub fn disable() -> FunctionDef {
    function::<ProductDisable, ProductChange>(DISABLE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<ProductDisable>| async move {
            let params = call.params();
            let (id, switch_remote) = (params.id.clone(), params.switch_remote);
            let manifest = carried(&call, &id)?;
            if manifest.setup.is_some() {
                let attempts = product_setup::locked(call.tx()?).await.map_err(stored)?;
                if let Fate::Live(task) = fate(&call, &attempts, &id).await? {
                    return Err(installing(manifest, &call.principal().lang, task));
                }
            }
            change(&call, &id, ProductState::Disabled, switch_remote).await
        })
}

pub(super) fn carried<P>(call: &Call<P>, id: &str) -> Result<&'static ProductManifest> {
    let composed = call.require::<Composed>()?;
    composed.manifest(id).ok_or_else(|| {
        KeelError::validation("keel.product.error.unknown")
            .field("id")
            .param("id", id)
    })
}

fn row(manifest: &ProductManifest, enabled: &EnabledSet, lang: &str) -> ProductRow {
    let record = enabled.get(manifest.id);
    ProductRow {
        id: manifest.id.to_owned(),
        name: products::brand(manifest, lang),
        version: manifest.version.to_owned(),
        state: match record {
            Some(_) => ProductStanding::Enabled,
            None => ProductStanding::Disabled,
        },
        state_text: None,
        task_id: None,
        enabled_at: record.map(|record| record.enabled_at),
        enabled_by: record.map(|record| record.by.clone()),
        modules: manifest.module_ids().map(str::to_owned).collect(),
    }
}

async fn change<P>(
    call: &Call<P>,
    id: &str,
    wanted: ProductState,
    switch_remote: bool,
) -> Result<ProductChange> {
    carried(call, id)?;
    let tx = call.tx()?;
    let changed = match wanted {
        ProductState::Enabled => {
            let now = call.require::<dyn Clock>()?.now();
            products::enable(tx, id, &call.principal().login, now).await
        }
        ProductState::Disabled => {
            let composed = call.require::<Composed>()?;
            products::disable(tx, id, composed.manifests(), switch_remote).await
        }
    }
    .map_err(stored)?;
    if changed {
        tracing::info!(
            product = id,
            state = ?wanted,
            by = call.principal().login,
            "the enabled product set changed; a restart applies it"
        );
        request_restart(call, wanted, id)?;
    }
    Ok(ProductChange {
        changed,
        restart: changed,
        ..ProductChange::of(id, wanted)
    })
}

fn request_restart<P>(call: &Call<P>, wanted: ProductState, id: &str) -> Result<()> {
    let Ok(runner) = call.require::<dyn TaskRunner>() else {
        tracing::warn!(
            product = id,
            "no task runner is composed; the change takes effect at the next start"
        );
        return Ok(());
    };
    let reason = format!("product {} {id}", verb(wanted));
    let requested_at = call.require::<dyn Clock>()?.now();
    call.after_commit(move |context| async move {
        let spec = restart_spec(
            context.principal().clone(),
            context.request_id(),
            &reason,
            requested_at,
        );
        let spawned = runner.spawn(spec).await?;
        tracing::info!(task = %spawned, reason, "the restart task is queued");
        Ok(())
    });
    Ok(())
}

pub(super) fn restart_spec(
    principal: Principal,
    request_id: &str,
    reason: &str,
    requested_at: DateTime<Utc>,
) -> TaskSpec {
    TaskSpec {
        function: RESTART.to_owned(),
        params: json!({ "reason": reason, "requestedAt": requested_at }),
        principal,
        class: RESTART_CLASS.to_owned(),
        sequence: Vec::new(),
        resumable: false,
        request_id: Some(request_id.to_owned()),
    }
}

fn verb(state: ProductState) -> &'static str {
    match state {
        ProductState::Enabled => "enable",
        ProductState::Disabled => "disable",
    }
}

pub(super) fn stored(error: ProductsError) -> KeelError {
    match error {
        ProductsError::Database(error) => KeelError::from(error),
        ProductsError::Stored { reason } => {
            KeelError::internal("keel.product.error.stored").param("reason", reason)
        }
        ProductsError::Bridged { id, by } => KeelError::conflict("keel.product.error.bridged")
            .param("id", id)
            .param("by", by),
    }
}
