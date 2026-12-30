use std::slice;

use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, ModelTrait, Set};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::{SecretCipher, TaskRunner};
use keel_containers_core::api::known;

use crate::CHANGED;
use crate::access::{
    IMAGE_LIST, IMAGE_REMOVE, STACK_DELETE, STACK_GET, STACK_REMOVE, VOLUME_LIST, VOLUME_REMOVE,
};
use crate::advance::{Accepted, Advanced, Asked, Stack, advanced, edited, read, unsaid};
use crate::entity::{DONE, INSTALLING, KEPT, Open, Options, REMOVING, SETUP, app};
use crate::kept::{as_it_ran, described, sealed, still_stands};
use crate::sweep::is_done;

pub(crate) const VOLUME_LEFT: &str = "containers.app.error.volume_left";
const IMAGE_LEFT: &str = "containers.app.error.image_left";
const PAGE: usize = 200;

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Named {
    id: String,
    name: String,
    server_id: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Pulled {
    id: String,
    repository: String,
    server_id: String,
    size: i64,
    can_remove: bool,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Rows<T> {
    data: Vec<T>,
}

enum Keepsake {
    Same,
    Kept(String, Vec<Open>),
    Lost(String),
}

pub(crate) async fn unstack(
    call: &Call<Asked>,
    row: &app::Model,
    options: &mut Options,
    next: &mut app::ActiveModel,
) -> Result<()> {
    let id = row.stack_id.as_deref().ok_or_else(unsaid)?;
    let pick = json!({ "id": id });
    let stack: Stack = read(call.invoke(STACK_GET, pick.clone()).await?)?;
    if row.state == INSTALLING {
        let runner = call.require::<dyn TaskRunner>()?;
        if is_done(runner.as_ref(), options.ordered).await? {
            options.clearing = false;
            next.step = Set(SETUP.to_owned());
            return Ok(());
        }
        if Some(stack.revision) != row.stack_revision {
            return Err(edited(row));
        }
        options.ordered = None;
    }
    app::ActiveModel {
        id: Set(row.id.clone()),
        stack_id: Set(None),
        ..Default::default()
    }
    .update(call.tx()?)
    .await?;
    if stack.can_delete {
        call.invoke(STACK_DELETE, pick).await?;
        next.stack_id = Set(None);
        next.stack_revision = Set(None);
    } else {
        let order = json!({ "id": id, "unpublish": row.state == REMOVING });
        let accepted: Accepted = read(call.invoke(STACK_REMOVE, order).await?)?;
        options.errand = Some(accepted.task.id);
        next.stack_id = Set(row.stack_id.clone());
    }
    if row.setup_done && row.installed_at.is_some() {
        keep(call, row, options, next, stack).await;
    }
    Ok(())
}

pub(crate) async fn unmake(
    call: &Call<Asked>,
    row: &app::Model,
    options: &mut Options,
) -> Result<()> {
    let seen = call.params().volume.as_ref().ok_or_else(unsaid)?;
    let mut own = options.volumes.iter();
    if !own.any(|own| own.is_among(slice::from_ref(seen))) {
        return Err(unsaid());
    }
    let mut rows = found::<Named>(call, VOLUME_LIST, &seen.name)
        .await?
        .into_iter();
    let volume = rows.find(|one| one.name == seen.name && one.server_id == row.server_id);
    let volume = volume.ok_or_else(|| left(&seen.name))?;
    let accepted = call
        .invoke(VOLUME_REMOVE, json!({ "id": volume.id }))
        .await?;
    options.errand = Some(read::<Accepted>(accepted)?.task.id);
    options.cut |= row.state == REMOVING;
    Ok(())
}

pub(crate) async fn unpull(
    call: &Call<Asked>,
    row: &app::Model,
    options: &mut Options,
) -> Result<()> {
    let seen = call.params().image.as_ref().ok_or_else(unsaid)?;
    let untagged = |name: &str| name.split(':').next().unwrap_or_default().to_owned();
    let mut rows = Vec::new();
    for name in &seen.names {
        let found = found::<Pulled>(call, IMAGE_LIST, &untagged(name)).await?;
        rows.extend(found.into_iter().filter(|one| {
            one.server_id == row.server_id && one.size == seen.size && one.repository == *name
        }));
    }
    let [only] = rows.as_slice() else {
        return Err(image_left(&seen.reference));
    };
    if !only.can_remove {
        return Err(image_left(&seen.reference));
    }
    call.invoke(IMAGE_REMOVE, json!({ "id": only.id })).await?;
    options.images.retain(|own| *own != seen.reference);
    Ok(())
}

pub(crate) async fn leave(
    call: &Call<Asked>,
    row: app::Model,
    mut options: Options,
    mut next: app::ActiveModel,
) -> Result<Advanced> {
    let tx = call.tx()?;
    let takes_data = options.removal.is_some_and(|removal| removal.data);
    let has_nothing = options.volumes.is_empty() && !row.setup_done;
    call.emit(CHANGED, &json!({ "id": row.id }))?;
    if takes_data || has_nothing {
        row.clone().delete(tx).await?;
        return Ok(advanced(row));
    }
    options.removal = None;
    options.errand = None;
    next.state = Set(KEPT.to_owned());
    next.step = Set(DONE.to_owned());
    next.task = Set(None);
    next.options = Set(serde_json::to_value(options)?);
    Ok(advanced(next.update(tx).await?))
}

pub(crate) fn left(volume: &str) -> KeelError {
    KeelError::conflict(VOLUME_LEFT).param("volume", volume)
}

fn image_left(image: &str) -> KeelError {
    KeelError::conflict(IMAGE_LEFT).param("image", image)
}

async fn keep(
    call: &Call<Asked>,
    row: &app::Model,
    options: &mut Options,
    next: &mut app::ActiveModel,
    stack: Stack,
) {
    let lost = |why: &str| {
        tracing::warn!(
            app = row.id,
            why,
            "what was changed by hand cannot come back, the application will come back as it was installed"
        );
    };
    let revision = stack.revision;
    let (text, opens, kept_at) = match keepsake(call, row, options, stack).await {
        Ok(Keepsake::Same) => return,
        Ok(Keepsake::Kept(text, opens)) => (Some(text), opens, Some(revision)),
        Ok(Keepsake::Lost(why)) => {
            lost(&why);
            (None, Vec::new(), Some(revision))
        }
        Err(error) => {
            lost(&error.to_string());
            (None, Vec::new(), None)
        }
    };
    next.kept_sealed = Set(text);
    options.opens = opens;
    options.kept_at = kept_at;
}

async fn keepsake(
    call: &Call<Asked>,
    row: &app::Model,
    options: &Options,
    stack: Stack,
) -> Result<Keepsake> {
    let is_untouched = !options.by_hand && Some(stack.revision) == row.stack_revision;
    let is_decided = options.kept_at == Some(stack.revision);
    if is_untouched || (is_decided && row.kept_sealed.is_none()) {
        return Ok(Keepsake::Same);
    }
    let cipher = call.require::<dyn SecretCipher>()?;
    let app = described(row, cipher.as_ref())?;
    let mut members = known(call, &row.server_id).await?.containers;
    members.retain(|one| one.is_own && one.project.as_deref() == Some(row.name.as_str()));
    if is_decided && still_stands(&app, &options.opens, &stack, &members) {
        return Ok(Keepsake::Same);
    }
    match as_it_ran(&app, row, options, stack, &members, cipher.as_ref()) {
        Ok(kept) => {
            let text = sealed(&kept.app, cipher.as_ref())?;
            Ok(Keepsake::Kept(text, kept.opens))
        }
        Err(why) => Ok(Keepsake::Lost(why)),
    }
}

async fn found<T: DeserializeOwned>(call: &Call<Asked>, list: &str, name: &str) -> Result<Vec<T>> {
    let mut found = Vec::new();
    for page in 1.. {
        let query = json!({ "page": page, "pageSize": PAGE, "search": name });
        let rows: Rows<T> = read(call.invoke(list, query).await?)?;
        let is_last = rows.data.len() < PAGE;
        found.extend(rows.data);
        if is_last {
            break;
        }
    }
    Ok(found)
}
