use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, EntityTrait, PaginatorTrait,
    QueryFilter, QuerySelect, Set,
};
use keel::sdk::system::SecretCipher;
use keel_registry::{FileFault, Invalid, Login};

use crate::address::{Address, URL_MAX, Unfit};
use crate::api::{ChartFiles, Network};
use crate::entity::{chart, repository};
use crate::keep::unsealed;
use crate::reader::Reader;

pub(crate) const CREATE: &str = "kube.chart.repository.create";
pub(crate) const EDIT: &str = "kube.chart.repository.edit";
pub(crate) const DELETE: &str = "kube.chart.repository.delete";
pub(crate) const REFRESH: &str = "kube.chart.repository.refresh";
pub(crate) const MANAGE: &str = "kube.chart.manage";
const GET: &str = "kube.chart.repository.get";
const SUBMIT_CREATE: &str = "kube.chart.repository.create.submit";
const SUBMIT_EDIT: &str = "kube.chart.repository.edit.submit";
const ERROR_NAME: &str = "kube.chart.repository.error.name";
const ERROR_NAME_TAKEN: &str = "kube.chart.repository.error.name_taken";
const ERROR_OCI: &str = "kube.chart.repository.error.oci";
const ERROR_URL: &str = "kube.chart.repository.error.url";
const ERROR_CREDENTIALS: &str = "kube.chart.repository.error.credentials";
const ERROR_URL_TAKEN: &str = "kube.chart.repository.error.url_taken";
const ERROR_FORBIDDEN: &str = "kube.chart.repository.error.forbidden";
const ERROR_LOGIN: &str = "kube.chart.repository.error.login";
const ERROR_PASSWORD: &str = "kube.chart.repository.error.password";
const ERROR_RETYPE: &str = "kube.chart.repository.error.retype";
const ERROR_FULL: &str = "kube.chart.repository.error.full";
const SERIALISE: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('kube_chart_repository', 0))";
const NEW: &str = "new";
const OCI: &str = "oci";
const REPOSITORIES: u64 = 20;
const NAME_MAX: usize = 64;
const LOGIN_MAX: usize = 255;
const PASSWORD_MAX: usize = 16 << 10;
const MAX_BATCH: usize = 100;
pub(crate) const ID_MAX: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ChartRepositoryKind",
    rename_all = "lowercase"
)]
enum RepositoryKind {
    Index,
    Oci,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ChartRepositoryCreate")]
struct RepositoryCreate {
    #[schemars(length(min = 1, max = NAME_MAX))]
    name: String,
    kind: RepositoryKind,
    #[schemars(url, length(min = 1, max = URL_MAX), extend("x-ui" = json!({ "placeholder": "kube.chart.repository.placeholder.url", "help": "kube.chart.repository.help.url" })))]
    url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = LOGIN_MAX), extend("x-ui" = json!({ "help": "kube.chart.repository.help.login" })))]
    login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "help": "kube.chart.repository.help.password" }), "maxLength" = PASSWORD_MAX))]
    password: Option<Secret>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ChartRepositoryEdit")]
struct RepositoryEdit {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = NAME_MAX))]
    name: String,
    #[schemars(url, length(min = 1, max = URL_MAX), extend("x-ui" = json!({ "placeholder": "kube.chart.repository.placeholder.url", "help": "kube.chart.repository.help.url" })))]
    url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = LOGIN_MAX), extend("x-ui" = json!({ "help": "kube.chart.repository.help.login" })))]
    login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "help": "kube.chart.repository.help.kept" }), "maxLength" = PASSWORD_MAX))]
    password: Option<Secret>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ChartRepositoryPick")]
pub(crate) struct RepositoryPick {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ChartRepositoryBatch")]
struct RepositoryBatch {
    #[schemars(length(min = 1, max = MAX_BATCH))]
    ids: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ChartRepositorySaved")]
struct Saved {
    id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ChartRepositoryDeleted")]
struct Deleted {
    deleted: u64,
}

struct Wanted<'a> {
    name: &'a str,
    address: Address,
    login: Option<&'a str>,
    password: Option<&'a str>,
}

impl<'a> Wanted<'a> {
    fn read(
        name: &'a str,
        url: &str,
        login: Option<&'a String>,
        password: Option<&'a Secret>,
    ) -> Result<Self> {
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(KeelError::validation(ERROR_NAME).field("name"));
        }
        let address = address_in(url)?;
        let login = login
            .map(|login| login.trim())
            .filter(|login| !login.is_empty());
        let password = password
            .map(Secret::expose)
            .filter(|password| !password.is_empty());
        if login.is_none() && password.is_some() {
            return Err(KeelError::validation(ERROR_LOGIN).field("login"));
        }
        Ok(Self {
            name,
            address,
            login,
            password,
        })
    }

    fn sealed(&self, cipher: &dyn SecretCipher) -> Result<Option<String>> {
        let Some(user) = self.login else {
            return Ok(None);
        };
        let password = self
            .password
            .ok_or_else(|| KeelError::validation(ERROR_PASSWORD).field("password"))?;
        let login = Login::new(user, password).map_err(unfit)?;
        cipher.seal(login.password().as_bytes()).map(Some)
    }

    fn sealed_or_kept(
        &self,
        row: &repository::Model,
        cipher: &dyn SecretCipher,
    ) -> Result<Option<String>> {
        let (Some(user), None, Some(kept)) =
            (self.login, self.password, row.password_sealed.as_deref())
        else {
            return self.sealed(cipher);
        };
        let retype = || KeelError::validation(ERROR_RETYPE).field("password");
        let is_same_place =
            Address::parse(&row.url).is_ok_and(|former| former.origin() == self.address.origin());
        if !is_same_place {
            return Err(retype());
        }
        let password = unsealed(cipher, kept).ok_or_else(retype)?;
        Login::new(user, password.expose()).map_err(unfit)?;
        Ok(Some(kept.to_owned()))
    }
}

pub(crate) async fn judge(call: Call<Value>) -> Result<Before> {
    let given = |name: &str| call.params().get(name).and_then(Value::as_str);
    if given("kind") == Some(OCI) {
        return Err(not_yet());
    }
    let address = address_in(given("url").unwrap_or_default())?;
    let index = address.index();
    let judged = match call.require::<dyn ChartFiles>() {
        Ok(files) => files.admits(&index).await,
        Err(_) => Network.admits(&index).await,
    };
    match judged {
        Err(FileFault::Address) => Err(KeelError::validation(ERROR_URL).field("url")),
        Err(FileFault::Forbidden) => Err(KeelError::validation(ERROR_FORBIDDEN).field("url")),
        _ => Ok(Before::Proceed),
    }
}

pub(crate) fn create() -> FunctionDef {
    function::<RepositoryCreate, Saved>(CREATE)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(Form::new("kube.chart.repository.create.title")
            .submit(SUBMIT_CREATE)
            .submit_icon("plus")
            .page("main", ["name", "kind", "url", "login", "password"]))
        .handler(|call: Call<RepositoryCreate>| async move {
            let params = call.params();
            if params.kind == RepositoryKind::Oci {
                return Err(not_yet());
            }
            let wanted = Wanted::read(
                &params.name,
                &params.url,
                params.login.as_ref(),
                params.password.as_ref(),
            )?;
            let sealed = wanted.sealed(call.require::<dyn SecretCipher>()?.as_ref())?;
            let tx = call.tx()?;
            tx.execute_unprepared(SERIALISE).await?;
            refuse_taken(tx, &wanted, None).await?;
            if repository::Entity::find().count(tx).await? >= REPOSITORIES {
                return Err(KeelError::conflict(ERROR_FULL).param("limit", REPOSITORIES));
            }
            let now = call.require::<dyn Clock>()?.now();
            let id = Id::generate().to_string();
            repository::ActiveModel {
                id: Set(id.clone()),
                name: Set(wanted.name.to_owned()),
                kind: Set("index".to_owned()),
                url: Set(wanted.address.as_str().to_owned()),
                login: Set(wanted.login.map(str::to_owned)),
                password_sealed: Set(sealed),
                etag: Set(None),
                state: Set(NEW.to_owned()),
                error: Set(None),
                charts: Set(0),
                is_cut: Set(false),
                queued_at: Set(Some(now)),
                read_at: Set(None),
                tried_at: Set(None),
                failures: Set(0),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(tx)
            .await?;
            wake_after(&call)?;
            call.emit(CREATE, &json!({}))?;
            Ok(Saved { id })
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<RepositoryEdit, Saved>(EDIT)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .ui(Form::new("kube.chart.repository.edit.title")
            .submit(SUBMIT_EDIT)
            .read(GET)
            .page("main", ["name", "url", "login", "password"]))
        .handler(|call: Call<RepositoryEdit>| async move {
            let params = call.params();
            let wanted = Wanted::read(
                &params.name,
                &params.url,
                params.login.as_ref(),
                params.password.as_ref(),
            )?;
            let tx = call.tx()?;
            tx.execute_unprepared(SERIALISE).await?;
            let current = repository::Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            refuse_taken(tx, &wanted, Some(&current.id)).await?;
            let cipher = call.require::<dyn SecretCipher>()?;
            let sealed = wanted.sealed_or_kept(&current, cipher.as_ref())?;
            let is_elsewhere = current.url != wanted.address.as_str();
            let is_moved = is_elsewhere
                || current.login.as_deref() != wanted.login
                || current.password_sealed != sealed;
            let now = call.require::<dyn Clock>()?.now();
            let id = current.id.clone();
            let mut row: repository::ActiveModel = current.into();
            row.name = Set(wanted.name.to_owned());
            row.updated_at = Set(now);
            if is_moved {
                row.url = Set(wanted.address.as_str().to_owned());
                row.login = Set(wanted.login.map(str::to_owned));
                row.password_sealed = Set(sealed);
                row.etag = Set(None);
                row.state = Set(NEW.to_owned());
                row.error = Set(None);
                row.queued_at = Set(Some(now));
                row.tried_at = Set(None);
                row.failures = Set(0);
                wake_after(&call)?;
            }
            if is_elsewhere {
                chart::Entity::delete_many()
                    .filter(chart::Column::RepositoryId.eq(id.as_str()))
                    .exec(tx)
                    .await?;
                row.charts = Set(0);
                row.is_cut = Set(false);
                row.read_at = Set(None);
            }
            row.update(tx).await?;
            call.emit(EDIT, &json!({}))?;
            Ok(Saved { id })
        })
}

pub(crate) fn refresh() -> FunctionDef {
    function::<RepositoryPick, Saved>(REFRESH)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<RepositoryPick>| async move {
            let tx = call.tx()?;
            let current = repository::Entity::find_by_id(call.params().id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            let id = current.id.clone();
            let mut row: repository::ActiveModel = current.into();
            row.queued_at = Set(Some(call.require::<dyn Clock>()?.now()));
            row.update(tx).await?;
            wake_after(&call)?;
            Ok(Saved { id })
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<RepositoryBatch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("ids")
        .unowned()
        .handler(|call: Call<RepositoryBatch>| async move {
            let deleted = repository::Entity::delete_many()
                .filter(repository::Column::Id.is_in(call.params().ids.iter().cloned()))
                .exec(call.tx()?)
                .await?
                .rows_affected;
            call.emit(DELETE, &json!({}))?;
            Ok(Deleted { deleted })
        })
}

fn wake_after<P>(call: &Call<P>) -> Result<()> {
    let reader = call.require::<Reader>()?;
    call.on_commit(move || reader.wake());
    Ok(())
}

fn address_in(url: &str) -> Result<Address> {
    Address::parse(url).map_err(|unfit| {
        let key = match unfit {
            Unfit::Shape => ERROR_URL,
            Unfit::Login => ERROR_CREDENTIALS,
        };
        KeelError::validation(key).field("url")
    })
}

fn not_yet() -> KeelError {
    KeelError::validation(ERROR_OCI).field("kind")
}

fn unfit(invalid: Invalid) -> KeelError {
    match invalid {
        Invalid::User => KeelError::validation(ERROR_LOGIN).field("login"),
        _ => KeelError::validation(ERROR_PASSWORD).field("password"),
    }
}

async fn refuse_taken(db: &Db, wanted: &Wanted<'_>, except: Option<&str>) -> Result<()> {
    let mut select = repository::Entity::find().filter(
        Condition::any()
            .add(repository::Column::Name.eq(wanted.name))
            .add(repository::Column::Url.eq(wanted.address.as_str())),
    );
    if let Some(except) = except {
        select = select.filter(repository::Column::Id.ne(except));
    }
    let Some(taken) = select.one(db).await? else {
        return Ok(());
    };
    Err(if taken.name == wanted.name {
        KeelError::conflict(ERROR_NAME_TAKEN).field("name")
    } else {
        KeelError::conflict(ERROR_URL_TAKEN).field("url")
    })
}

pub(crate) fn missing() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;

    use super::*;

    #[test]
    fn every_error_has_its_words_in_both_dictionaries() {
        for text in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            for key in [
                ERROR_NAME,
                ERROR_NAME_TAKEN,
                ERROR_OCI,
                ERROR_URL,
                ERROR_CREDENTIALS,
                ERROR_URL_TAKEN,
                ERROR_FORBIDDEN,
                ERROR_LOGIN,
                ERROR_PASSWORD,
                ERROR_RETYPE,
                ERROR_FULL,
            ] {
                let place = format!("/{}", key.replace('.', "/"));
                assert!(words.pointer(&place).is_some_and(Value::is_string), "{key}");
            }
        }
    }
}
