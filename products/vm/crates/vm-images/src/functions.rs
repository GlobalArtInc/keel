use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::referenced;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, DbErr, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect, Set, Statement,
};
use keel::sdk::serde::Deserializer;
use keel_vm_nodes::api::Nodes;

use crate::api::{Arch, CopyState, Family, Firmware};
use crate::audience::Audience;
use crate::catalog::{Catalog, MAX_URL, OPTIONS as CATALOG_OPTIONS, https_url};
use crate::listing::nodes;
use crate::{copy, image, viewer};

pub(crate) const GET: &str = "vm.image.get";
pub(crate) const ADD: &str = "vm.image.add";
pub(crate) const EDIT: &str = "vm.image.edit";
pub(crate) const DELETE: &str = "vm.image.delete";
const SUBJECT: &str = "vm.image";
const ACCOUNT_OPTIONS: &str = "keel.account.options";
const UNKNOWN_ENTRY: &str = "vm.image.error.catalog";
const UNKNOWN_ACCOUNT: &str = "vm.image.error.account";
const NO_ACCOUNTS: &str = "vm.image.error.no_accounts";
const REQUIRED: &str = "vm.image.error.required";
const BAD_URL: &str = "vm.image.error.url";
const BAD_TEXT: &str = "vm.image.error.characters";
const NAME_TAKEN: &str = "vm.image.error.name";
pub(crate) const BEING_DELETED: &str = "vm.image.error.deleting";
const ROW: &str = "vm.image.error.row";
const NAME: &str = r"^[^\x00-\x20\x7f]([^\x00-\x1f\x7f]*[^\x00-\x20\x7f])?$";
const LOGIN: &str = r"^[a-z_][a-z0-9_-]{0,31}$";
const DIGEST: &str = r"^([0-9a-fA-F]{64}|[0-9a-fA-F]{128})$";
const MAX_NAME: usize = 64;
const MAX_VERSION: usize = 64;
const MAX_DISK_MIB: u32 = 8_388_608;
const MAX_ACCOUNTS: usize = 200;
const ACCOUNTS_SHOWN: &str = "audience == 'accounts'";
const FROM_CATALOG: &str = "from == 'catalog'";
const FROM_LINK: &str = "from == 'link'";
const SERIALISE: &str = "SELECT pg_advisory_xact_lock(hashtextextended('vm_image', 0))";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
enum ImageSource {
    Catalog,
    Link,
}

const fn from_catalog() -> ImageSource {
    ImageSource::Catalog
}

const fn uefi() -> Firmware {
    Firmware::Uefi
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Pick {
    pub(crate) id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ImageAdd {
    #[serde(default = "from_catalog")]
    from: ImageSource,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "options": CATALOG_OPTIONS })))]
    catalog: Option<String>,
    #[serde(default)]
    #[schemars(length(min = 1, max = MAX_NAME), pattern(NAME), extend("x-ui" = json!({ "help": "vm.image.hint.name" })))]
    name: Option<String>,
    #[serde(default)]
    #[schemars(length(max = MAX_URL), extend("x-ui" = json!({ "help": "vm.image.hint.url" })))]
    url: Option<String>,
    #[serde(default)]
    #[schemars(pattern(DIGEST), extend("x-ui" = json!({ "help": "vm.image.hint.digest" })))]
    digest: Option<String>,
    #[serde(default)]
    arch: Option<Arch>,
    #[serde(default)]
    #[schemars(pattern(LOGIN), extend("x-ui" = json!({ "help": "vm.image.hint.login" })))]
    login: Option<String>,
    #[serde(default)]
    #[schemars(range(min = 1, max = MAX_DISK_MIB), extend("x-ui" = json!({ "unlimited": false, "help": "vm.image.hint.minDisk" })))]
    min_disk_mib: Option<u32>,
    #[serde(default = "uefi")]
    firmware: Firmware,
    #[serde(default)]
    family: Family,
    #[serde(default)]
    #[schemars(length(min = 1, max = MAX_VERSION), pattern(NAME))]
    version: Option<String>,
    audience: Audience,
    #[serde(default)]
    #[schemars(length(max = MAX_ACCOUNTS), extend("x-keel" = json!({ "options": ACCOUNT_OPTIONS }), "x-ui" = json!({ "control": "transfer" })))]
    accounts: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct ImageEdit {
    id: Id,
    #[schemars(length(min = 1, max = MAX_NAME), pattern(NAME))]
    name: String,
    audience: Audience,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<Id>", length(max = MAX_ACCOUNTS), extend("x-keel" = json!({ "options": ACCOUNT_OPTIONS }), "x-ui" = json!({ "control": "transfer" })))]
    accounts: Option<Vec<Id>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Batch {
    #[schemars(length(min = 1))]
    pub(crate) ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ImageView {
    #[serde(flatten)]
    image: image::Model,
    accounts: Vec<Id>,
}

struct Draft {
    name: String,
    family: Family,
    version: Option<String>,
    arch: Arch,
    catalog: Option<String>,
    url: String,
    digest: Option<String>,
    min_disk_mib: u32,
    login: String,
    firmware: Firmware,
}

fn draft(params: &ImageAdd, catalog: &Catalog) -> Result<Draft> {
    match params.from {
        ImageSource::Catalog => {
            let id = required(&params.catalog, "catalog")?;
            let entry = catalog
                .entry(&id)
                .ok_or_else(|| KeelError::validation(UNKNOWN_ENTRY).field("catalog"))?;
            Ok(Draft {
                name: params.name.clone().unwrap_or_else(|| entry.title()),
                family: entry.family,
                version: None,
                arch: entry.arch,
                catalog: Some(entry.id.clone()),
                url: entry.url.clone(),
                digest: None,
                min_disk_mib: entry.min_disk_mib,
                login: entry.login.clone(),
                firmware: entry.firmware,
            })
        }
        ImageSource::Link => {
            let name = required(&params.name, "name")?;
            let url = https_url(&required(&params.url, "url")?)
                .ok_or_else(|| KeelError::validation(BAD_URL).field("url"))?;
            Ok(Draft {
                name,
                family: params.family,
                version: params.version.clone(),
                arch: required(&params.arch, "arch")?,
                catalog: None,
                url,
                digest: Some(required(&params.digest, "digest")?.to_ascii_lowercase()),
                min_disk_mib: required(&params.min_disk_mib, "minDiskMib")?,
                login: required(&params.login, "login")?,
                firmware: params.firmware,
            })
        }
    }
}

fn readable(text: &str, field: &str) -> Result<()> {
    if text.trim() != text || text.chars().any(unseen) {
        return Err(KeelError::validation(BAD_TEXT).field(field));
    }
    Ok(())
}

fn unseen(letter: char) -> bool {
    letter.is_control()
        || matches!(
            letter,
            '\u{061c}'
                | '\u{200b}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
        )
}

fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn required<T: Clone>(value: &Option<T>, field: &str) -> Result<T> {
    value
        .clone()
        .ok_or_else(|| KeelError::validation(REQUIRED).field(field))
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, ImageView>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let image = image::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            let accounts = seen_by(call.db(), &image.id)
                .await?
                .iter()
                .map(|account| parsed(&image.id, "account", account))
                .collect::<Result<_>>()?;
            Ok(ImageView { image, accounts })
        })
}

pub(crate) fn add(catalog: Arc<Catalog>) -> FunctionDef {
    function::<ImageAdd, image::Model>(ADD)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("vm.image.add.title")
            .page(
                "main",
                [
                    "from",
                    "catalog",
                    "name",
                    "url",
                    "digest",
                    "arch",
                    "login",
                    "minDiskMib",
                    "firmware",
                    "family",
                    "version",
                    "audience",
                    "accounts",
                ],
            )
            .field("catalog")
            .show_if(FROM_CATALOG)
            .required_if(FROM_CATALOG)
            .field("name")
            .required_if(FROM_LINK)
            .field("url")
            .show_if(FROM_LINK)
            .required_if(FROM_LINK)
            .field("digest")
            .show_if(FROM_LINK)
            .required_if(FROM_LINK)
            .field("arch")
            .show_if(FROM_LINK)
            .required_if(FROM_LINK)
            .field("login")
            .show_if(FROM_LINK)
            .required_if(FROM_LINK)
            .field("minDiskMib")
            .show_if(FROM_LINK)
            .required_if(FROM_LINK)
            .field("firmware")
            .show_if(FROM_LINK)
            .field("family")
            .show_if(FROM_LINK)
            .field("version")
            .show_if(FROM_LINK)
            .field("accounts")
            .show_if(ACCOUNTS_SHOWN)
            .required_if(ACCOUNTS_SHOWN))
        .handler(move |call: Call<ImageAdd>| {
            let catalog = Arc::clone(&catalog);
            async move {
                let params = call.params();
                let draft = draft(params, &catalog)?;
                readable(&draft.name, "name")?;
                if let Some(version) = &draft.version {
                    readable(version, "version")?;
                }
                let viewers = viewers(params.audience, &params.accounts)?;
                let tx = call.tx()?;
                serialise(tx).await?;
                refuse_name(tx, &draft.name, draft.arch.as_str(), None).await?;
                let now = call.require::<dyn Clock>()?.now();
                let row = image::ActiveModel {
                    id: Set(Id::generate().to_string()),
                    name: Set(draft.name),
                    family: Set(draft.family.as_str().to_owned()),
                    version: Set(draft.version),
                    arch: Set(draft.arch.as_str().to_owned()),
                    catalog: Set(draft.catalog),
                    url: Set(draft.url),
                    digest: Set(draft.digest),
                    format: Set(image::QCOW2.to_owned()),
                    min_disk_mib: Set(i64::from(draft.min_disk_mib)),
                    login: Set(draft.login),
                    firmware: Set(match draft.firmware {
                        Firmware::Bios => "bios",
                        Firmware::Uefi => "uefi",
                    }
                    .to_owned()),
                    audience: Set(params.audience.as_str().to_owned()),
                    state: Set(image::ACTIVE.to_owned()),
                    created_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(tx)
                .await?;
                show_to(tx, &row.id, viewers).await?;
                announce(&call, "vm.image.created", &row)?;
                let nodes = nodes(&call).await?;
                poke(&call, nodes.into_iter().map(|node| node.id).collect())?;
                Ok(row)
            }
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<ImageEdit, image::Model>(EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(Form::new("vm.image.edit.title")
            .read(GET)
            .page("main", ["name", "audience", "accounts"])
            .field("accounts")
            .show_if(ACCOUNTS_SHOWN)
            .required_if(ACCOUNTS_SHOWN))
        .handler(|call: Call<ImageEdit>| async move {
            let params = call.params();
            readable(&params.name, "name")?;
            let tx = call.tx()?;
            let id = params.id.to_string();
            serialise(tx).await?;
            let held_row = image::Entity::find_by_id(id.clone())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(not_found)?;
            if held_row.state != image::ACTIVE {
                return Err(KeelError::conflict(BEING_DELETED));
            }
            let held = seen_by(tx, &id).await?;
            let viewers = match &params.accounts {
                None if params.audience == Audience::Accounts && !held.is_empty() => held.clone(),
                accounts => viewers(params.audience, accounts.as_deref().unwrap_or_default())?,
            };
            refuse_name(tx, &params.name, &held_row.arch, Some(&id)).await?;
            let now = call.require::<dyn Clock>()?.now();
            let row = image::ActiveModel {
                id: Set(id.clone()),
                name: Set(params.name.clone()),
                audience: Set(params.audience.as_str().to_owned()),
                updated_at: Set(now),
                ..Default::default()
            }
            .update(tx)
            .await?;
            hide_from(tx, &id, held.difference(&viewers).cloned().collect()).await?;
            show_to(tx, &id, viewers.difference(&held).cloned().collect()).await?;
            announce(&call, "vm.image.updated", &row)?;
            Ok(row)
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let rows = image::Entity::find()
                .filter(image::Column::Id.is_in(ids))
                .filter(image::Column::State.eq(image::ACTIVE))
                .order_by_asc(image::Column::Id)
                .lock_exclusive()
                .all(tx)
                .await?;
            let copies = copy::Entity::find()
                .filter(copy::Column::ImageId.is_in(rows.iter().map(|row| row.id.as_str())))
                .all(tx)
                .await?;
            let delivered: BTreeSet<&str> =
                copies.iter().map(|copy| copy.image_id.as_str()).collect();
            let (held, gone): (Vec<_>, Vec<_>) = rows
                .iter()
                .partition(|row| delivered.contains(row.id.as_str()));
            image::Entity::delete_many()
                .filter(image::Column::Id.is_in(gone.iter().map(|row| row.id.as_str())))
                .exec(tx)
                .await?;
            if !held.is_empty() {
                let now = call.require::<dyn Clock>()?.now();
                let held = held.iter().map(|row| row.id.as_str());
                image::Entity::update_many()
                    .set(image::ActiveModel {
                        state: Set(image::DELETING.to_owned()),
                        updated_at: Set(now),
                        ..Default::default()
                    })
                    .filter(image::Column::Id.is_in(held.clone()))
                    .exec(tx)
                    .await?;
                copy::Entity::update_many()
                    .set(copy::ActiveModel {
                        state: Set(CopyState::Dropping.as_str().to_owned()),
                        error: Set(None),
                        error_detail: Set(None),
                        ..Default::default()
                    })
                    .col_expr(copy::Column::Numbers, Expr::cust(copy::ANEW))
                    .filter(copy::Column::ImageId.is_in(held))
                    .exec(tx)
                    .await?;
            }
            for row in &rows {
                announce(&call, "vm.image.deleted", row)?;
            }
            let nodes = copies
                .iter()
                .map(|copy| parsed(&copy.image_id, "node", &copy.node_id))
                .collect::<Result<_>>()?;
            poke(&call, nodes)?;
            Ok(Deleted {
                deleted: rows.len() as u64,
            })
        })
}

pub(crate) fn poke<P>(call: &Call<P>, touched: BTreeSet<Id>) -> Result<()> {
    let nodes = call.require::<dyn Nodes>()?;
    call.after_commit(move |_| async move {
        for node in &touched {
            nodes.poke(node);
        }
        Ok(())
    });
    Ok(())
}

fn viewers(audience: Audience, accounts: &[Id]) -> Result<BTreeSet<String>> {
    if audience != Audience::Accounts {
        return Ok(BTreeSet::new());
    }
    if accounts.is_empty() {
        return Err(KeelError::validation(NO_ACCOUNTS).field("accounts"));
    }
    Ok(accounts.iter().map(ToString::to_string).collect())
}

async fn seen_by<C: ConnectionTrait>(db: &C, image: &str) -> Result<BTreeSet<String>> {
    Ok(viewer::Entity::find()
        .filter(viewer::Column::ImageId.eq(image))
        .all(db)
        .await?
        .into_iter()
        .map(|viewer| viewer.account_id)
        .collect())
}

async fn hide_from<C: ConnectionTrait>(
    db: &C,
    image: &str,
    accounts: BTreeSet<String>,
) -> Result<()> {
    if accounts.is_empty() {
        return Ok(());
    }
    viewer::Entity::delete_many()
        .filter(viewer::Column::ImageId.eq(image))
        .filter(viewer::Column::AccountId.is_in(accounts))
        .exec(db)
        .await?;
    Ok(())
}

async fn show_to<C: ConnectionTrait>(
    db: &C,
    image: &str,
    accounts: BTreeSet<String>,
) -> Result<()> {
    if accounts.is_empty() {
        return Ok(());
    }
    viewer::Entity::insert_many(accounts.into_iter().map(|account| viewer::ActiveModel {
        image_id: Set(image.to_owned()),
        account_id: Set(account),
    }))
    .exec_without_returning(db)
    .await
    .map_err(unknown_account)?;
    Ok(())
}

async fn serialise<C: ConnectionTrait>(db: &C) -> Result<()> {
    db.execute(Statement::from_string(DbBackend::Postgres, SERIALISE))
        .await?;
    Ok(())
}

async fn refuse_name<C: ConnectionTrait>(
    db: &C,
    name: &str,
    arch: &str,
    except: Option<&str>,
) -> Result<()> {
    let mut select = image::Entity::find()
        .filter(image::Column::State.eq(image::ACTIVE))
        .filter(image::Column::Arch.eq(arch))
        .filter(image::Column::Name.eq(name));
    if let Some(id) = except {
        select = select.filter(image::Column::Id.ne(id));
    }
    match select.one(db).await? {
        Some(_) => Err(KeelError::conflict(NAME_TAKEN)
            .field("name")
            .param("name", name)),
        None => Ok(()),
    }
}

pub(crate) fn announce<P>(call: &Call<P>, kind: &str, row: &image::Model) -> Result<()> {
    call.emit_about(
        kind,
        EventSubject {
            kind: SUBJECT.to_owned(),
            id: parsed(&row.id, "id", &row.id)?,
            account_id: None,
        },
        &json!({ "id": row.id, "name": row.name }),
    )
}

pub(crate) fn parsed(image: &str, member: &str, id: &str) -> Result<Id> {
    id.parse().map_err(|_| {
        KeelError::internal(ROW)
            .param("id", image)
            .param("member", member)
    })
}

fn unknown_account(error: DbErr) -> KeelError {
    if referenced(&error).is_some() {
        KeelError::validation(UNKNOWN_ACCOUNT)
            .field("accounts")
            .source(error)
    } else {
        error.into()
    }
}

pub(crate) fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}
