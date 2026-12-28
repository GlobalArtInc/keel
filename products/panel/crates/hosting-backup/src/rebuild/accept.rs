use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel::types::NoteTone;
use keel_hosting_users::api::HostingUsers;
use keel_hosting_web::api::Sites;

use super::plan::{PHP, read};
use super::row::{Column, Entity, Model};
use super::{DONE, finished, still_missing};
use crate::run::origin;
use crate::seat::Voice;

pub(super) const ACCEPT: &str = "hosting.backup.rebuild.accept";
pub(super) const PREVIEW: &str = "hosting.backup.rebuild.accept.preview";
pub(super) const GONE: &str = "hosting.backup.rebuild.error.gone";
const NOT_PARTIAL: &str = "hosting.backup.rebuild.error.not_partial";
const USER_AWAY: &str = "hosting.backup.rebuild.error.user_away";
const TITLE: &str = "hosting.backup.rebuild.accept.title";
const BANNER: &str = "hosting.backup.rebuild.accept.banner";
const TEXT: &str = "hosting.backup.rebuild.accept.text";
const NOTHING: &str = "hosting.backup.rebuild.accept.nothing";
const BROKEN_OFF: &str = "hosting.backup.rebuild.accept.failed";
const DATABASE: &str = "hosting.backup.rebuild.accept.database";
const POSTGRES: &str = "hosting.backup.rebuild.accept.postgres";
const MAILBOX: &str = "hosting.backup.rebuild.accept.mailbox";
const FILES: &str = "hosting.backup.rebuild.accept.files";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    site: Id,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Accepted {
    site: Id,
}

fn in_part(row: Option<Model>, site: &Id) -> Result<Model> {
    let row = row.ok_or_else(|| KeelError::not_found(GONE).param("site", site.to_string()))?;
    if row.is_in_part() {
        Ok(row)
    } else {
        Err(KeelError::conflict(NOT_PARTIAL).param("site", row.name))
    }
}

async fn housed(call: &Call<Pick>, db: &Db, row: &Model) -> Result<()> {
    let users = call.require::<dyn HostingUsers>()?;
    let user = users
        .get(db, &read(&row.user_id, &row.name)?)
        .await?
        .ok_or_else(|| KeelError::not_found(GONE).param("site", row.name.as_str()))?;
    let is_absent = users.absent(db).await?.iter().any(|one| one.id == user.id);
    if user.confirmed && user.home.is_some() && !is_absent {
        Ok(())
    } else {
        Err(KeelError::conflict(USER_AWAY)
            .param("site", row.name.as_str())
            .param("user", user.name))
    }
}

async fn lacking(call: &Call<Pick>, row: &Model, voice: &Voice) -> Result<Vec<String>> {
    let db = call.db();
    let missing = still_missing(db, row).await?;
    let mut items = Vec::new();
    for (key, names) in [
        (DATABASE, &missing.databases),
        (POSTGRES, &missing.postgres),
        (MAILBOX, &missing.mailboxes),
    ] {
        items.extend(
            names
                .iter()
                .map(|name| voice.say(key, json!({ "name": name }))),
        );
    }
    if missing.files > 0 {
        items.push(voice.say(FILES, json!({ "count": missing.files })));
    }
    if let Some(site) = &row.site_id {
        let versions = call
            .require::<dyn Sites>()?
            .php_lacking(db, origin(call), std::slice::from_ref(site))
            .await?;
        items.extend(
            versions
                .values()
                .map(|version| voice.say(PHP, json!({ "version": version }))),
        );
    }
    Ok(items)
}

pub(crate) fn preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let site = &call.params().site;
            let row = Entity::find()
                .filter(Column::SiteId.eq(site.to_string()))
                .one(call.db())
                .await?;
            let row = in_part(row, site)?;
            housed(&call, call.db(), &row).await?;
            let voice = Voice::of(&call).await?;
            let items = lacking(&call, &row, &voice).await?;
            let mut text =
                vec![voice.say(if items.is_empty() { NOTHING } else { TEXT }, Value::Null)];
            if row.broken {
                text.insert(0, voice.say(BROKEN_OFF, Value::Null));
            }
            Ok(ConfirmPreview {
                title: Some(voice.say(TITLE, json!({ "site": row.name }))),
                banner: Some(voice.say(BANNER, Value::Null)),
                banner_status: Some(NoteTone::Warning),
                text: Some(text.join(" ")),
                items,
                ..ConfirmPreview::default()
            })
        })
}

pub(crate) fn accept() -> FunctionDef {
    function::<Pick, Accepted>(ACCEPT)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let site = call.params().site;
            let tx = call.tx()?;
            let row = Entity::find()
                .filter(Column::SiteId.eq(site.to_string()))
                .lock_exclusive()
                .one(tx)
                .await?;
            let row = in_part(row, &site)?;
            housed(&call, tx, &row).await?;
            Entity::update_many()
                .set(finished(DONE, call.require::<dyn Clock>()?.now()))
                .filter(Column::Id.eq(row.id))
                .exec(tx)
                .await?;
            Ok(Accepted { site })
        })
}
