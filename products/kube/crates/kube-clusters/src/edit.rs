use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, ConnectionTrait, EntityTrait, QuerySelect, Set};
use keel::sdk::system::SecretCipher;
use keel::sdk::tokio::time::Instant;
use keel::types::NoteTone;
use sha2::{Digest as _, Sha256};

use crate::access::{self, Granted};
use crate::api::Clusters;
use crate::connect::{
    self, APPLY, CONNECTED, Checked, Cleanup, Connection, ERROR_CHANGED, ERROR_UNCHECKED, GET,
    ID_MAX, Left, MANAGE, NAME_MAX, NOTE_PODS, listed, missing, named, proven, refuse_name,
    taken_or,
};
use crate::given::{Draft, ReadsChoice};
use crate::probe::{PROOF, Proof};
use crate::rights::Drawn;
use crate::{cluster, store};

pub(crate) const EDIT: &str = "kube.cluster.edit";
pub(crate) const CHECK: &str = "kube.cluster.edit.check";
const EDITED: &str = "kube.cluster.edited";
const READS: &str = "reads";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct ClusterEdit {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-ui" = json!({ "help": "kube.cluster.help.name" })))]
    name: String,
    #[serde(flatten)]
    draft: Draft,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    seen: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    checked: Option<Proof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    drawn: Option<Drawn>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct ClusterEditCheck {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(flatten)]
    draft: Draft,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterEdited",
    rename_all = "camelCase"
)]
struct Edited {
    #[serde(flatten)]
    connection: Connection,
    #[serde(flatten)]
    cleanup: Cleanup,
    manifest: Option<String>,
    apply_command: Option<String>,
    custom_known: Option<bool>,
}

pub(crate) fn edit() -> FunctionDef {
    let by_answer = "key == 'new' && way == 'account'";
    let by_file = "key == 'new' && way == 'kubeconfig'";
    let form = Form::new("kube.cluster.edit.title")
        .submit("kube.cluster.edit.submit")
        .submit_icon("save")
        .read(GET);
    function::<ClusterEdit, Edited>(EDIT)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .ui(connect::keyed(
            form,
            "key == 'keep' || way == 'account'",
            by_answer,
            by_file,
        )
        .field("answer")
        .required_if(by_answer)
        .field("kubeconfig")
        .required_if(by_file)
        .field("way")
        .show_if("key == 'new'")
        .field("certificate")
        .show_if("authority == 'new'")
        .required_if("authority == 'new'")
        .field("namespaces")
        .show_if("scope == 'named'")
        .required_if("scope == 'named'")
        .page(
            "cluster",
            [
                "name",
                "server",
                "authority",
                "certificate",
                "key",
                "way",
                "answer",
                "kubeconfig",
                "context",
            ],
        )
        .page(
            "rights",
            ["access", "scope", "namespaces", "secrets", "terminal"],
        )
        .note_after(NOTE_PODS)
        .note_tone(NoteTone::Warning)
        .note_if("access != 'view'"))
        .handler(|call: Call<ClusterEdit>| async move {
            let params = call.params();
            let name = named(&params.name)?;
            let tx = call.tx()?;
            let current = cluster::Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            let seen = params
                .seen
                .as_deref()
                .ok_or_else(|| KeelError::internal(ERROR_UNCHECKED))?;
            if seen != print(&current) {
                return Err(KeelError::conflict(ERROR_CHANGED));
            }
            let granted = params.draft.granted(&current)?;
            refuse_name(tx, &name, Some(&current.id)).await?;
            let now = call.require::<dyn Clock>()?.now();
            let mut row: cluster::ActiveModel = current.clone().into();
            row.name = Set(name.clone());
            row.access = Set(granted.rights.as_str().to_owned());
            row.namespaces = Set(listed(&granted));
            row.secrets = Set(granted.secrets);
            row.terminal = Set(granted.terminal);
            if !granted.reads_as(&current) {
                row.namespaces_read = Set(None);
            }
            if access::chosen(&current).as_ref() != Ok(&granted.reads) {
                row.reads = Set(access::kept(&granted.reads));
                row.workloads_read = Set(None);
            }
            row.updated_at = Set(now);
            if params.draft.touches(&current)? {
                let cipher = call.require::<dyn SecretCipher>()?;
                let place = params.draft.place(&current, cipher.as_ref())?;
                let proof = proven(params.checked.as_ref(), &place)?;
                row.server = Set(place.address.as_str().to_owned());
                row.authority = Set(place.authority.pem().to_owned());
                if params.draft.renews_the_key() {
                    row.credential_sealed = Set(Some(connect::seal(&call, &place)?));
                    row.own_account = Set(place.own_account);
                }
                row.state = Set(CONNECTED.to_owned());
                row.error = Set(None);
                row.version = Set(Some(proof.version.clone()));
                row.kinds = Set(None);
                row.workloads_read = Set(None);
                row.namespaces_total = Set(None);
                row.namespaces_read = Set(None);
                row.seen_at = Set(Some(now));
            }
            let row = row
                .update(tx)
                .await
                .map_err(|error| taken_or(error, &name))?;
            let row = store::narrowed(tx, row).await?;
            announce(&call, &current, &row)?;
            let left = Left::after_change(&current, &row, &granted);
            let server = if left == Left::Rights {
                &row.server
            } else {
                &current.server
            };
            let cleanup = left.cleanup(&call, server)?;
            let drawn = (row.own_account && !holds(&current, &granted)).then(|| {
                params
                    .drawn
                    .clone()
                    .unwrap_or_else(|| Drawn::without_custom(&granted))
            });
            Ok(Edited {
                connection: Connection::of(row, &granted),
                cleanup,
                apply_command: drawn.is_some().then(|| APPLY.to_owned()),
                custom_known: drawn.as_ref().map(|drawn| drawn.custom_known),
                manifest: drawn.map(|drawn| drawn.manifest),
            })
        })
}

pub(crate) fn check() -> FunctionDef {
    function::<ClusterEditCheck, Checked>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<ClusterEditCheck>| async move {
            connect::refuse_reader(&call, CHECK)?;
            let ClusterEditCheck { id, draft } = call.params();
            let current = stored(call.db(), id).await?;
            let granted = draft.granted(&current)?;
            let cipher = call.require::<dyn SecretCipher>()?;
            let read = draft.read(&current, cipher.as_ref())?;
            if !draft.renews_the_key()
                && draft.touches(&current)?
                && let Some(place) = &read.place
            {
                let params = json!({
                    "name": current.name,
                    "server": place.address.as_str(),
                    "from": { "name": current.name, "server": current.server },
                });
                connect::record_now(&call, CHECK, &current.id, params).await?;
            }
            connect::examined(&call, read, &granted, draft.fields()).await
        })
}

pub(crate) async fn probe(call: Call<Value>) -> Result<Before> {
    let until = Instant::now() + PROOF;
    let given: ClusterEdit = connect::parsed(&call)?;
    let name = named(&given.name)?;
    let current = stored(call.db(), &given.id).await?;
    let granted = given.draft.granted(&current)?;
    refuse_name(call.db(), &name, Some(&current.id)).await?;
    let seen = print(&current);
    let redrawn = !holds(&current, &granted);
    if !given.draft.touches(&current)? {
        if !(redrawn && current.own_account) {
            return Ok(Before::Enrich(json!({ "seen": seen })));
        }
        let clusters = call.require::<dyn Clusters>()?;
        let drawn = Drawn::read(clusters.as_ref(), call.db(), &current.id, &granted, until).await?;
        return Ok(Before::Enrich(json!({ "seen": seen, "drawn": drawn })));
    }
    let cipher = call.require::<dyn SecretCipher>()?;
    let place = given.draft.place(&current, cipher.as_ref())?;
    let own_account = place.own_account;
    let (proof, client) = connect::prove(&call, place, given.draft.fields()).await?;
    if !(redrawn && own_account) {
        return Ok(Before::Enrich(json!({ "seen": seen, "checked": proof })));
    }
    let drawn = Drawn::asked(&client, &current.id, &granted, until).await;
    Ok(Before::Enrich(
        json!({ "seen": seen, "checked": proof, "drawn": drawn }),
    ))
}

fn holds(row: &cluster::Model, granted: &Granted) -> bool {
    Granted::stored(row).is_ok_and(|former| former.holds_the_rights_of(granted))
}

async fn stored<C: ConnectionTrait>(db: &C, id: &str) -> Result<cluster::Model> {
    cluster::Entity::find_by_id(id)
        .one(db)
        .await?
        .ok_or_else(missing)
}

fn print(row: &cluster::Model) -> String {
    let seen = json!([row.id, row.server, row.authority, row.credential_sealed]);
    Sha256::digest(seen.to_string().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn told(row: &cluster::Model) -> Value {
    access::chosen(row).map_or_else(|_| json!(row.reads), |reads| json!(ReadsChoice::of(&reads)))
}

fn announce<P>(call: &Call<P>, before: &cluster::Model, after: &cluster::Model) -> Result<()> {
    let changed: Vec<&str> = [
        ("name", before.name != after.name),
        ("server", before.server != after.server),
        ("authority", before.authority != after.authority),
        ("key", before.credential_sealed != after.credential_sealed),
        ("access", before.access != after.access),
        ("namespaces", before.namespaces != after.namespaces),
        ("secrets", before.secrets != after.secrets),
        ("terminal", before.terminal != after.terminal),
        (READS, before.reads != after.reads),
    ]
    .into_iter()
    .filter(|(_, differs)| *differs)
    .map(|(field, _)| field)
    .collect();
    if changed.is_empty() {
        return Ok(());
    }
    let mut from = json!({ "name": before.name, "server": before.server });
    if changed.contains(&READS) {
        from[READS] = told(before);
    }
    let reads = told(after);
    call.emit(
        EDITED,
        &json!({
            "id": after.id,
            "name": after.name,
            "server": after.server,
            "reads": reads,
            "changed": changed,
            "from": from,
        }),
    )?;
    connect::record(
        call,
        EDIT,
        &after.id,
        json!({
            "name": after.name,
            "server": after.server,
            "access": after.access,
            "namespaces": after.namespaces,
            "reads": reads,
            "changed": changed,
            "from": from,
        }),
    )
}
