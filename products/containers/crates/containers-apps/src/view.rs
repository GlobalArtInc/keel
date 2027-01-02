use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json;
use keel::sdk::system::{SecretCipher, Texts};
use keel::types::{ErrorCode, TaskLink};
use keel_containers_core::api::Reason;
use keel_containers_publish::api::HOSTING_OFF;

use crate::access::STACK_GET;
use crate::entity::{
    DONE, FAILED, INSTALLING, KEPT, Options, PREPARE, PUBLISH, REMOVING, RUNNING, SETUP, START,
    app, listing, may_be_removed,
};
use crate::kept::described;
use crate::manifest::App;
use crate::password::is_waiting;
use crate::place::volumes_of;
use crate::run::not_pulled;
use crate::words::Message;
use crate::{READ, install};

const LIST: &str = "containers.app.list";
const GET: &str = "containers.app.get";
const PUBLICATIONS: &str = "containers.publication.list";
pub(crate) const NOT_FOUND: &str = "keel.error.not_found";
const ANSWER: &str = "containers.app.error.answer";
const ISSUED: &str = "issued";
const ID_MAX: usize = 64;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppPick")]
pub(crate) struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub(crate) id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersAppRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    app: String,
    name: String,
    domain: String,
    state: String,
    step: String,
    version: String,
    changed_by_hand: Option<bool>,
    can_retry: bool,
    can_remove: bool,
    removal: Option<Taking>,
}

#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersAppTaking",
    rename_all = "lowercase"
)]
enum Taking {
    Keep,
    Data,
}

#[derive(Clone, Copy, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersAppStage",
    rename_all = "lowercase"
)]
enum Stage {
    Check,
    Download,
    Prepare,
    Start,
    Open,
    Done,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersAppShown",
    rename_all = "camelCase"
)]
struct Shown {
    #[serde(flatten)]
    row: Listed,
    error: Option<Message>,
    stack: Option<String>,
    user: String,
    url: String,
    sign_in: Option<String>,
    admin_login: String,
    password_waiting: bool,
    volumes: Vec<String>,
    backed_up: bool,
    certificate: Option<Certificate>,
    task: Option<TaskLink>,
    installed_at: Option<DateTime<Utc>>,
    dns_record: bool,
    stage: Stage,
    operation: Option<TaskLink>,
}

#[derive(Clone, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppCertificate")]
struct Certificate {
    state: String,
    note: Option<String>,
    until: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Stack {
    revision: i64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Published {
    domain: Option<String>,
    certificate: Option<String>,
    certificate_until: Option<DateTime<Utc>>,
    note: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Rows {
    data: Vec<Published>,
}

struct Apps;

#[async_trait]
impl ListSource for Apps {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(listing::Entity::find(), call, spec).await?;
        let mut data = Vec::with_capacity(page.data.len());
        for row in page.data {
            let options: Options = serde_json::from_value(row.options)?;
            let changed_by_hand = changed_by_hand(
                call,
                &row.state,
                row.stack_id.as_deref(),
                row.stack_revision,
                &options,
            );
            data.push(Listed {
                changed_by_hand: changed_by_hand.await?,
                can_retry: options.may_be_retried(&row.state, row.setup_done),
                can_remove: may_be_removed(&row.state),
                removal: taking(&options, &row.state),
                id: row.id,
                app: row.app,
                name: row.name,
                domain: row.domain,
                state: row.state,
                step: row.step,
                version: row.version,
            });
        }
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

pub(crate) fn no_app() -> KeelError {
    KeelError::not_found(NOT_FOUND)
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("containers.app.list.title")
            .search(["name", "domain"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("domain", ColumnType::Text).sortable())
            .column(Column::new("state", ColumnType::Status).map([
                (INSTALLING, Tone::Info),
                (RUNNING, Tone::Success),
                (FAILED, Tone::Danger),
                (REMOVING, Tone::Info),
                (KEPT, Tone::Neutral),
            ]))
            .column(Column::new("version", ColumnType::Text))
            .empty("containers.app.empty", None)
            .invalidate_on(["containers.app.*", "containers.stack.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Apps)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move { show(&call).await })
}

async fn show(call: &Call<Pick>) -> Result<Shown> {
    let row = app::Entity::find_by_id(&call.params().id)
        .one(call.db())
        .await?
        .ok_or_else(no_app)?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let error = row.error.clone().map(serde_json::from_value::<Reason>);
    let error = error.transpose()?;
    let certificate = if row.state == RUNNING {
        certificate(call, &row).await?
    } else {
        None
    };
    let is_secure = certificate.as_ref().is_some_and(|one| one.state == ISSUED);
    let url = install::address(&row.domain, is_secure);
    let cipher = call.require::<dyn SecretCipher>()?;
    let app = described(&row, cipher.as_ref())?;
    let options = Options::of(&row)?;
    let volumes = if options.volumes.is_empty() && row.state != KEPT {
        volumes_of(&app, &row.name)
    } else {
        options.volumes.iter().map(|own| own.name.clone()).collect()
    };
    let is_unfinished = [INSTALLING, FAILED, REMOVING].contains(&row.state.as_str());
    let task = row.task.as_deref().filter(|_| is_unfinished);
    let task = task.map(str::parse::<Id>).transpose();
    let task = task.map_err(|error| KeelError::internal(ANSWER).source(error))?;
    let now = call.require::<dyn Clock>()?.now();
    let changed_by_hand = changed_by_hand(
        call,
        &row.state,
        row.stack_id.as_deref(),
        row.stack_revision,
        &options,
    )
    .await?;
    let stage = stage(call, &row, &app).await;
    let operation = operation(call, &row, &options).await?;
    Ok(Shown {
        installed_at: row.installed_at,
        dns_record: options.dns_record && row.installed_at.is_some(),
        stage,
        operation,
        error: error.map(|reason| Message::of(reason, texts.as_ref(), lang)),
        sign_in: (row.state == RUNNING).then(|| format!("{url}{}", app.publish.sign_in)),
        password_waiting: is_waiting(&row, now),
        volumes,
        backed_up: false,
        certificate,
        task: task.map(|id| TaskLink { id }),
        url,
        stack: row.stack_id,
        user: row.user_name,
        admin_login: row.admin_login,
        row: Listed {
            can_retry: options.may_be_retried(&row.state, row.setup_done),
            can_remove: may_be_removed(&row.state),
            removal: taking(&options, &row.state),
            id: row.id,
            app: row.app,
            name: row.name,
            domain: row.domain,
            state: row.state,
            step: row.step,
            version: row.version,
            changed_by_hand,
        },
    })
}

fn taking(options: &Options, state: &str) -> Option<Taking> {
    let removal = options
        .removal
        .filter(|_| [REMOVING, FAILED].contains(&state))?;
    Some(if removal.data {
        Taking::Data
    } else {
        Taking::Keep
    })
}

async fn stage(call: &Call<Pick>, row: &app::Model, app: &App) -> Stage {
    match row.step.as_str() {
        PREPARE => Stage::Check,
        SETUP if !row.setup_done => match not_pulled(call, &app.id, &app.setup).await {
            Ok(Some(_)) => Stage::Download,
            Ok(None) => Stage::Prepare,
            Err(error) => {
                tracing::warn!(app = row.id, %error, "whether the images are pulled is not known");
                Stage::Prepare
            }
        },
        SETUP | START => Stage::Start,
        PUBLISH => Stage::Open,
        DONE => Stage::Done,
        step => {
            tracing::warn!(app = row.id, step, "the step is not known");
            Stage::Prepare
        }
    }
}

async fn operation(
    call: &Call<Pick>,
    row: &app::Model,
    options: &Options,
) -> Result<Option<TaskLink>> {
    let is_applying = row.state == INSTALLING && [SETUP, START].contains(&row.step.as_str());
    let is_told = is_applying && call.principal().scope.admits(STACK_GET);
    let (Some(task), Some(stack), true) = (options.ordered, row.stack_id.as_deref(), is_told)
    else {
        return Ok(None);
    };
    match call.invoke(STACK_GET, json!({ "id": stack })).await {
        Ok(_) => Ok(Some(TaskLink { id: task })),
        Err(error) if [ErrorCode::NotFound, ErrorCode::Forbidden].contains(&error.code()) => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

async fn changed_by_hand<P>(
    call: &Call<P>,
    state: &str,
    stack: Option<&str>,
    revision: Option<i64>,
    options: &Options,
) -> Result<Option<bool>> {
    let (Some(stack), true) = (stack, state == RUNNING) else {
        return Ok(Some(false));
    };
    match call.invoke(STACK_GET, json!({ "id": stack })).await {
        Ok(answer) => {
            let stack: Stack = read(answer)?;
            Ok(Some(options.by_hand || Some(stack.revision) != revision))
        }
        Err(error) if error.code() == ErrorCode::NotFound => Ok(Some(true)),
        Err(error) if error.code() == ErrorCode::Forbidden => Ok(None),
        Err(error) => Err(error),
    }
}

async fn certificate(call: &Call<Pick>, row: &app::Model) -> Result<Option<Certificate>> {
    let scope = json!({ "server": row.server_id, "project": row.name });
    let answer = call.invoke(PUBLICATIONS, json!({ "scope": scope })).await;
    let answer = match answer {
        Ok(answer) => answer,
        Err(error) if error.code() == ErrorCode::Forbidden || error.key() == HOSTING_OFF => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let mut rows = read::<Rows>(answer)?.data.into_iter();
    let found = rows.find(|one| one.domain.as_deref() == Some(row.domain.as_str()));
    Ok(found.and_then(|one| {
        Some(Certificate {
            state: one.certificate?,
            note: one.note,
            until: one.certificate_until,
        })
    }))
}

fn read<T: keel::sdk::serde::de::DeserializeOwned>(answer: Value) -> Result<T> {
    serde_json::from_value(answer).map_err(|error| KeelError::internal(ANSWER).source(error))
}
