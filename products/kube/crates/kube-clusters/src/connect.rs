use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbErr, EntityTrait, ModelTrait, QueryFilter,
    QuerySelect, Set, SqlErr,
};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::{AuditEvent, AuditOutcome, AuditSink, CallExt, SecretCipher, Texts};
use keel::sdk::tokio::time::timeout;
use keel::types::NoteTone;
use keel_kube_client::{Client, Scope, account};
use keel_system::audit::api::Flush;

use crate::access::{self, Granted};
use crate::address::{self, Address};
use crate::cluster;
use crate::given::{ContextRow, Fields, Key, Place, Reach, Read, ReadsChoice, Rewanted, Wanted};
use crate::probe::{self, CheckRow, Found, Proof};

pub(crate) const MANIFEST: &str = "kube.cluster.manifest";
pub(crate) const CHECK: &str = "kube.cluster.check";
pub(crate) const CREATE: &str = "kube.cluster.create";
pub(crate) const ACCESS: &str = "kube.cluster.access";
pub(crate) const DELETE: &str = "kube.cluster.delete";
pub(crate) const GET: &str = "kube.cluster.get";
const READ: &str = "kube.cluster.read";
pub(crate) const MANAGE: &str = "kube.cluster.manage";
pub(crate) const APPLY: &str = "kubectl apply -f keel-access.yaml";
pub(crate) const CONNECTED: &str = "connected";
pub(crate) const NAME_MAX: usize = 64;
pub(crate) const ID_MAX: usize = 64;
pub(crate) const NOTE_PODS: &str = "kube.cluster.note.pods";
const NOTE_RIGHTS: &str = "kube.cluster.note.rights";
const NOTE_ACCOUNT: &str = "kube.cluster.note.account";
const ERROR_NAME: &str = "kube.cluster.error.name";
const ERROR_EXISTS: &str = "kube.cluster.error.exists";
const ERROR_KEY: &str = "kube.cluster.error.key";
pub(crate) const ERROR_CHANGED: &str = "kube.cluster.error.changed";
pub(crate) const ERROR_UNCHECKED: &str = "kube.cluster.error.unchecked";
const ERROR_UNRECORDED: &str = "kube.cluster.error.unrecorded";
const RECORDING: Duration = Duration::from_secs(5);

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterManifest",
    rename_all = "camelCase"
)]
struct Manifest {
    manifest: String,
    apply_command: String,
    token_command: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct ClusterCheck {
    #[serde(flatten)]
    key: Key,
    #[serde(flatten)]
    wanted: Wanted,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterChecked",
    rename_all = "camelCase"
)]
pub(crate) struct Checked {
    server: Option<String>,
    contexts: Vec<ContextRow>,
    checks: Vec<CheckRow>,
    found: Option<Found>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct ClusterCreate {
    #[schemars(length(min = 1, max = NAME_MAX))]
    name: String,
    #[serde(flatten)]
    key: Key,
    #[serde(flatten)]
    wanted: Wanted,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reads: Option<ReadsChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    checked: Option<Proof>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct ClusterAccess {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(flatten)]
    key: Key,
    #[serde(flatten)]
    wanted: Rewanted,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    checked: Option<Proof>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct ClusterPicked {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterConnection",
    rename_all = "camelCase"
)]
pub(crate) struct Connection {
    id: String,
    name: String,
    server: String,
    authority_until: Option<DateTime<Utc>>,
    own_account: bool,
    access: String,
    scope: Reach,
    namespaces: Vec<String>,
    secrets: bool,
    terminal: bool,
    reads: ReadsChoice,
    namespaces_read: Option<i32>,
    namespaces_total: Option<i32>,
    state: String,
    version: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterAccessChanged",
    rename_all = "camelCase"
)]
struct Changed {
    #[serde(flatten)]
    connection: Connection,
    #[serde(flatten)]
    cleanup: Cleanup,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterDeleted",
    rename_all = "camelCase"
)]
struct Deleted {
    deleted: u64,
    name: String,
    #[serde(flatten)]
    cleanup: Cleanup,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Cleanup {
    #[schemars(extend("x-ui" = json!({ "notice": true })))]
    notices: Vec<String>,
    #[schemars(extend("x-ui" = json!({ "notice": true })))]
    cleanup_command: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Left {
    Nothing,
    Rights,
    Account,
}

impl Left {
    pub(crate) fn after_change(
        before: &cluster::Model,
        after: &cluster::Model,
        granted: &Granted,
    ) -> Self {
        let elsewhere = after.server != before.server
            && after.credential_sealed != before.credential_sealed
            && access::authority(after)
                .is_ok_and(|authority| access::same_authority(before, &authority).is_none());
        if !before.own_account {
            Self::Nothing
        } else if !after.own_account || elsewhere {
            Self::Account
        } else if Granted::stored(before).is_ok_and(|former| former.holds_the_rights_of(granted)) {
            Self::Nothing
        } else {
            Self::Rights
        }
    }

    fn after_delete(row: &cluster::Model) -> Self {
        if row.own_account {
            Self::Account
        } else {
            Self::Nothing
        }
    }

    pub(crate) fn cleanup<P>(self, call: &Call<P>, server: &str) -> Result<Cleanup> {
        let (note, command) = match self {
            Self::Nothing => return Ok(Cleanup::default()),
            Self::Rights => (NOTE_RIGHTS, account::cleanup()),
            Self::Account => (
                NOTE_ACCOUNT,
                format!(
                    "{} && kubectl delete namespace {}",
                    account::cleanup(),
                    account::NAMESPACE
                ),
            ),
        };
        let told = call.require::<dyn Texts>()?.text(
            call.principal().lang.as_str(),
            note,
            &json!({ "server": server }),
        );
        Ok(Cleanup {
            notices: vec![told.unwrap_or_else(|| note.to_owned())],
            cleanup_command: vec![command],
        })
    }
}

impl ClusterCreate {
    fn granted(&self) -> Result<Granted> {
        let granted = self.wanted.granted()?;
        let reads = match &self.reads {
            Some(chosen) => chosen.scope(&granted.permitted())?,
            None => Scope::All,
        };
        Ok(Granted { reads, ..granted })
    }
}

impl Connection {
    pub(crate) fn of(row: cluster::Model, granted: &Granted) -> Self {
        Self {
            authority_until: access::authority(&row)
                .ok()
                .and_then(|authority| authority.until()),
            own_account: row.own_account,
            id: row.id,
            name: row.name,
            server: row.server,
            access: row.access,
            scope: Reach::of(&granted.scope),
            namespaces: granted.namespaces(),
            secrets: row.secrets,
            terminal: row.terminal,
            reads: ReadsChoice::of(&granted.reads),
            namespaces_read: row.namespaces_read,
            namespaces_total: row.namespaces_total,
            state: row.state,
            version: row.version,
        }
    }
}

pub(crate) fn manifest() -> FunctionDef {
    function::<Wanted, Manifest>(MANIFEST)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Wanted>| async move {
            let granted = call.params().granted()?;
            Ok(Manifest {
                manifest: account::manifest(
                    granted.rights.account(),
                    &granted.scope,
                    granted.switches(),
                    &[],
                ),
                apply_command: APPLY.to_owned(),
                token_command: account::TOKEN_COMMAND.to_owned(),
            })
        })
}

pub(crate) fn get() -> FunctionDef {
    function::<ClusterPicked, Connection>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<ClusterPicked>| async move {
            let row = cluster::Entity::find_by_id(call.params().id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(missing)?;
            let granted = Granted::stored(&row)?;
            Ok(Connection::of(row, &granted))
        })
}

pub(crate) fn check() -> FunctionDef {
    function::<ClusterCheck, Checked>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<ClusterCheck>| async move {
            refuse_reader(&call, CHECK)?;
            let given = call.params();
            let granted = given.wanted.granted()?;
            examined(&call, given.key.read()?, &granted, given.key.fields()).await
        })
}

pub(crate) fn refuse_reader<P>(call: &Call<P>, function: &str) -> Result<()> {
    if call.principal().scope.admits_write() {
        Ok(())
    } else {
        Err(KeelError::forbidden("keel.error.token_read_only").param("function", function))
    }
}

pub(crate) async fn examined<P>(
    call: &Call<P>,
    Read { contexts, place }: Read,
    granted: &Granted,
    fields: Fields,
) -> Result<Checked> {
    let Some(place) = place else {
        return Ok(Checked {
            server: None,
            contexts,
            checks: Vec::new(),
            found: None,
        });
    };
    let server = place.address.as_str().to_owned();
    let panel = panel(call).await?;
    let (checks, found) = probe::examine(place, panel.as_ref(), granted, fields).await?;
    Ok(Checked {
        server: Some(server),
        contexts,
        checks,
        found,
    })
}

pub(crate) fn create() -> FunctionDef {
    function::<ClusterCreate, Connection>(CREATE)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(
            form("kube.cluster.create.title", "kube.cluster.create.submit")
                .page(
                    "cluster",
                    ["name", "server", "way", "answer", "kubeconfig", "context"],
                )
                .page("rights", ["access", "namespaces", "secrets", "terminal"])
                .note_after(NOTE_PODS)
                .note_tone(NoteTone::Warning)
                .note_if("access != 'view'"),
        )
        .handler(|call: Call<ClusterCreate>| async move {
            let params = call.params();
            let name = named(&params.name)?;
            let granted = params.granted()?;
            let place = params.key.place()?;
            let proof = proven(params.checked.as_ref(), &place)?;
            let sealed = seal(&call, &place)?;
            let tx = call.tx()?;
            refuse_name(tx, &name, None).await?;
            let now = call.require::<dyn Clock>()?.now();
            let row = cluster::ActiveModel {
                id: Set(Id::generate().to_string()),
                name: Set(name.clone()),
                server: Set(place.address.as_str().to_owned()),
                authority: Set(place.authority.pem().to_owned()),
                credential_sealed: Set(Some(sealed)),
                own_account: Set(place.own_account),
                access: Set(granted.rights.as_str().to_owned()),
                namespaces: Set(listed(&granted)),
                secrets: Set(granted.secrets),
                terminal: Set(granted.terminal),
                reads: Set(access::kept(&granted.reads)),
                state: Set(CONNECTED.to_owned()),
                version: Set(Some(proof.version.clone())),
                problems: Set(0),
                seen_at: Set(Some(now)),
                created_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            }
            .insert(tx)
            .await
            .map_err(|error| taken_or(error, &name))?;
            if params.key.server().is_none() {
                tell(&call, CREATE, &row)?;
            }
            Ok(Connection::of(row, &granted))
        })
}

pub(crate) fn access() -> FunctionDef {
    function::<ClusterAccess, Changed>(ACCESS)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .ui(
            form("kube.cluster.access.title", "kube.cluster.access.submit")
                .read(GET)
                .field("namespaces")
                .show_if("scope == 'named'")
                .required_if("scope == 'named'")
                .page(
                    "rights",
                    ["access", "scope", "namespaces", "secrets", "terminal"],
                )
                .note_after(NOTE_PODS)
                .note_tone(NoteTone::Warning)
                .note_if("access != 'view'")
                .page("key", ["way", "answer", "kubeconfig", "context", "server"])
                .hint("kube.cluster.hint.key"),
        )
        .handler(|call: Call<ClusterAccess>| async move {
            let params = call.params();
            let granted = params.wanted.granted()?;
            let tx = call.tx()?;
            let current = cluster::Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            let granted = Granted {
                reads: access::chosen(&current)?,
                ..granted
            };
            let now = call.require::<dyn Clock>()?.now();
            let mut row: cluster::ActiveModel = current.clone().into();
            row.access = Set(granted.rights.as_str().to_owned());
            row.namespaces = Set(listed(&granted));
            row.secrets = Set(granted.secrets);
            row.terminal = Set(granted.terminal);
            if !granted.reads_as(&current) {
                row.namespaces_read = Set(None);
            }
            row.updated_at = Set(now);
            if params.key.is_empty() {
                refuse_move(&params.key, &current)?;
            } else {
                let place = params.key.place()?;
                let proof = proven(params.checked.as_ref(), &place)?;
                row.server = Set(place.address.as_str().to_owned());
                row.authority = Set(place.authority.pem().to_owned());
                row.credential_sealed = Set(Some(seal(&call, &place)?));
                row.own_account = Set(place.own_account);
                row.state = Set(CONNECTED.to_owned());
                row.error = Set(None);
                row.version = Set(Some(proof.version.clone()));
                row.kinds = Set(None);
                row.workloads_read = Set(None);
                row.namespaces_total = Set(None);
                row.namespaces_read = Set(None);
                row.seen_at = Set(Some(now));
            }
            let row = row.update(tx).await?;
            let cleanup =
                Left::after_change(&current, &row, &granted).cleanup(&call, &current.server)?;
            Ok(Changed {
                connection: Connection::of(row, &granted),
                cleanup,
            })
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<ClusterPicked, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<ClusterPicked>| async move {
            let tx = call.tx()?;
            let row = cluster::Entity::find_by_id(call.params().id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            let deleted = row.clone().delete(tx).await?.rows_affected;
            tell(&call, DELETE, &row)?;
            let cleanup = Left::after_delete(&row).cleanup(&call, &row.server)?;
            Ok(Deleted {
                deleted,
                name: row.name,
                cleanup,
            })
        })
}

pub(crate) async fn probe_create(call: Call<Value>) -> Result<Before> {
    let given: ClusterCreate = parsed(&call)?;
    let name = named(&given.name)?;
    given.granted()?;
    refuse_name(call.db(), &name, None).await?;
    checked(&call, &given.key).await
}

pub(crate) async fn probe_access(call: Call<Value>) -> Result<Before> {
    let given: ClusterAccess = parsed(&call)?;
    given.wanted.granted()?;
    let current = cluster::Entity::find_by_id(given.id.as_str())
        .one(call.db())
        .await?
        .ok_or_else(missing)?;
    if given.key.is_empty() {
        refuse_move(&given.key, &current)?;
        return Ok(Before::Proceed);
    }
    checked(&call, &given.key).await
}

async fn checked(call: &Call<Value>, key: &Key) -> Result<Before> {
    let (proof, _) = prove(call, key.place()?, key.fields()).await?;
    Ok(Before::Enrich(json!({ "checked": proof })))
}

pub(crate) async fn prove<P>(
    call: &Call<P>,
    place: Place,
    fields: Fields,
) -> Result<(Proof, Client)> {
    let panel = panel(call).await?;
    probe::prove(place, panel.as_ref(), fields).await
}

pub(crate) fn parsed<P: DeserializeOwned>(call: &Call<Value>) -> Result<P> {
    serde_json::from_value(call.params().clone())
        .map_err(|_| KeelError::validation("keel.error.validation"))
}

async fn panel<P>(call: &Call<P>) -> Result<Option<Address>> {
    address::panel(call.require::<dyn SettingsSource>()?.as_ref(), call.db()).await
}

pub(crate) fn proven<'a>(proof: Option<&'a Proof>, place: &Place) -> Result<&'a Proof> {
    let proof = proof.ok_or_else(|| KeelError::internal(ERROR_UNCHECKED))?;
    if proof.place == place.print() {
        Ok(proof)
    } else {
        Err(KeelError::conflict(ERROR_CHANGED))
    }
}

pub(crate) fn seal<P>(call: &Call<P>, place: &Place) -> Result<String> {
    access::seal(
        &place.credential,
        call.require::<dyn SecretCipher>()?.as_ref(),
    )
}

fn refuse_move(key: &Key, current: &cluster::Model) -> Result<()> {
    match key.server() {
        Some(server) if Address::parse(server)?.as_str() != current.server => {
            Err(KeelError::validation(ERROR_KEY).field("server"))
        }
        _ => Ok(()),
    }
}

pub(crate) fn listed(granted: &Granted) -> Option<Value> {
    match &granted.scope {
        Scope::All => None,
        Scope::Named(_) | Scope::Except(_) => Some(json!(granted.namespaces())),
    }
}

pub(crate) fn named(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(KeelError::validation(ERROR_NAME).field("name"));
    }
    Ok(name.to_owned())
}

pub(crate) async fn refuse_name<C: ConnectionTrait>(
    db: &C,
    name: &str,
    but: Option<&str>,
) -> Result<()> {
    let taken = cluster::Entity::find()
        .filter(cluster::Column::Name.eq(name))
        .one(db)
        .await?;
    match taken {
        Some(row) if but != Some(row.id.as_str()) => Err(exists(name)),
        _ => Ok(()),
    }
}

pub(crate) fn taken_or(error: DbErr, name: &str) -> KeelError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => exists(name),
        _ => error.into(),
    }
}

fn exists(name: &str) -> KeelError {
    KeelError::conflict(ERROR_EXISTS)
        .field("name")
        .param("name", name)
}

pub(crate) fn missing() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

fn tell<P>(call: &Call<P>, function: &str, row: &cluster::Model) -> Result<()> {
    let params = json!({
        "name": row.name,
        "server": row.server,
        "access": row.access,
        "namespaces": row.namespaces,
    });
    record(call, function, &row.id, params)
}

pub(crate) fn record<P>(call: &Call<P>, function: &str, id: &str, params: Value) -> Result<()> {
    let sink = match call.require::<dyn AuditSink>() {
        Ok(sink) => sink,
        Err(absent) => {
            tracing::warn!(
                error = absent.key(),
                function,
                cluster = %params,
                "a cluster was changed and there is no audit to name it"
            );
            return Ok(());
        }
    };
    let event = event(call, function, id, params)?;
    call.after_commit(move |_ctx| async move {
        sink.record(event);
        Ok(())
    });
    Ok(())
}

pub(crate) async fn record_now<P>(
    call: &Call<P>,
    function: &str,
    id: &str,
    params: Value,
) -> Result<()> {
    let unrecorded = |error: KeelError| KeelError::unavailable(ERROR_UNRECORDED).source(error);
    let sink = call.require::<dyn AuditSink>().map_err(unrecorded)?;
    let trail = call.require::<Flush>().map_err(unrecorded)?;
    let event = event(call, function, id, params)?;
    let before = losses(&trail);
    sink.record(event);
    timeout(RECORDING, trail.flush())
        .await
        .map_err(|late| KeelError::unavailable(ERROR_UNRECORDED).source(late))?
        .map_err(unrecorded)?;
    if losses(&trail) == before {
        Ok(())
    } else {
        Err(KeelError::unavailable(ERROR_UNRECORDED))
    }
}

pub(crate) fn record_refused<P>(
    call: &Call<P>,
    function: &str,
    id: &str,
    params: Value,
    refused: &KeelError,
) {
    let recorded = call.require::<dyn AuditSink>().and_then(|sink| {
        sink.record(AuditEvent {
            outcome: AuditOutcome::Failed {
                error: refused.to_call_error(),
            },
            ..event(call, function, id, params)?
        });
        Ok(())
    });
    if let Err(error) = recorded {
        tracing::warn!(function, subject = id, error = %error, "a refusal was not written to the audit");
    }
}

fn losses(trail: &Flush) -> (u64, u64) {
    (trail.dropped(), trail.stripped())
}

fn event<P>(call: &Call<P>, function: &str, id: &str, params: Value) -> Result<AuditEvent> {
    Ok(AuditEvent {
        request_id: call.request_id().to_owned(),
        function: function.to_owned(),
        module: crate::MODULE.id.to_owned(),
        mode: call.mode(),
        principal: call.principal().clone(),
        client: call.client().cloned(),
        subject: Some(id.to_owned()),
        params,
        result: None,
        nodes: Vec::new(),
        outcome: AuditOutcome::Committed,
        at: call.require::<dyn Clock>()?.now(),
        elapsed: Duration::ZERO,
    })
}

fn form(title: &str, submit: &str) -> Form {
    let form = Form::new(title).submit(submit).submit_icon("plug");
    let (account, file) = ("way == 'account'", "way == 'kubeconfig'");
    keyed(form, account, account, file)
}

pub(crate) fn keyed(form: Form, server: &str, account: &str, file: &str) -> Form {
    form.field("server")
        .show_if(server)
        .required_if(server)
        .field("answer")
        .show_if(account)
        .field("kubeconfig")
        .show_if(file)
        .field("context")
        .show_if(file)
}
