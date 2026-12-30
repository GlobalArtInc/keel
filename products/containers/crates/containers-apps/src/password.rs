use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};
use keel::sdk::system::SecretCipher;

use crate::entity::{RUNNING, app};
use crate::view::{Pick, no_app};
use crate::{CHANGED, MANAGE, secrets};

const PASSWORD: &str = "containers.app.password";
const NOT_YET: &str = "containers.app.error.password_not_yet";
const GONE: &str = "containers.app.error.password_gone";
pub(crate) const SHOWN_FOR: TimeDelta = TimeDelta::hours(24);

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppPassword")]
struct Shown {
    login: String,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    password: String,
}

pub(crate) fn password() -> FunctionDef {
    function::<Pick, Shown>(PASSWORD)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move { show(&call).await })
}

pub(crate) fn is_waiting(row: &app::Model, now: DateTime<Utc>) -> bool {
    row.state == RUNNING
        && row.admin_sealed.is_some()
        && row.installed_at.is_some_and(|at| now < at + SHOWN_FOR)
}

async fn show(call: &Call<Pick>) -> Result<Shown> {
    let tx = call.tx()?;
    let row = app::Entity::find_by_id(&call.params().id)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(no_app)?;
    if row.state != RUNNING || row.installed_at.is_none() {
        return Err(KeelError::conflict(NOT_YET));
    }
    let now = call.require::<dyn Clock>()?.now();
    let gone = || KeelError::conflict(GONE);
    if !is_waiting(&row, now) {
        return Err(gone());
    }
    let sealed = row.admin_sealed.as_deref().ok_or_else(gone)?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let opened = secrets::opened(sealed, cipher.as_ref())?;
    let password = opened.into_values().next().ok_or_else(gone)?;
    app::ActiveModel {
        id: Set(row.id.clone()),
        admin_sealed: Set(None),
        updated_at: Set(now),
        ..Default::default()
    }
    .update(tx)
    .await?;
    call.emit(CHANGED, &json!({ "id": row.id }))?;
    Ok(Shown {
        login: row.admin_login,
        password,
    })
}
