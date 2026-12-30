use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::{SecretCipher, TaskRunner};
use keel::types::{ErrorCode, TaskLink};
use keel_containers_compose::Variable as Given;
use keel_containers_core::api::{Present, Reason, known};
use keel_containers_servers::api::Servers;

use crate::access::{
    Asker, PUBLICATION_CREATE, STACK_APPLY, STACK_GET, STACK_PLAN, STACK_RESTART, STACK_SAVE,
    VOLUME_CREATE,
};
use crate::entity::{
    DONE, FAILED, INSTALLING, Open, Options, Own, PREPARE, PUBLISH, REMOVING, RUNNING, SETUP,
    START, app,
};
use crate::kept::described;
use crate::machine::{NOT_READY, Volume};
use crate::manifest::{App, Origin};
use crate::place::{Taken, may_listen, unmade, volumes_of};
use crate::sweep::is_done;
use crate::view::no_app;
use crate::words::conflict;
use crate::{CHANGED, MANAGE, secrets, undo};

pub(crate) const ADVANCE: &str = "containers.app.advance";
pub(crate) const PORT_BUSY: &str = "containers.app.error.port_busy";
pub(crate) const UNHEALTHY: &str = "containers.app.error.unhealthy";
pub(crate) const SETUP_UNDONE: &str = "containers.app.error.setup_undone";
pub(crate) const VOLUME_GONE: &str = "containers.app.error.volume_gone";
const EDITED: &str = "containers.app.error.edited";
const NOT_APPLICABLE: &str = "containers.app.error.not_applicable";
const PORTS_BUSY: &str = "containers.app.error.ports_busy";
const NO_VALUE: &str = "containers.app.error.no_value";
const ANSWER: &str = "containers.app.error.answer";
const NOTHING_TO_DO: &str = "containers.stack.error.nothing_to_do";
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
    Make,
    Own,
    Setup,
    Ready,
    Start,
    Port,
    Publish,
    Finish,
    Unstack,
    Forget,
    Unmake,
    Pass,
    Cleared,
    Unpull,
    Skip,
    Leave,
    Fail,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppAdvance")]
pub(crate) struct Asked {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub(crate) id: String,
    pub(crate) task: Id,
    pub(crate) to: Move,
    #[serde(default)]
    pub(crate) reason: Option<Reason>,
    #[serde(default)]
    pub(crate) volume: Option<Volume>,
    #[serde(default)]
    pub(crate) image: Option<Unneeded>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppUnneeded")]
pub(crate) struct Unneeded {
    pub(crate) reference: String,
    pub(crate) names: Vec<String>,
    pub(crate) size: i64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Accepted {
    pub(crate) task: TaskLink,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppAdvanced")]
pub(crate) struct Advanced {
    id: String,
    state: String,
    step: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Saved {
    id: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Planned {
    revision: i64,
    plan: Option<String>,
    checked: Checked,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Checked {
    blocked: Vec<Reason>,
    refusals: Vec<Reason>,
    opens: Vec<Open>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Stack {
    pub(crate) revision: i64,
    pub(crate) error: Option<String>,
    pub(crate) applied_file: Option<String>,
    pub(crate) operation: Option<Value>,
    pub(crate) can_delete: bool,
    pub(crate) volumes: Vec<String>,
    pub(crate) variables: Vec<StackVariable>,
    pub(crate) files: Vec<StackFile>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct StackVariable {
    pub(crate) name: String,
    pub(crate) value: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct StackFile {
    pub(crate) name: String,
    pub(crate) content: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Setup,
    Work,
}

impl Move {
    fn is_due(self, row: &app::Model, options: &Options) -> bool {
        let is_installing = row.state == INSTALLING;
        let is_removing = row.state == REMOVING;
        let is_before = is_installing && row.step == PREPARE && !row.setup_done;
        let is_clearing = is_before && options.clearing;
        let takes_data = is_removing && options.removal.is_some_and(|removal| removal.data);
        let is_unstacked = row.stack_id.is_none();
        let is_unmade = is_unstacked && options.volumes.is_empty();
        match self {
            Self::Make | Self::Own | Self::Setup => is_before && !options.clearing,
            Self::Ready => is_installing && row.step == SETUP && !row.setup_done,
            Self::Start => is_installing && row.step == SETUP && row.setup_done,
            Self::Port => is_installing && [SETUP, START].contains(&row.step.as_str()),
            Self::Publish => is_installing && row.step == START,
            Self::Finish => is_installing && row.step == PUBLISH,
            Self::Unstack | Self::Forget => is_clearing || is_removing,
            Self::Unmake | Self::Pass => is_unstacked && (is_clearing || takes_data),
            Self::Cleared => is_clearing && is_unmade,
            Self::Unpull | Self::Skip => takes_data && is_unmade,
            Self::Leave => is_removing && is_unstacked && (!takes_data || is_unmade),
            Self::Fail => is_installing || is_removing,
        }
    }
}

pub(crate) fn advance() -> FunctionDef {
    function::<Asked, Advanced>(ADVANCE)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .handler(|call: Call<Asked>| async move { move_on(&call).await })
}

async fn move_on(call: &Call<Asked>) -> Result<Advanced> {
    let asked = call.params();
    let tx = call.tx()?;
    let row = app::Entity::find_by_id(&asked.id)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(no_app)?;
    let mut options = Options::of(&row)?;
    let is_asked_by_its_task = row.task.as_deref() == Some(asked.task.to_string().as_str());
    if !is_asked_by_its_task || !asked.to.is_due(&row, &options) {
        return Ok(advanced(row));
    }
    let now = call.require::<dyn Clock>()?.now();
    let mut next = app::ActiveModel {
        id: Set(row.id.clone()),
        updated_at: Set(now),
        ..Default::default()
    };
    match asked.to {
        Move::Fail => {
            next.state = Set(FAILED.to_owned());
            next.error = Set(asked
                .reason
                .as_ref()
                .map(serde_json::to_value)
                .transpose()?);
        }
        Move::Unstack => undo::unstack(call, &row, &mut options, &mut next).await?,
        Move::Forget => {
            options.errand = None;
            options.ordered = None;
            next.stack_id = Set(None);
            next.stack_revision = Set(None);
        }
        Move::Unmake => undo::unmake(call, &row, &mut options).await?,
        Move::Pass => {
            let volume = asked.volume.as_ref().ok_or_else(unsaid)?;
            options.errand = None;
            options.volumes.retain(|own| own.name != volume.name);
            options.cut |= row.state == REMOVING;
        }
        Move::Cleared => options.clearing = false,
        Move::Unpull => undo::unpull(call, &row, &mut options).await?,
        Move::Skip => {
            let image = asked.image.as_ref().ok_or_else(unsaid)?;
            options.images.retain(|own| *own != image.reference);
        }
        Move::Leave => return undo::leave(call, row, options, next).await,
        Move::Make
        | Move::Own
        | Move::Setup
        | Move::Ready
        | Move::Start
        | Move::Port
        | Move::Publish
        | Move::Finish => {
            Asker::of(call)?.still_works()?;
            let cipher = call.require::<dyn SecretCipher>()?;
            let app = described(&row, cipher.as_ref())?;
            go_on(call, &app, &row, &mut options, &mut next).await?;
        }
    }
    next.options = Set(serde_json::to_value(options)?);
    let row = next.update(tx).await?;
    call.emit(CHANGED, &json!({ "id": row.id }))?;
    Ok(advanced(row))
}

async fn go_on(
    call: &Call<Asked>,
    app: &App,
    row: &app::Model,
    options: &mut Options,
    next: &mut app::ActiveModel,
) -> Result<()> {
    match call.params().to {
        Move::Make => make(call, app, row, options).await?,
        Move::Own => {
            let seen = call.params().volume.as_ref().ok_or_else(unsaid)?;
            if !seen.is_the_same(&seen.name, &seen.created) {
                return Err(unsaid());
            }
            let mut own = options.volumes.iter_mut();
            let own = own.find(|own| own.name == seen.name && own.created.is_none());
            own.ok_or_else(unsaid)?.created = Some(seen.created.clone());
        }
        Move::Setup => {
            if unmade(app, &row.name, options).is_some() {
                return Err(KeelError::conflict(SETUP_UNDONE));
            }
            begin(call, app, row, options, Phase::Setup, next).await?;
            next.step = Set(SETUP.to_owned());
        }
        Move::Ready => {
            let runner = call.require::<dyn TaskRunner>()?;
            if !is_done(runner.as_ref(), options.ordered).await? {
                return Err(KeelError::conflict(SETUP_UNDONE));
            }
            next.setup_done = Set(true);
        }
        Move::Start => {
            start(call, app, row, options, next).await?;
            next.step = Set(START.to_owned());
        }
        Move::Port => {
            give_a_port(call, row, options, next).await?;
            next.step = Set(SETUP.to_owned());
        }
        Move::Publish => {
            healthy(call, app, row).await?;
            next.step = Set(PUBLISH.to_owned());
        }
        Move::Finish => {
            publish(call, app, row, options).await?;
            let now = call.require::<dyn Clock>()?.now();
            next.state = Set(RUNNING.to_owned());
            next.step = Set(DONE.to_owned());
            next.installed_at = Set(Some(row.installed_at.unwrap_or(now)));
        }
        Move::Unstack
        | Move::Forget
        | Move::Unmake
        | Move::Pass
        | Move::Cleared
        | Move::Unpull
        | Move::Skip
        | Move::Leave
        | Move::Fail => {}
    }
    Ok(())
}

async fn make(
    call: &Call<Asked>,
    app: &App,
    row: &app::Model,
    options: &mut Options,
) -> Result<()> {
    let asked = call.params().volume.as_ref().ok_or_else(unsaid)?;
    let is_of_the_app = volumes_of(app, &row.name).contains(&asked.name);
    if !is_of_the_app || options.volumes.iter().any(|own| own.name == asked.name) {
        return Err(unsaid());
    }
    let wanted = json!({ "name": asked.name, "server": row.server_id });
    let accepted: Accepted = read(call.invoke(VOLUME_CREATE, wanted).await?)?;
    options.volumes.push(Own {
        name: asked.name.clone(),
        task: accepted.task.id,
        created: None,
    });
    Ok(())
}

pub(crate) fn unsaid() -> KeelError {
    KeelError::internal(ANSWER)
}

pub(crate) fn advanced(row: app::Model) -> Advanced {
    Advanced {
        id: row.id,
        state: row.state,
        step: row.step,
    }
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

pub(crate) fn edited(row: &app::Model) -> KeelError {
    KeelError::conflict(EDITED).param("name", row.name.as_str())
}

pub(crate) async fn is_edited<P>(
    call: &Call<P>,
    row: &app::Model,
    options: &Options,
) -> Result<bool> {
    let Some(stack) = &row.stack_id else {
        return Ok(false);
    };
    match call.invoke(STACK_GET, json!({ "id": stack })).await {
        Ok(stack) => {
            let revision = read::<Stack>(stack)?.revision;
            Ok(options.by_hand || Some(revision) != row.stack_revision)
        }
        Err(error) if error.code() == ErrorCode::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

async fn start(
    call: &Call<Asked>,
    app: &App,
    row: &app::Model,
    options: &mut Options,
    next: &mut app::ActiveModel,
) -> Result<()> {
    if let Some(gone) = unmade(app, &row.name, options) {
        return Err(KeelError::conflict(VOLUME_GONE).param("volume", gone));
    }
    if !is_edited(call, row, options).await? {
        return begin(call, app, row, options, Phase::Work, next).await;
    }
    let stack = row.stack_id.as_deref().filter(|_| options.started);
    let stack = stack.ok_or_else(|| edited(row))?;
    let revision = apply(call, stack, None, Phase::Work, &[], options).await?;
    options.by_hand = true;
    next.stack_revision = Set(Some(revision));
    Ok(())
}

async fn begin(
    call: &Call<Asked>,
    app: &App,
    row: &app::Model,
    options: &mut Options,
    phase: Phase,
    next: &mut app::ActiveModel,
) -> Result<()> {
    let port = port_of(row)?;
    if phase == Phase::Work && !may_listen(call, row, port).await? {
        return Err(busy(port));
    }
    let files = app.files.iter();
    let files = files.filter(|file| phase == Phase::Setup || !file.setup_only);
    let files: Vec<Value> = files
        .map(|file| json!({ "name": file.name, "content": file.content, "secret": false }))
        .collect();
    let cipher = call.require::<dyn SecretCipher>()?;
    let variables = variables(cipher.as_ref(), app, row, options, phase)?;
    let variables = variables
        .iter()
        .map(|one| json!({ "name": one.name, "value": one.value, "secret": one.secret }));
    let draft = json!({
        "server": row.server_id,
        "name": row.name,
        "file": if phase == Phase::Setup { &app.setup } else { &app.compose },
        "variables": variables.collect::<Vec<Value>>(),
        "files": files,
        "stack": row.stack_id,
        "revision": row.stack_revision,
    });
    let saved: Saved = read(call.invoke(STACK_SAVE, draft).await?)?;
    let agreed = options.opens.clone();
    let revision = apply(call, &saved.id, Some(port), phase, &agreed, options).await?;
    options.started = phase == Phase::Work;
    options.by_hand = false;
    options.kept_at = None;
    next.stack_id = Set(Some(saved.id));
    next.stack_revision = Set(Some(revision));
    Ok(())
}

async fn apply(
    call: &Call<Asked>,
    stack: &str,
    port: Option<u16>,
    phase: Phase,
    agreed: &[Open],
    options: &mut Options,
) -> Result<i64> {
    let pick = json!({ "id": stack });
    let Planned {
        revision,
        plan,
        checked,
    } = read(call.invoke(STACK_PLAN, pick.clone()).await?)?;
    let Some(plan) = plan else {
        return Err(refused(checked, port));
    };
    let is_agreed = checked.opens.iter().all(|one| agreed.contains(one));
    let order = json!({
        "id": stack,
        "revision": revision,
        "plan": plan,
        "open": is_agreed && !checked.opens.is_empty(),
    });
    let accepted = match call.invoke(STACK_APPLY, order).await {
        Err(error) if phase == Phase::Work && error.key() == NOTHING_TO_DO => {
            call.invoke(STACK_RESTART, pick).await?
        }
        answer => answer?,
    };
    options.ordered = Some(read::<Accepted>(accepted)?.task.id);
    Ok(revision)
}

fn refused(checked: Checked, port: Option<u16>) -> KeelError {
    let is_about = |reason: &Reason, port: u16| {
        let told = reason.params.get("port");
        told.is_some_and(|told| told == port.to_string().as_str() || told == port)
    };
    if let Some(port) = port
        && checked.blocked.iter().any(|reason| is_about(reason, port))
    {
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

pub(crate) fn variables(
    cipher: &dyn SecretCipher,
    app: &App,
    row: &app::Model,
    options: &Options,
    phase: Phase,
) -> Result<Vec<Given>> {
    let mut made = secrets::opened(&row.secrets_sealed, cipher)?;
    if phase == Phase::Setup
        && let Some(sealed) = &row.admin_sealed
    {
        made.extend(secrets::opened(sealed, cipher)?);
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
                Origin::Given { value } => value.clone(),
            };
            Ok(Given {
                name: name.clone(),
                value,
                secret: variable.is_secret(),
            })
        })
        .collect()
}

async fn give_a_port(
    call: &Call<Asked>,
    row: &app::Model,
    options: &mut Options,
    next: &mut app::ActiveModel,
) -> Result<()> {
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
    Ok(())
}

async fn publish(call: &Call<Asked>, app: &App, row: &app::Model, options: &Options) -> Result<()> {
    let web = healthy(call, app, row).await?;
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

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::DateTime;

    use super::*;
    use crate::entity::{KEPT, Removal};

    fn row(state: &str, step: &str, setup_done: bool) -> app::Model {
        let at = DateTime::from_timestamp(0, 0).expect("a moment");
        app::Model {
            id: "1".to_owned(),
            server_id: "s".to_owned(),
            app: "gitea".to_owned(),
            revision: 1,
            version: "1".to_owned(),
            name: "gitea".to_owned(),
            stack_id: None,
            stack_revision: None,
            domain: "git.example".to_owned(),
            user_name: "alice".to_owned(),
            port: 20_000,
            state: state.to_owned(),
            step: step.to_owned(),
            error: None,
            task: None,
            options: json!({}),
            admin_login: "keeper".to_owned(),
            admin_sealed: None,
            secrets_sealed: String::new(),
            description_sealed: String::new(),
            kept_sealed: None,
            setup_done,
            installed_at: None,
            created_at: at,
            updated_at: at,
        }
    }

    fn options(clearing: bool, data: Option<bool>) -> Options {
        Options {
            fields: BTreeMap::new(),
            user: Id::generate(),
            lets_encrypt: false,
            dns_record: false,
            ip: None,
            ip6: None,
            attempts: 1,
            ordered: None,
            started: false,
            by_hand: false,
            images: Vec::new(),
            volumes: Vec::new(),
            errand: None,
            clearing,
            removal: data.map(|data| Removal { data }),
            cut: false,
            opens: Vec::new(),
            kept_at: None,
        }
    }

    #[test]
    fn a_volume_goes_only_in_an_unfinished_first_phase_or_with_the_data_and_after_the_stack() {
        let may = |row: &app::Model, options: &Options| Move::Unmake.is_due(row, options);
        let unfinished = row(INSTALLING, PREPARE, false);
        assert!(may(&unfinished, &options(true, None)));
        assert!(!may(&unfinished, &options(false, None)));
        assert!(!may(&unfinished, &options(false, Some(true))));
        for step in [SETUP, START, PUBLISH] {
            assert!(!may(&row(INSTALLING, step, false), &options(true, None)));
        }
        assert!(!may(&row(INSTALLING, PREPARE, true), &options(true, None)));

        let removing = row(REMOVING, DONE, true);
        assert!(may(&removing, &options(false, Some(true))));
        assert!(!may(&removing, &options(true, Some(false))));
        assert!(!may(&removing, &options(true, None)));
        for state in [RUNNING, FAILED, KEPT] {
            assert!(!may(
                &row(state, PREPARE, false),
                &options(true, Some(true))
            ));
        }

        let mut stacked = removing;
        stacked.stack_id = Some("1".to_owned());
        assert!(!may(&stacked, &options(false, Some(true))));
    }
}
