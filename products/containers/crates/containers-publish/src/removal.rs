use keel::prelude::*;
use keel::types::ErrorCode;
use keel_containers_core::api::{Subject, subject};

use crate::MANAGE;
use crate::api::Websites;
use crate::asker::Asker;
use crate::change::{DELETE, hold, withdraw};
use crate::keeper::{PUBLISHED, free_while_off, live, locked, refused};

const PUBLISHED_WEB_OFF: &str = "containers.publication.error.unpublish_first_web_off";
const UNPUBLISH: &str = "unpublish";

pub(crate) async fn before_removal(call: Call<Value>) -> Result<()> {
    let Some(id) = call.params()["id"].as_str() else {
        return Ok(());
    };
    let Some(seen) = known(&call, id).await? else {
        return Ok(());
    };
    hold(&call, &seen.server).await?;
    let Some(found) = known(&call, id).await? else {
        return Ok(());
    };
    let rows = locked(call.tx()?, &found.server, &found.name).await?;
    if rows.is_empty() {
        return Ok(());
    }
    let websites = call.require::<dyn Websites>()?;
    if !websites.is_here() {
        return free_while_off(&found.name, &rows);
    }
    let live = live(&rows);
    if live.is_empty() {
        return Ok(());
    }
    let asker = Asker::of(&call)?;
    if !websites.is_on(&asker) {
        return Err(refused(PUBLISHED_WEB_OFF, &found.name, &live));
    }
    if call.params()[UNPUBLISH].as_bool() != Some(true) {
        return Err(refused(PUBLISHED, &found.name, &live));
    }
    asker.admit(DELETE, MANAGE)?;
    for row in live {
        withdraw(&call, websites.as_ref(), &asker, row).await?;
    }
    Ok(())
}

async fn known(call: &Call<Value>, id: &str) -> Result<Option<Subject>> {
    match subject(call, id).await {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
