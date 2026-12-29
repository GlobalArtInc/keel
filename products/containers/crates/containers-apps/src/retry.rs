use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel::types::TaskLink;
use keel_containers_publish::api::Websites;
use keel_containers_servers::api::Servers;

use crate::access::{Asker, OF_THE_RETRY, OF_THE_STACK, OF_THE_VOLUMES, of_the_installation};
use crate::entity::{INSTALLING, KEPT, Options, PREPARE, PUBLISH, SETUP, app, may_be_removed};
use crate::install::{TASK, user_name};
use crate::kept::described;
use crate::machine::{NOT_READY, ready};
use crate::place::{Taken, taken_domain};
use crate::shelf::Shelf;
use crate::task::{alive, enqueue, underway};
use crate::view::{Pick, no_app};
use crate::{CHANGED, MANAGE};

const RETRY: &str = "containers.app.retry";
const TASK_RETURN: &str = "containers.app.task.return";
const NOT_RETRIED: &str = "containers.app.error.not_retried";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppRetried")]
struct Begun {
    id: String,
    step: String,
    task: TaskLink,
}

pub(crate) fn retry(shelf: &Arc<Shelf>) -> FunctionDef {
    let shelf = Arc::clone(shelf);
    function::<Pick, Begun>(RETRY)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(move |call: Call<Pick>| {
            let shelf = Arc::clone(&shelf);
            async move { begin(&call, &shelf).await }
        })
}

async fn begin(call: &Call<Pick>, shelf: &Shelf) -> Result<Begun> {
    let tx = call.tx()?;
    let row = app::Entity::find_by_id(&call.params().id)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(no_app)?;
    let mut options = Options::of(&row)?;
    if !may_be_removed(&row.state) {
        return Err(underway(&row));
    }
    if !options.may_be_retried(&row.state, row.setup_done) {
        return Err(KeelError::conflict(NOT_RETRIED).param("name", row.name));
    }
    let cipher = call.require::<dyn SecretCipher>()?;
    described(shelf, &row, cipher.as_ref())?;

    let websites = call.require::<dyn Websites>()?;
    let asker = Asker::of(call)?;
    asker.may_finish(websites.as_ref(), &options)?;
    let mut further = vec![OF_THE_RETRY];
    if !row.setup_done {
        further.extend([OF_THE_STACK, OF_THE_VOLUMES]);
    }
    for rights in &further {
        asker.admit(rights)?;
    }
    let rights = [of_the_installation(&options), further].concat();
    ready(call).await?;
    user_name(websites.as_ref(), &asker, options.user).await?;
    if row.state == KEPT {
        if !call
            .require::<dyn Servers>()?
            .lock(tx, &row.server_id)
            .await?
        {
            return Err(KeelError::conflict(NOT_READY));
        }
        Taken::ports_on(call, &row.server_id)
            .await?
            .domain(&row.domain)?;
        if !websites.vacant(&asker, &row.domain).await? {
            return Err(taken_domain(&row.domain));
        }
    }

    let step = match row.step.as_str() {
        _ if !row.setup_done => PREPARE,
        PUBLISH => PUBLISH,
        _ => SETUP,
    };
    options.attempts = 1;
    options.clearing = !row.setup_done;
    options.errand = alive(call, options.errand).await?;
    let title = if row.state == KEPT { TASK_RETURN } else { TASK };
    let task = enqueue(call, &row.id, &row.name, title, &rights).await?;
    app::ActiveModel {
        id: Set(row.id.clone()),
        state: Set(INSTALLING.to_owned()),
        step: Set(step.to_owned()),
        error: Set(None),
        task: Set(Some(task.to_string())),
        options: Set(serde_json::to_value(options)?),
        updated_at: Set(call.require::<dyn Clock>()?.now()),
        ..Default::default()
    }
    .update(tx)
    .await?;
    call.emit(CHANGED, &json!({ "id": row.id }))?;
    Ok(Begun {
        id: row.id,
        step: step.to_owned(),
        task: TaskLink { id: task },
    })
}
