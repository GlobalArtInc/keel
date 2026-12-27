use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};
use keel_sdk::system::SecretCipher;

use super::connect::{Saved, saved, told};
use super::entity::{ActiveModel, Entity, Model};
use super::files::{self, Present, Unlaid, answers, lay, put_back};
use super::given::Reached;
use super::key;
use super::probe::Reach;
use super::seal::{self, PASSWORD_MAX, PASSWORD_MIN, Sealed, accepted, opened, wrapped};
use super::{
    ID_MAX, KEY, MANAGE, PASSWORD, Pick, REKEYED, changed_since, continuation, found, missing,
    record, whole, writable,
};

const ERROR_NO_KEY: &str = "backup.storage.error.no_key";
const ERROR_UNRESTORED: &str = "backup.storage.error.unrestored";
const TYPE: &str = "application/octet-stream";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageWhy",
    rename_all = "lowercase"
)]
enum Why {
    #[default]
    Change,
    Leaked,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStoragePassword",
    rename_all = "camelCase"
)]
struct Wanted {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    mode: Why,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "generate": true, "help": "backup.storage.help.password" }), "minLength" = PASSWORD_MIN, "maxLength" = PASSWORD_MAX))]
    password: Secret,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "backup.storage.password.caption.saved" })))]
    saved: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageRekeyed",
    rename_all = "camelCase"
)]
struct Rekeyed {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    seen: DateTime<Utc>,
    files: Vec<Relocked>,
    key: Option<seal::Told>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageKeyFile",
    rename_all = "camelCase"
)]
struct Relocked {
    #[schemars(length(min = 1, max = ID_MAX))]
    key_id: String,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    file: Secret,
}

struct Renewed {
    before: key::Model,
    file: Vec<u8>,
}

impl Renewed {
    fn told(&self) -> Value {
        json!({ "keyId": self.before.key_id, "file": seal::written(&self.file) })
    }
}

pub(super) fn password() -> FunctionDef {
    function::<Wanted, Saved>(PASSWORD)
        .kind(Kind::Form)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .ui(Form::new("backup.storage.password.title")
            .submit("backup.storage.password.submit")
            .submit_icon("key")
            .page("password", ["mode", "password", "saved"])
            .note_after("backup.storage.password.note.change")
            .note_if("mode == 'change'")
            .note_after("backup.storage.password.note.leaked")
            .note_tone(NoteTone::Warning)
            .note_if("mode == 'leaked'")
            .note_after("backup.storage.note.password")
            .note_tone(NoteTone::Warning))
        .handler(|call: Call<Wanted>| async move {
            let principal = continuation(call.principal(), PASSWORD)?;
            whole(changing(call, principal)).await
        })
}

async fn changing(call: Call<Wanted>, principal: Principal) -> Result<Saved> {
    let params = call.params();
    let db = call.db();
    let password = accepted(Some(&params.password), params.saved)?;
    current(db, &found(db, &params.id).await?).await?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let _turn = files::turn().await;
    let row = found(db, &params.id).await?;
    let serving = current(db, &row).await?;
    let reach = Reach::of(&call, Reached::kept(&row, cipher.as_ref())?);
    let now = call.require::<dyn Clock>()?.now();
    answers(&reach, &serving.key_id)
        .await
        .map_err(|unlaid| unlaid.reason(reach.place(), now).error())?;
    let keys = key::all_of(db, &row.id).await?;
    let renewed = renewed(keys, params.mode, cipher.as_ref(), password).await?;
    let fresh = match params.mode {
        Why::Change => None,
        Why::Leaked => Some(Sealed::fresh(cipher.as_ref(), password).await?),
    };
    if let Some(key) = &fresh {
        lay(&reach, &key.key_id, &key.file, Present::Replaced)
            .await
            .map_err(|unlaid| unlaid.reason(reach.place(), now).error())?;
    }
    let broken = relaid(&reach, &renewed).await.err();
    let error = match &broken {
        Some((_, unlaid)) => unlaid.reason(reach.place(), now).error(),
        None => {
            let given = json!({
                "id": row.id,
                "seen": row.updated_at,
                "files": renewed.iter().map(Renewed::told).collect::<Vec<_>>(),
                "key": fresh.as_ref().map(Sealed::told),
            });
            match record(&call, principal, REKEYED, given).await {
                Ok(answer) => return saved(answer),
                Err(error) => error,
            }
        }
    };
    if restored(db, &reach, &row.id, &renewed, broken.as_ref()).await {
        Err(error)
    } else {
        Err(KeelError::unavailable(ERROR_UNRESTORED).source(error))
    }
}

async fn renewed(
    keys: Vec<key::Model>,
    mode: Why,
    cipher: &dyn SecretCipher,
    password: &Secret,
) -> Result<Vec<Renewed>> {
    let mut renewed = Vec::with_capacity(keys.len());
    for before in keys {
        match opened(cipher, &before.identity_sealed) {
            Ok(identity) => {
                let file = wrapped(&identity, password).await?;
                renewed.push(Renewed { before, file });
            }
            Err(error) if mode == Why::Leaked => {
                tracing::warn!(key = %before.key_id, error = %error, "an unreadable key keeps its password");
            }
            Err(error) => return Err(error),
        }
    }
    Ok(renewed)
}

async fn relaid(reach: &Reach, renewed: &[Renewed]) -> Result<(), (usize, Unlaid)> {
    for (index, key) in renewed.iter().enumerate() {
        lay(reach, &key.before.key_id, &key.file, Present::Replaced)
            .await
            .map_err(|unlaid| (index, unlaid))?;
    }
    Ok(())
}

async fn restored(
    db: &Db,
    reach: &Reach,
    storage_id: &str,
    renewed: &[Renewed],
    broken: Option<&(usize, Unlaid)>,
) -> bool {
    let kept = key::all_of(db, storage_id).await.unwrap_or_else(|error| {
        tracing::warn!(storage = storage_id, error = %error, "reading the key files to put back");
        Vec::new()
    });
    let begun = broken.map_or(renewed.len(), |(index, _)| index + 1);
    let mut is_restored = true;
    for (index, Renewed { before, .. }) in renewed.iter().enumerate().take(begun) {
        let unlaid = broken
            .filter(|(at, _)| *at == index)
            .map(|(_, unlaid)| unlaid);
        let file = kept
            .iter()
            .find(|key| key.key_id == before.key_id)
            .map_or(&before.file, |key| &key.file);
        if let Err(fault) = put_back(reach, &before.key_id, file, unlaid).await {
            tracing::error!(
                storage = storage_id,
                key = %before.key_id,
                error = %fault,
                "the storage may hold a key file under a password that was not kept"
            );
            is_restored = false;
        }
    }
    is_restored
}

async fn current(db: &Db, row: &Model) -> Result<key::Model> {
    let key_id = row
        .key_id
        .as_deref()
        .ok_or_else(|| KeelError::conflict(ERROR_NO_KEY))?;
    key::found(db, key_id)
        .await?
        .ok_or_else(|| KeelError::conflict(ERROR_NO_KEY))
}

pub(super) fn rekeyed() -> FunctionDef {
    function::<Rekeyed, Saved>(REKEYED)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .handler(|call: Call<Rekeyed>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let row = Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            if row.updated_at != params.seen {
                return Err(changed_since());
            }
            let now = call.require::<dyn Clock>()?.now();
            let later = now.max(row.updated_at + Duration::microseconds(1));
            let serving = current(tx, &row).await?;
            for relocked in &params.files {
                let file = seal::read(&relocked.file)?;
                if !key::relock(tx, &row.id, &relocked.key_id, file).await? {
                    return Err(changed_since());
                }
            }
            let mut row: ActiveModel = row.into();
            if let Some(key) = &params.key {
                key.insert(tx, &params.id, now).await?;
                let mut retired: key::ActiveModel = serving.into();
                retired.retired_at = Set(Some(now));
                retired.update(tx).await?;
                row.key_id = Set(Some(key.key_id.clone()));
            }
            row.updated_at = Set(later);
            told(&call, row.update(tx).await?)
        })
}

pub(super) fn key() -> FunctionDef {
    function::<Pick, DownloadFile>(KEY)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .download(|call: Call<Pick>| async move {
            writable(call.principal(), KEY)?;
            let row = found(call.db(), &call.params().id).await?;
            let key = current(call.db(), &row).await?;
            let name = format!("keel-copies-{}.age", key.key_id);
            Ok(Download::bytes(name, TYPE, key.file).into())
        })
}
