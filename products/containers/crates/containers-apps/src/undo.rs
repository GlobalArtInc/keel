use std::slice;

use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, ModelTrait, Set};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;

use crate::CHANGED;
use crate::access::{
    IMAGE_LIST, IMAGE_REMOVE, STACK_DELETE, STACK_GET, STACK_REMOVE, VOLUME_LIST, VOLUME_REMOVE,
};
use crate::advance::{Accepted, Advanced, Asked, Stack, Standing, advanced, read, unsaid};
use crate::entity::{DONE, INSTALLING, KEPT, Options, REMOVING, SETUP, app};
use crate::kept::{as_it_ran, described, sealed};
use crate::shelf::Shelf;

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

pub(crate) async fn unstack(
    call: &Call<Asked>,
    shelf: &Shelf,
    row: &app::Model,
    options: &mut Options,
    next: &mut app::ActiveModel,
) -> Result<()> {
    let id = row.stack_id.as_deref().ok_or_else(unsaid)?;
    let pick = json!({ "id": id });
    let stack: Stack = read(call.invoke(STACK_GET, pick.clone()).await?)?;
    if row.state == INSTALLING {
        let cipher = call.require::<dyn SecretCipher>()?;
        let app = described(shelf, row, cipher.as_ref())?;
        if matches!(stack.standing(&app.setup), Standing::Applied) {
            options.clearing = false;
            next.step = Set(SETUP.to_owned());
            return Ok(());
        }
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
    if row.setup_done {
        next.kept_sealed = Set(keepsake(call, shelf, row, options, Some(stack))?);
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
    shelf: &Shelf,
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
    if row.setup_done && row.kept_sealed.is_none() {
        next.kept_sealed = Set(keepsake(call, shelf, &row, &options, None)?);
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

fn keepsake(
    call: &Call<Asked>,
    shelf: &Shelf,
    row: &app::Model,
    options: &Options,
    stack: Option<Stack>,
) -> Result<Option<String>> {
    let cipher = call.require::<dyn SecretCipher>()?;
    let app = match described(shelf, row, cipher.as_ref()) {
        Ok(app) => app,
        Err(error) => {
            tracing::warn!(app = row.id, %error, "the text of the application is not known any more, it cannot be brought back");
            return Ok(row.kept_sealed.clone());
        }
    };
    let app = match stack.filter(|_| row.installed_at.is_some()) {
        Some(stack) => as_it_ran(app, row, options, stack),
        None => app,
    };
    sealed(&app, cipher.as_ref()).map(Some)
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
