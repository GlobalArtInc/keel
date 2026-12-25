use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbErr, EntityTrait, ModelTrait, QueryFilter,
    QuerySelect, Set, SqlErr,
};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::{AuditEvent, AuditOutcome, AuditSink, CallExt, SecretCipher};
use keel::types::NoteTone;
use keel_kube_client::account;

use crate::access::{self, Granted};
use crate::address::{self, Address};
use crate::cluster;
use crate::given::{ContextRow, Key, Place, Read, Wanted};
use crate::probe::{self, CheckRow, Found, Proof};

pub(crate) const MANIFEST: &str = "kube.cluster.manifest";
pub(crate) const CHECK: &str = "kube.cluster.check";
pub(crate) const CREATE: &str = "kube.cluster.create";
pub(crate) const ACCESS: &str = "kube.cluster.access";
pub(crate) const DELETE: &str = "kube.cluster.delete";
const MANAGE: &str = "kube.cluster.manage";
const APPLY: &str = "kubectl apply -f keel-access.yaml";
const CONNECTED: &str = "connected";
const NAME_MAX: usize = 64;
const ID_MAX: usize = 64;
const NOTE_PODS: &str = "kube.cluster.note.pods";
const ERROR_NAME: &str = "kube.cluster.error.name";
const ERROR_EXISTS: &str = "kube.cluster.error.exists";
const ERROR_MISSING: &str = "kube.cluster.error.missing";
const ERROR_KEY: &str = "kube.cluster.error.key";
const ERROR_CHANGED: &str = "kube.cluster.error.changed";
const ERROR_UNCHECKED: &str = "kube.cluster.error.unchecked";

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
struct Checked {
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
    wanted: Wanted,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    checked: Option<Proof>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct ClusterDelete {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterConnection",
    rename_all = "camelCase"
)]
struct Connection {
    id: String,
    name: String,
    server: String,
    access: String,
    namespaces: Vec<String>,
    secrets: bool,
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
    cleanup_command: String,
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
    cleanup_command: String,
}

impl Connection {
    fn of(row: cluster::Model, granted: &Granted) -> Self {
        Self {
            id: row.id,
            name: row.name,
            server: row.server,
            access: row.access,
            namespaces: granted.namespaces(),
            secrets: row.secrets,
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
                    granted.secrets,
                ),
                apply_command: APPLY.to_owned(),
                token_command: account::TOKEN_COMMAND.to_owned(),
            })
        })
}

pub(crate) fn check() -> FunctionDef {
    function::<ClusterCheck, Checked>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<ClusterCheck>| async move {
            if !call.principal().scope.admits_write() {
                return Err(
                    KeelError::forbidden("keel.error.token_read_only").param("function", CHECK)
                );
            }
            let given = call.params();
            let granted = given.wanted.granted()?;
            let Read { contexts, place } = given.key.read(None)?;
            let Some(place) = place else {
                return Ok(Checked {
                    contexts,
                    checks: Vec::new(),
                    found: None,
                });
            };
            let panel = panel(&call).await?;
            let (checks, found) =
                probe::examine(place, panel.as_ref(), &granted, given.key.field()).await?;
            Ok(Checked {
                contexts,
                checks,
                found,
            })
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
                .page("rights", ["access", "namespaces", "secrets"])
                .note_after(NOTE_PODS)
                .note_tone(NoteTone::Warning)
                .note_if("access != 'view'"),
        )
        .handler(|call: Call<ClusterCreate>| async move {
            let params = call.params();
            let name = named(&params.name)?;
            let granted = params.wanted.granted()?;
            let place = params.key.place(None)?;
            let proof = proven(params.checked.as_ref(), &place)?;
            let sealed = seal(&call, &place)?;
            let tx = call.tx()?;
            refuse_name(tx, &name).await?;
            let now = call.require::<dyn Clock>()?.now();
            let row = cluster::ActiveModel {
                id: Set(Id::generate().to_string()),
                name: Set(name.clone()),
                server: Set(place.address.as_str().to_owned()),
                authority: Set(place.authority.pem().to_owned()),
                credential_sealed: Set(Some(sealed)),
                access: Set(granted.rights.as_str().to_owned()),
                namespaces: Set(listed(&granted)),
                secrets: Set(granted.secrets),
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
                .page("rights", ["access", "namespaces", "secrets"])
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
            let now = call.require::<dyn Clock>()?.now();
            let mut row: cluster::ActiveModel = current.clone().into();
            row.access = Set(granted.rights.as_str().to_owned());
            row.namespaces = Set(listed(&granted));
            row.secrets = Set(granted.secrets);
            row.updated_at = Set(now);
            if params.key.is_empty() {
                refuse_move(&params.key, &current)?;
            } else {
                let place = params.key.place(Some(&current.server))?;
                let proof = proven(params.checked.as_ref(), &place)?;
                row.server = Set(place.address.as_str().to_owned());
                row.authority = Set(place.authority.pem().to_owned());
                row.credential_sealed = Set(Some(seal(&call, &place)?));
                row.state = Set(CONNECTED.to_owned());
                row.error = Set(None);
                row.version = Set(Some(proof.version.clone()));
                row.seen_at = Set(Some(now));
            }
            Ok(Changed {
                connection: Connection::of(row.update(tx).await?, &granted),
                cleanup_command: account::cleanup(),
            })
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<ClusterDelete, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<ClusterDelete>| async move {
            let tx = call.tx()?;
            let row = cluster::Entity::find_by_id(call.params().id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            let deleted = row.clone().delete(tx).await?.rows_affected;
            tell(&call, &row)?;
            Ok(Deleted {
                deleted,
                name: row.name,
                cleanup_command: format!(
                    "{} && kubectl delete namespace {}",
                    account::cleanup(),
                    account::NAMESPACE
                ),
            })
        })
}

pub(crate) async fn probe_create(call: Call<Value>) -> Result<Before> {
    let given: ClusterCreate = parsed(&call)?;
    let name = named(&given.name)?;
    given.wanted.granted()?;
    if given.key.server().is_none() {
        return Err(KeelError::validation(ERROR_MISSING).field("server"));
    }
    refuse_name(call.db(), &name).await?;
    prove(&call, &given.key, None).await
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
    prove(&call, &given.key, Some(&current.server)).await
}

async fn prove(call: &Call<Value>, key: &Key, known: Option<&str>) -> Result<Before> {
    let place = key.place(known)?;
    let panel = panel(call).await?;
    let proof = probe::prove(place, panel.as_ref(), key.field()).await?;
    Ok(Before::Enrich(json!({ "checked": proof })))
}

fn parsed<P: DeserializeOwned>(call: &Call<Value>) -> Result<P> {
    serde_json::from_value(call.params().clone())
        .map_err(|_| KeelError::validation("keel.error.validation"))
}

async fn panel<P>(call: &Call<P>) -> Result<Option<Address>> {
    address::panel(call.require::<dyn SettingsSource>()?.as_ref(), call.db()).await
}

fn proven<'a>(proof: Option<&'a Proof>, place: &Place) -> Result<&'a Proof> {
    let proof = proof.ok_or_else(|| KeelError::internal(ERROR_UNCHECKED))?;
    if proof.place == place.print() {
        Ok(proof)
    } else {
        Err(KeelError::conflict(ERROR_CHANGED))
    }
}

fn seal<P>(call: &Call<P>, place: &Place) -> Result<String> {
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

fn listed(granted: &Granted) -> Option<Value> {
    let names = granted.namespaces();
    (!names.is_empty()).then(|| json!(names))
}

fn named(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(KeelError::validation(ERROR_NAME).field("name"));
    }
    Ok(name.to_owned())
}

async fn refuse_name<C: ConnectionTrait>(db: &C, name: &str) -> Result<()> {
    let taken = cluster::Entity::find()
        .filter(cluster::Column::Name.eq(name))
        .one(db)
        .await?;
    match taken {
        Some(_) => Err(exists(name)),
        None => Ok(()),
    }
}

fn taken_or(error: DbErr, name: &str) -> KeelError {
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

fn missing() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

fn tell(call: &Call<ClusterDelete>, row: &cluster::Model) -> Result<()> {
    let params = json!({
        "name": row.name,
        "server": row.server,
        "access": row.access,
        "namespaces": row.namespaces,
    });
    let sink = match call.require::<dyn AuditSink>() {
        Ok(sink) => sink,
        Err(absent) => {
            tracing::warn!(
                error = absent.key(),
                cluster = %params,
                "a cluster was disconnected and there is no audit to name it"
            );
            return Ok(());
        }
    };
    let event = AuditEvent {
        request_id: call.request_id().to_owned(),
        function: DELETE.to_owned(),
        module: crate::MODULE.id.to_owned(),
        mode: call.mode(),
        principal: call.principal().clone(),
        client: call.client().cloned(),
        subject: Some(row.id.clone()),
        params,
        result: None,
        outcome: AuditOutcome::Committed,
        at: call.require::<dyn Clock>()?.now(),
        elapsed: Duration::ZERO,
    };
    call.after_commit(move |_ctx| async move {
        sink.record(event);
        Ok(())
    });
    Ok(())
}

fn form(title: &str, submit: &str) -> Form {
    Form::new(title)
        .submit(submit)
        .submit_icon("plug")
        .field("answer")
        .show_if("way == 'account'")
        .field("kubeconfig")
        .show_if("way == 'kubeconfig'")
        .field("context")
        .show_if("way == 'kubeconfig'")
}
