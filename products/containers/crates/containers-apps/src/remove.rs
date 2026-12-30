use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
};
use keel::sdk::serde_json;
use keel::types::{ErrorCode, TaskLink};
use keel_containers_core::api::known;
use keel_containers_publish::api::Websites;
use keel_containers_rules::names::OperationId;

use crate::access::{
    Asker, OF_THE_IMAGES, OF_THE_STACK, OF_THE_VOLUMES, OF_THE_WEBSITE, STACK_DELETE, STACK_GET,
    STACK_REMOVE,
};
use crate::advance::{Stack, read};
use crate::entity::{KEPT, Options, REMOVING, Removal, app, hold, may_be_removed};
use crate::machine::{Image, Volume, images, volumes};
use crate::task::{alive, enqueue, underway};
use crate::view::no_app;
use crate::{CHANGED, MANAGE};

const REMOVE: &str = "containers.app.remove";
const TASK_REMOVE: &str = "containers.app.task.remove";
const CONFIRM: &str = "containers.app.error.confirm";
const KEPT_ALREADY: &str = "containers.app.error.kept_already";
const NOT_SEEN: &str = "containers.app.error.no_answer";
const BELONGS: &str = "containers.app.error.belongs";
const ID_MAX: usize = 64;
const DOMAIN_MAX: usize = 253;

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppRemove")]
struct Wanted {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    data: bool,
    #[serde(default)]
    #[schemars(length(max = DOMAIN_MAX))]
    confirm: Option<String>,
    #[serde(default)]
    #[schemars(skip)]
    seen: Option<Seen>,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Seen {
    volumes: Vec<Volume>,
    images: Vec<Image>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppRemoval")]
struct Begun {
    id: String,
    task: TaskLink,
    left: Vec<Left>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppLeft")]
struct Left {
    kind: Leaving,
    name: String,
}

#[derive(Clone, Copy, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersAppLeftKind",
    rename_all = "snake_case"
)]
enum Leaving {
    Volume,
    Image,
    DnsRecord,
}

pub(crate) fn remove() -> FunctionDef {
    function::<Wanted, Begun>(REMOVE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<Wanted>| async move { begin(&call).await })
}

pub(crate) fn hooks(r: &mut Registrar) {
    r.before(REMOVE, look)
        .within(STACK_REMOVE, belongs)
        .within(STACK_DELETE, belongs);
}

async fn look(call: Call<Value>) -> Result<Before> {
    if call.params()["data"].as_bool() != Some(true) {
        return Ok(Before::Proceed);
    }
    let seen = Seen {
        volumes: volumes(&call).await?,
        images: images(&call).await?,
    };
    Ok(Before::Enrich(
        json!({ "seen": serde_json::to_value(seen)? }),
    ))
}

async fn belongs(call: Call<Value>) -> Result<()> {
    let Some(stack) = call.params()["id"].as_str() else {
        return Ok(());
    };
    let owner = hold::Entity::find()
        .filter(hold::Column::StackId.eq(stack))
        .one(call.tx()?)
        .await?;
    match owner {
        Some(owner) => Err(KeelError::conflict(BELONGS).param("name", owner.name)),
        None => Ok(()),
    }
}

async fn begin(call: &Call<Wanted>) -> Result<Begun> {
    let wanted = call.params();
    let tx = call.tx()?;
    let row = app::Entity::find_by_id(&wanted.id)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(no_app)?;
    if !may_be_removed(&row.state) {
        return Err(underway(&row));
    }
    if wanted.data && wanted.confirm.as_deref() != Some(row.domain.as_str()) {
        return Err(KeelError::validation(CONFIRM)
            .field("confirm")
            .param("domain", row.domain));
    }
    if row.state == KEPT && !wanted.data {
        return Err(KeelError::conflict(KEPT_ALREADY).param("name", row.name));
    }
    let mut rights = vec![OF_THE_STACK];
    if call.require::<dyn Websites>()?.is_here() {
        rights.push(OF_THE_WEBSITE);
    }
    if wanted.data {
        rights.extend([OF_THE_VOLUMES, OF_THE_IMAGES]);
    }
    let asker = Asker::of(call)?;
    for right in &rights {
        asker.admit(right)?;
    }

    let mut options = Options::of(&row)?;
    let left = left(call, &row, &options).await?;
    options.removal = Some(Removal { data: wanted.data });
    options.clearing = false;
    options.errand = alive(call, options.errand).await?;
    let task = enqueue(call, &row.id, &row.name, TASK_REMOVE, &rights).await?;
    app::ActiveModel {
        id: Set(row.id.clone()),
        state: Set(REMOVING.to_owned()),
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
        task: TaskLink { id: task },
        left,
    })
}

async fn left(call: &Call<Wanted>, row: &app::Model, options: &Options) -> Result<Vec<Left>> {
    let own = options.volumes.iter().map(|own| own.name.clone());
    let mut volumes: BTreeSet<String> = own.collect();
    volumes.extend(of_the_stack(call, row).await?);
    let mut images: Vec<String> = options.images.clone();
    if call.params().data {
        let seen = call.params().seen.as_ref();
        let seen = seen.ok_or_else(|| KeelError::unavailable(NOT_SEEN))?;
        let is_there = |name: &str| seen.volumes.iter().any(|one| one.name == name);
        let is_ours = |name: &str| {
            let mut own = options.volumes.iter();
            own.any(|own| own.name == name && own.is_among(&seen.volumes))
        };
        volumes.retain(|name| is_there(name) && !is_ours(name));
        let members = members(call, row).await?;
        images.retain(|image| is_needed(image, &seen.images, &members));
    } else if row.stack_id.is_none() {
        images.clear();
    }
    let named = |kind: Leaving| move |name: String| Left { kind, name };
    let images = images.iter().map(|image| {
        let name = image.split('@').next();
        name.unwrap_or_default().to_owned()
    });
    let record = options.dns_record && row.installed_at.is_some();
    Ok(volumes
        .into_iter()
        .map(named(Leaving::Volume))
        .chain(images.map(named(Leaving::Image)))
        .chain(record.then(|| named(Leaving::DnsRecord)(row.domain.clone())))
        .collect())
}

async fn of_the_stack(call: &Call<Wanted>, row: &app::Model) -> Result<Vec<String>> {
    let Some(stack) = &row.stack_id else {
        return Ok(Vec::new());
    };
    match call.invoke(STACK_GET, json!({ "id": stack })).await {
        Ok(stack) => Ok(read::<Stack>(stack)?.volumes),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

async fn members(call: &Call<Wanted>, row: &app::Model) -> Result<BTreeSet<String>> {
    let containers = known(call, &row.server_id).await?.containers.into_iter();
    let members = containers.filter(|one| one.project.as_deref() == Some(row.name.as_str()));
    Ok(members.map(|one| one.name).collect())
}

fn is_needed(image: &str, seen: &[Image], members: &BTreeSet<String>) -> bool {
    let digest = image.split_once('@').map(|(_, digest)| digest);
    digest.is_some_and(|digest| {
        let mut seen = seen.iter().filter(|one| one.is_of(digest));
        seen.any(|one| one.used_by.iter().any(|name| !is_member(name, members)))
    })
}

fn is_member(used_by: &str, members: &BTreeSet<String>) -> bool {
    members.contains(used_by)
        || used_by.rsplit_once('-').is_some_and(|(name, operation)| {
            members.contains(name) && ends_an_engine_name(operation)
        })
}

fn ends_an_engine_name(operation: &str) -> bool {
    !operation.bytes().any(|byte| byte.is_ascii_uppercase())
        && OperationId::new(operation.to_ascii_uppercase()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_member_by_its_name_or_its_engine_name_is_of_the_application() {
        let members = BTreeSet::from(["wordpress-db".to_owned()]);
        let operation = "01kdp3v7q2m8x4c6n9r5t1w0ye";
        for (used_by, wanted) in [
            ("wordpress-db".to_owned(), true),
            (format!("wordpress-db-{operation}"), true),
            ("wordpress-db-backup".to_owned(), false),
            (format!("wordpress-db-backup-{operation}"), false),
            (format!("wordpress-{operation}"), false),
            (format!("wordpress-db{operation}"), false),
            (
                format!("wordpress-db-{}", operation.to_ascii_uppercase()),
                false,
            ),
            (format!("wordpress-db-{}", &operation[1..]), false),
            (format!("wordpress-db-{operation}0"), false),
        ] {
            assert_eq!(is_member(&used_by, &members), wanted, "{used_by}");
        }
    }
}
