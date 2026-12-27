use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};
use keel_sdk::system::SecretCipher;

use super::connect::{Saved, saved, told};
use super::entity::{ActiveModel, Entity, Model};
use super::files::{self, FILES, Present, answers, lay, put_back};
use super::given::Reached;
use super::key;
use super::probe::Reach;
use super::seal::{self, PASSWORD_MAX, PASSWORD_MIN, Sealed, accepted};
use super::{
    ID_MAX, KEY, MANAGE, PASSWORD, Pick, REKEYED, changed_since, continuation, found, missing,
    record, whole,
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
    key: seal::Told,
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
    let password = accepted(Some(&params.password), params.saved)?;
    current(call.db(), &found(call.db(), &params.id).await?).await?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let _turn = files::turn().await;
    let row = found(call.db(), &params.id).await?;
    let before = current(call.db(), &row).await?;
    let reach = Reach::of(&call, Reached::kept(&row, cipher.as_ref())?);
    let now = call.require::<dyn Clock>()?.now();
    answers(&reach, &before.key_id)
        .await
        .map_err(|unlaid| unlaid.reason(reach.place(), now).error())?;
    let key = match params.mode {
        Why::Change => Sealed::again(&before, cipher.as_ref(), password).await?,
        Why::Leaked => Sealed::fresh(cipher.as_ref(), password).await?,
    };
    let laid = lay(&reach, &key.key_id, &key.file, Present::Replaced).await;
    let (error, touched) = match laid {
        Ok(()) => {
            let given = json!({ "id": row.id, "seen": row.updated_at, "key": key.told() });
            match record(&call, principal, REKEYED, given).await {
                Ok(answer) => return saved(answer),
                Err(error) => (error, FILES),
            }
        }
        Err(unlaid) => (unlaid.reason(reach.place(), now).error(), unlaid.touched),
    };
    if params.mode == Why::Change {
        restored(call.db(), &reach, &before, touched).await?;
    }
    Err(error)
}

async fn restored(db: &Db, reach: &Reach, before: &key::Model, touched: usize) -> Result<()> {
    let kept = key::found(db, &before.key_id).await.unwrap_or_else(|error| {
        tracing::warn!(key = %before.key_id, error = %error, "reading the key file to put back");
        None
    });
    let file = kept.map_or_else(|| before.file.clone(), |kept| kept.file);
    put_back(reach, &before.key_id, &file, touched)
        .await
        .map_err(|fault| {
            tracing::error!(
                storage = %before.storage_id,
                key = %before.key_id,
                error = %fault,
                "the storage may hold a key file under a password that was not kept"
            );
            KeelError::unavailable(ERROR_UNRESTORED).source(fault)
        })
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
            let before = current(tx, &row).await?;
            let is_same = before.key_id == params.key.key_id;
            let mut key: key::ActiveModel = before.into();
            if is_same {
                key.file = Set(params.key.file()?);
            } else {
                key.retired_at = Set(Some(now));
                params.key.insert(tx, &row.id, now).await?;
            }
            key.update(tx).await?;
            let mut row: ActiveModel = row.into();
            row.key_id = Set(Some(params.key.key_id.clone()));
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
            let row = found(call.db(), &call.params().id).await?;
            let key = current(call.db(), &row).await?;
            let name = format!("keel-copies-{}.age", key.key_id);
            Ok(Download::bytes(name, TYPE, key.file).into())
        })
}
