use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::prelude::*;
use keel_sdk::schemars::Schema;
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::{
    ActiveModelTrait, DbErr, EntityTrait, QueryFilter, QuerySelect, Set, SqlErr,
};
use keel_sdk::serde_json;
use keel_sdk::system::SecretCipher;
use keel_storage::Step;

use super::copy::{awake, followed, movable};
use super::entity::{ActiveModel, Entity, Model};
use super::files::{self, Present, lay};
use super::given::{Given, Reached, SECRET_MAX, Wanted, is_same_place, word_of};
use super::key;
use super::probe::Reach;
use super::reason::Reason;
use super::seal::{self, Sealed};
use super::{
    CHANGED, CONNECTED, CREATE, EVENT_SAVED, GET, ID_MAX, MANAGE, UPDATE, WORKS, changed_since,
    continuation, found, missing, record, unsealed, whole,
};

const ERROR_RETYPE: &str = "backup.storage.error.retype";
const ERROR_EXISTS: &str = "backup.storage.error.exists";
const ASKED: &str = "encrypt";
const ASKED_ONCE: &str = "encrypt && !keyed";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageCreate",
    rename_all = "camelCase"
)]
struct Create {
    #[serde(flatten)]
    given: Given,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "help": "backup.storage.help.secret_key" }), "minLength" = 1, "maxLength" = SECRET_MAX))]
    secret_key: Secret,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageUpdate",
    rename_all = "camelCase",
    transform = kept
)]
struct Update {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(flatten)]
    given: Given,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "help": "backup.storage.help.kept", "placeholder": "backup.storage.placeholder.kept" }), "maxLength" = SECRET_MAX))]
    secret_key: Option<Secret>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keyed: Option<bool>,
}

fn kept(schema: &mut Schema) {
    for field in ["addressing", "encrypt"] {
        let property = schema.pointer_mut(&format!("/properties/{field}"));
        if let Some(property) = property.and_then(Value::as_object_mut) {
            property.remove("default");
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageKept",
    rename_all = "camelCase"
)]
struct Kept {
    name: String,
    endpoint: String,
    bucket: String,
    prefix: String,
    storage_class: Option<String>,
    access_key: String,
    limit_bytes: Option<i64>,
    encrypt: bool,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageProof",
    rename_all = "camelCase"
)]
struct Proof {
    region: String,
    style: String,
    error: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageConnected",
    rename_all = "camelCase"
)]
struct Connected {
    #[serde(flatten)]
    kept: Kept,
    proof: Proof,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    secret_key: Secret,
    key: Option<seal::Told>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageChanged",
    rename_all = "camelCase"
)]
struct Changed {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    seen: DateTime<Utc>,
    #[serde(flatten)]
    kept: Kept,
    proof: Option<Proof>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    secret_key: Option<Secret>,
    key: Option<seal::Told>,
    #[serde(default)]
    newest: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageSaved",
    rename_all = "camelCase"
)]
pub(super) struct Saved {
    id: String,
    name: String,
}

impl From<Wanted> for Kept {
    fn from(wanted: Wanted) -> Self {
        Self {
            name: wanted.name,
            endpoint: wanted.place.endpoint().to_owned(),
            bucket: wanted.place.bucket().to_owned(),
            prefix: wanted.place.prefix().to_owned(),
            storage_class: wanted.class,
            access_key: wanted.access,
            limit_bytes: wanted.limit_bytes,
            encrypt: wanted.encrypt,
        }
    }
}

pub(super) fn create() -> FunctionDef {
    function::<Create, Saved>(CREATE)
        .kind(Kind::Form)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(form(
            "backup.storage.create.title",
            "backup.storage.submit",
            ASKED,
        ))
        .handler(|call: Call<Create>| async move {
            let principal = continuation(call.principal(), CREATE)?;
            whole(connecting(call, principal)).await
        })
}

async fn connecting(call: Call<Create>, principal: Principal) -> Result<Saved> {
    let params = call.params();
    let secret = params.secret_key.expose().trim();
    let wanted = Wanted::read(&params.given, None)?;
    let password = params.given.first_password(wanted.encrypt)?;
    free(call.db(), &wanted.name, None).await?;
    let (proof, reach) = proven(&call, wanted.reached(secret)?).await?;
    let mut given = serde_json::to_value(Kept::from(wanted))?;
    given["proof"] = json!(proof);
    given["secretKey"] = json!(secret);
    let Some(password) = password else {
        return saved(record(&call, principal, CONNECTED, given).await?);
    };
    let cipher = call.require::<dyn SecretCipher>()?;
    let key = Sealed::fresh(cipher.as_ref(), password).await?;
    given["key"] = key.told();
    let _turn = files::turn().await;
    laid(&call, &reach, &key.key_id, &key.file, Present::Replaced).await?;
    saved(record(&call, principal, CONNECTED, given).await?)
}

pub(super) fn update() -> FunctionDef {
    function::<Update, Saved>(UPDATE)
        .kind(Kind::Form)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .ui(form(
            "backup.storage.update.title",
            "backup.storage.submit_edit",
            ASKED_ONCE,
        )
        .read(GET))
        .handler(|call: Call<Update>| async move {
            let principal = continuation(call.principal(), UPDATE)?;
            whole(updating(call, principal)).await
        })
}

async fn updating(call: Call<Update>, principal: Principal) -> Result<Saved> {
    let params = call.params();
    let new = params
        .secret_key
        .as_ref()
        .map(|secret| secret.expose().trim())
        .filter(|secret| !secret.is_empty());
    let current = found(call.db(), &params.id).await?;
    let wanted = Wanted::read(&params.given, Some(&current))?;
    let is_keyed = current.key_id.is_some();
    let password = if is_keyed {
        params.given.no_password()?
    } else {
        params.given.first_password(wanted.encrypt)?
    };
    if new.is_none() && !wanted.is_where(&current) {
        return Err(retype());
    }
    free(call.db(), &wanted.name, Some(&current.id)).await?;
    let is_moved = !wanted.is_at(&current);
    let newest = if is_moved {
        movable(call.db(), &current.id).await?
    } else {
        None
    };
    let is_resumed = wanted.encrypt && !current.encrypt;
    let is_laying = password.is_some() || is_keyed && (is_moved || is_resumed);
    let is_well = current.state == WORKS && current.error.is_none();
    let is_known = new.is_none() && is_well && wanted.is_as_checked(&current);
    let cipher = call.require::<dyn SecretCipher>()?;
    let proven = if is_known && !is_laying {
        None
    } else {
        let secret = match new {
            Some(new) => Secret::new(new),
            None => unsealed(cipher.as_ref(), &current.secret_sealed)?,
        };
        Some(proven(&call, wanted.reached(secret.expose())?).await?)
    };
    if let (Some(newest), Some((_, reach))) = (&newest, &proven) {
        followed(reach, newest, call.require::<dyn Clock>()?.now()).await?;
    }
    let mut given = serde_json::to_value(Kept::from(wanted))?;
    given["id"] = json!(current.id);
    given["seen"] = json!(current.updated_at);
    given["proof"] = json!(proven.as_ref().map(|(proof, _)| proof));
    given["secretKey"] = json!(new);
    given["newest"] = json!(newest.map(|newest| newest.id));
    let Some((_, reach)) = proven.filter(|_| is_laying) else {
        return saved(record(&call, principal, CHANGED, given).await?);
    };
    let fresh = match password {
        Some(password) => Some(Sealed::fresh(cipher.as_ref(), password).await?),
        None => None,
    };
    let _turn = files::turn().await;
    if found(call.db(), &current.id).await?.updated_at != current.updated_at {
        return Err(changed_since());
    }
    let present = if is_moved {
        Present::Replaced
    } else {
        Present::Kept
    };
    for key in key::all_of(call.db(), &current.id).await? {
        laid(&call, &reach, &key.key_id, &key.file, present).await?;
    }
    if let Some(key) = &fresh {
        laid(&call, &reach, &key.key_id, &key.file, Present::Replaced).await?;
        given["key"] = key.told();
    }
    saved(record(&call, principal, CHANGED, given).await?)
}

pub(super) fn connected() -> FunctionDef {
    function::<Connected, Saved>(CONNECTED)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .internal()
        .handler(|call: Call<Connected>| async move {
            let params = call.params();
            let (kept, proof, key) = (&params.kept, &params.proof, params.key.as_ref());
            let now = call.require::<dyn Clock>()?.now();
            let tx = call.tx()?;
            let row = ActiveModel {
                id: Set(Id::generate().to_string()),
                name: Set(kept.name.clone()),
                endpoint: Set(kept.endpoint.clone()),
                bucket: Set(kept.bucket.clone()),
                prefix: Set(kept.prefix.clone()),
                region: Set(proof.region.clone()),
                style: Set(Some(proof.style.clone())),
                storage_class: Set(kept.storage_class.clone()),
                access_key: Set(kept.access_key.clone()),
                secret_sealed: Set(sealed(&call, &params.secret_key)?),
                limit_bytes: Set(kept.limit_bytes),
                state: Set(WORKS.to_owned()),
                error: Set(proof.error.clone()),
                encrypt: Set(kept.encrypt),
                key_id: Set(key.map(|key| key.key_id.clone())),
                checked_at: Set(now),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(tx)
            .await
            .map_err(|error| taken_or(error, &kept.name))?;
            if let Some(key) = key {
                key.insert(tx, &row.id, now).await?;
            }
            told(&call, row)
        })
}

pub(super) fn changed() -> FunctionDef {
    function::<Changed, Saved>(CHANGED)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .handler(|call: Call<Changed>| async move {
            let params = call.params();
            let kept = &params.kept;
            let tx = call.tx()?;
            let current = Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            if current.updated_at != params.seen {
                return Err(changed_since());
            }
            if params.secret_key.is_none()
                && !is_same_place(&current, &kept.endpoint, &kept.bucket, &kept.access_key)
            {
                return Err(retype());
            }
            let is_moved = current.endpoint != kept.endpoint
                || current.bucket != kept.bucket
                || current.prefix != kept.prefix;
            if is_moved && movable(tx, &current.id).await?.map(|newest| newest.id) != params.newest
            {
                return Err(changed_since());
            }
            let now = call.require::<dyn Clock>()?.now();
            let later = now.max(current.updated_at + Duration::microseconds(1));
            if let Some(key) = &params.key {
                key.insert(tx, &current.id, now).await?;
            }
            let is_back = current.state != WORKS && params.proof.is_some();
            let mut row: ActiveModel = current.into();
            row.name = Set(kept.name.clone());
            row.endpoint = Set(kept.endpoint.clone());
            row.bucket = Set(kept.bucket.clone());
            row.prefix = Set(kept.prefix.clone());
            row.storage_class = Set(kept.storage_class.clone());
            row.access_key = Set(kept.access_key.clone());
            row.limit_bytes = Set(kept.limit_bytes);
            row.encrypt = Set(kept.encrypt);
            row.updated_at = Set(later);
            if let Some(secret) = &params.secret_key {
                row.secret_sealed = Set(sealed(&call, secret)?);
            }
            if let Some(key) = &params.key {
                row.key_id = Set(Some(key.key_id.clone()));
            }
            if let Some(proof) = &params.proof {
                row.region = Set(proof.region.clone());
                row.style = Set(Some(proof.style.clone()));
                row.state = Set(WORKS.to_owned());
                row.error = Set(proof.error.clone());
                row.checked_at = Set(now);
            }
            let row = row
                .update(tx)
                .await
                .map_err(|error| taken_or(error, &kept.name))?;
            if is_back {
                awake(&call, &row.id).await?;
            }
            told(&call, row)
        })
}

async fn proven<P>(call: &Call<P>, reached: Reached) -> Result<(Proof, Reach)> {
    let reach = Reach::of(call, reached);
    let checked = reach.check().await;
    let now = call.require::<dyn Clock>()?.now();
    let error = match &checked.failed {
        None => None,
        Some((step, fault)) => {
            let reason = Reason::of(*step, fault, reach.place(), now);
            if *step != Step::Delete {
                return Err(reason.refusal());
            }
            Some(reason.stored())
        }
    };
    let reach = reach.found(&checked.region, checked.style)?;
    let proof = Proof {
        region: checked.region,
        style: word_of(checked.style).to_owned(),
        error,
    };
    Ok((proof, reach))
}

async fn laid<P>(
    call: &Call<P>,
    reach: &Reach,
    key_id: &str,
    file: &[u8],
    present: Present,
) -> Result<()> {
    let now = call.require::<dyn Clock>()?.now();
    lay(reach, key_id, file, present)
        .await
        .map_err(|unlaid| unlaid.reason(reach.place(), now).refusal())
}

async fn free(db: &Db, name: &str, except: Option<&str>) -> Result<()> {
    let taken = Entity::find()
        .filter(Expr::cust_with_values("lower(name) = lower($1)", [name]))
        .one(db)
        .await?;
    match taken {
        Some(row) if except != Some(row.id.as_str()) => Err(exists(name)),
        _ => Ok(()),
    }
}

pub(super) fn told<P>(call: &Call<P>, row: Model) -> Result<Saved> {
    let saved = Saved {
        id: row.id,
        name: row.name,
    };
    call.emit(EVENT_SAVED, &saved)?;
    Ok(saved)
}

pub(super) fn saved(answer: Value) -> Result<Saved> {
    Ok(serde_json::from_value(answer)?)
}

fn sealed<P>(call: &Call<P>, secret: &Secret) -> Result<String> {
    call.require::<dyn SecretCipher>()?
        .seal(secret.expose().as_bytes())
}

fn retype() -> KeelError {
    KeelError::validation(ERROR_RETYPE).field("secretKey")
}

fn exists(name: &str) -> KeelError {
    KeelError::conflict(ERROR_EXISTS)
        .field("name")
        .param("name", name)
}

fn taken_or(error: DbErr, name: &str) -> KeelError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => exists(name),
        _ => error.into(),
    }
}

fn form(title: &str, submit: &str, asked: &str) -> Form {
    Form::new(title)
        .submit(submit)
        .submit_icon("plug")
        .page(
            "connection",
            [
                "name",
                "endpoint",
                "bucket",
                "folder",
                "accessKey",
                "secretKey",
                "region",
                "addressing",
            ],
        )
        .page("password", ["encrypt", "password", "saved"])
        .note_after("backup.storage.note.password")
        .note_tone(NoteTone::Warning)
        .note_if(asked)
        .note_after("backup.storage.note.open")
        .note_tone(NoteTone::Warning)
        .note_if("!encrypt")
        .page("keeping", ["limitGib", "storageClass"])
        .field("password")
        .show_if(asked)
        .required_if(asked)
        .field("saved")
        .show_if(asked)
}
