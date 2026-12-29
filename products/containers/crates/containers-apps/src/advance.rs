use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel_containers_core::api::{Present, Reason, known};
use keel_containers_servers::api::Servers;

use crate::access::{Asker, PUBLICATION_CREATE, STACK_APPLY, STACK_GET, STACK_PLAN, STACK_SAVE};
use crate::entity::{
    DONE, FAILED, INSTALLING, Options, PREPARE, PUBLISH, RUNNING, SETUP, START, app,
};
use crate::machine::NOT_READY;
use crate::manifest::{App, Origin};
use crate::place::{Taken, is_free};
use crate::shelf::Shelf;
use crate::view::no_app;
use crate::words::conflict;
use crate::{CHANGED, MANAGE, secrets};

pub(crate) const ADVANCE: &str = "containers.app.advance";
pub(crate) const PORT_BUSY: &str = "containers.app.error.port_busy";
pub(crate) const UNHEALTHY: &str = "containers.app.error.unhealthy";
pub(crate) const SETUP_UNDONE: &str = "containers.app.error.setup_undone";
const REVISION_GONE: &str = "containers.app.error.revision_gone";
const NOT_APPLICABLE: &str = "containers.app.error.not_applicable";
const PORTS_BUSY: &str = "containers.app.error.ports_busy";
const NO_VALUE: &str = "containers.app.error.no_value";
const ANSWER: &str = "containers.app.error.answer";
const ATTEMPTS: u32 = 5;
const HEALTHY: &str = "healthy";
const ID_MAX: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersAppMove",
    rename_all = "lowercase"
)]
pub(crate) enum Move {
    Setup,
    Start,
    Port,
    Publish,
    Finish,
    Fail,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppAdvance")]
pub(crate) struct Asked {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub(crate) id: String,
    pub(crate) to: Move,
    pub(crate) reason: Option<Reason>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppAdvanced")]
struct Advanced {
    id: String,
    state: String,
    step: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Saved {
    id: String,
    revision: i64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Planned {
    plan: Option<String>,
    checked: Checked,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Checked {
    blocked: Vec<Reason>,
    refusals: Vec<Reason>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Stack {
    error: Option<String>,
    applied: bool,
    applied_file: Option<String>,
    operation: Option<Value>,
}

pub(crate) enum Standing {
    Underway,
    Applied,
    Failed(Option<String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Setup,
    Work,
}

impl Move {
    fn begins_at(self, step: &str) -> bool {
        match self {
            Self::Setup => step == PREPARE,
            Self::Start => step == SETUP,
            Self::Port => [SETUP, START].contains(&step),
            Self::Publish => step == START,
            Self::Finish => step == PUBLISH,
            Self::Fail => true,
        }
    }
}

impl Stack {
    pub(crate) fn standing(self, text: &str) -> Standing {
        if self.operation.is_some() {
            Standing::Underway
        } else if self.error.is_none() && self.applied && self.applied_file.as_deref() == Some(text)
        {
            Standing::Applied
        } else {
            Standing::Failed(self.error)
        }
    }
}

pub(crate) fn advance(shelf: &Arc<Shelf>) -> FunctionDef {
    let shelf = Arc::clone(shelf);
    function::<Asked, Advanced>(ADVANCE)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .handler(move |call: Call<Asked>| {
            let shelf = Arc::clone(&shelf);
            async move { move_on(&call, &shelf).await }
        })
}

async fn move_on(call: &Call<Asked>, shelf: &Shelf) -> Result<Advanced> {
    let asked = call.params();
    let tx = call.tx()?;
    let row = app::Entity::find_by_id(&asked.id)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(no_app)?;
    if row.state != INSTALLING || !asked.to.begins_at(&row.step) {
        return Ok(advanced(row));
    }
    let mut next = app::ActiveModel {
        id: Set(row.id.clone()),
        ..Default::default()
    };
    if asked.to == Move::Fail {
        next.state = Set(FAILED.to_owned());
        next.error = Set(asked
            .reason
            .as_ref()
            .map(serde_json::to_value)
            .transpose()?);
    } else {
        Asker::of(call)?.still_works()?;
        let app = described(shelf, &row)?;
        match asked.to {
            Move::Setup => {
                begin(call, app, &row, Phase::Setup, &mut next).await?;
                next.step = Set(SETUP.to_owned());
            }
            Move::Start => {
                if !row.setup_done {
                    prove_the_setup(call, app, &row).await?;
                }
                begin(call, app, &row, Phase::Work, &mut next).await?;
                next.setup_done = Set(true);
                next.step = Set(START.to_owned());
            }
            Move::Port => {
                give_a_port(call, &row, &mut next).await?;
                next.step = Set(SETUP.to_owned());
            }
            Move::Publish => {
                healthy(call, app, &row).await?;
                next.step = Set(PUBLISH.to_owned());
            }
            Move::Finish => {
                publish(call, app, &row).await?;
                next.state = Set(RUNNING.to_owned());
                next.step = Set(DONE.to_owned());
                next.installed_at = Set(Some(call.require::<dyn Clock>()?.now()));
            }
            Move::Fail => {}
        }
    }
    next.updated_at = Set(call.require::<dyn Clock>()?.now());
    let row = next.update(tx).await?;
    call.emit(CHANGED, &json!({ "id": row.id }))?;
    Ok(advanced(row))
}

fn advanced(row: app::Model) -> Advanced {
    Advanced {
        id: row.id,
        state: row.state,
        step: row.step,
    }
}

pub(crate) fn described<'a>(shelf: &'a Shelf, row: &app::Model) -> Result<&'a App> {
    shelf
        .of_revision(&row.app, row.revision)
        .ok_or_else(|| KeelError::conflict(REVISION_GONE).param("name", row.name.as_str()))
}

pub(crate) async fn working<P>(
    call: &Call<P>,
    app: &App,
    row: &app::Model,
) -> Result<Option<Present>> {
    let known = known(call, &row.server_id).await?;
    Ok(known.containers.into_iter().find(|one| {
        one.is_own
            && one.is_running
            && !one.is_busy
            && one.project.as_deref() == Some(row.name.as_str())
            && one.service.as_deref() == Some(app.publish.service.as_str())
            && one.health.as_deref() == Some(HEALTHY)
    }))
}

pub(crate) fn unhealthy(app: &App) -> KeelError {
    KeelError::conflict(UNHEALTHY).param("service", app.publish.service.as_str())
}

async fn healthy(call: &Call<Asked>, app: &App, row: &app::Model) -> Result<Present> {
    working(call, app, row).await?.ok_or_else(|| unhealthy(app))
}

async fn prove_the_setup(call: &Call<Asked>, app: &App, row: &app::Model) -> Result<()> {
    let undone = || KeelError::conflict(SETUP_UNDONE);
    let stack = row.stack_id.as_deref().ok_or_else(undone)?;
    let stack: Stack = read(call.invoke(STACK_GET, json!({ "id": stack })).await?)?;
    match stack.standing(&app.setup) {
        Standing::Applied => Ok(()),
        Standing::Underway | Standing::Failed(_) => Err(undone()),
    }
}

async fn begin(
    call: &Call<Asked>,
    app: &App,
    row: &app::Model,
    phase: Phase,
    next: &mut app::ActiveModel,
) -> Result<()> {
    let port = port_of(row)?;
    if phase == Phase::Work && !is_free(port) {
        return Err(busy(port));
    }
    let files = app.files.iter();
    let files = files.filter(|file| phase == Phase::Setup || !file.setup_only);
    let files: Vec<Value> = files
        .map(|file| json!({ "name": file.name, "content": file.content, "secret": false }))
        .collect();
    let draft = json!({
        "server": row.server_id,
        "name": row.name,
        "file": if phase == Phase::Setup { &app.setup } else { &app.compose },
        "variables": variables(call, app, row, phase)?,
        "files": files,
        "stack": row.stack_id,
        "revision": row.stack_revision,
    });
    let saved: Saved = read(call.invoke(STACK_SAVE, draft).await?)?;
    let planned = call.invoke(STACK_PLAN, json!({ "id": saved.id })).await?;
    let planned: Planned = read(planned)?;
    let Some(plan) = planned.plan else {
        return Err(refused(planned.checked, port));
    };
    let order = json!({ "id": saved.id, "revision": saved.revision, "plan": plan });
    call.invoke(STACK_APPLY, order).await?;
    next.stack_id = Set(Some(saved.id));
    next.stack_revision = Set(Some(saved.revision));
    Ok(())
}

fn refused(checked: Checked, port: u16) -> KeelError {
    let port_text = port.to_string();
    let is_about_the_port = |reason: &Reason| {
        let told = reason.params.get("port");
        told.is_some_and(|told| told == port_text.as_str() || told == port)
    };
    if checked.blocked.iter().any(is_about_the_port) {
        return busy(port);
    }
    let mut reasons = checked.blocked.into_iter().chain(checked.refusals);
    reasons.next().map_or_else(
        || KeelError::conflict(NOT_APPLICABLE),
        |reason| conflict(&reason),
    )
}

fn busy(port: u16) -> KeelError {
    KeelError::conflict(PORT_BUSY).param("port", port.to_string())
}

pub(crate) fn port_of(row: &app::Model) -> Result<u16> {
    u16::try_from(row.port).map_err(|error| KeelError::internal(ANSWER).source(error))
}

fn variables(call: &Call<Asked>, app: &App, row: &app::Model, phase: Phase) -> Result<Vec<Value>> {
    let cipher = call.require::<dyn SecretCipher>()?;
    let options: Options = serde_json::from_value(row.options.clone())?;
    let mut made = secrets::opened(&row.secrets_sealed, cipher.as_ref())?;
    if phase == Phase::Setup
        && let Some(sealed) = &row.admin_sealed
    {
        made.extend(secrets::opened(sealed, cipher.as_ref())?);
    }
    let port = row.port.to_string();
    let missing = |name: &str| KeelError::internal(NO_VALUE).param("name", name);
    let of = |values: &BTreeMap<String, String>, name: &str| {
        values.get(name).cloned().ok_or_else(|| missing(name))
    };
    app.variables
        .iter()
        .filter(|(_, variable)| phase == Phase::Setup || !variable.setup_only)
        .map(|(name, variable)| {
            let value = match &variable.origin {
                Origin::Domain => row.domain.clone(),
                Origin::Port => port.clone(),
                Origin::Field { field } => of(&options.fields, field)?,
                Origin::Generated { .. } => of(&made, name)?,
            };
            Ok(json!({ "name": name, "value": value, "secret": variable.is_secret() }))
        })
        .collect()
}

async fn give_a_port(
    call: &Call<Asked>,
    row: &app::Model,
    next: &mut app::ActiveModel,
) -> Result<()> {
    let mut options: Options = serde_json::from_value(row.options.clone())?;
    if options.attempts >= ATTEMPTS {
        return Err(KeelError::conflict(PORTS_BUSY));
    }
    options.attempts += 1;
    let tx = call.tx()?;
    let servers = call.require::<dyn Servers>()?;
    if !servers.lock(tx, &row.server_id).await? {
        return Err(KeelError::conflict(NOT_READY));
    }
    let taken = Taken::ports_on(call, &row.server_id).await?;
    let port = taken.port_beyond(Some(port_of(row)?))?;
    next.port = Set(i32::from(port));
    next.options = Set(serde_json::to_value(options)?);
    Ok(())
}

async fn publish(call: &Call<Asked>, app: &App, row: &app::Model) -> Result<()> {
    let web = healthy(call, app, row).await?;
    let options: Options = serde_json::from_value(row.options.clone())?;
    let wanted = json!({
        "container": web.id,
        "domain": row.domain,
        "port": format!("{}/tcp", app.publish.port),
        "user": options.user,
        "letsEncrypt": options.lets_encrypt,
        "dnsRecord": options.dns_record,
        "ip": options.ip,
        "ip6": options.ip6,
    });
    call.invoke(PUBLICATION_CREATE, wanted).await.map(drop)
}

pub(crate) fn read<T: DeserializeOwned>(answer: Value) -> Result<T> {
    serde_json::from_value(answer).map_err(|error| KeelError::internal(ANSWER).source(error))
}
