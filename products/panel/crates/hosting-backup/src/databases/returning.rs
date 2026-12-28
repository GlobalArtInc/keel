use std::path::PathBuf;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};
use keel::sdk::system::{TaskRunner, TaskSpec};
use keel::sdk::tokio::time::{Instant, sleep};
use keel::sdk::{TaskHandle, TaskStop};
use keel::types::Scope;
use keel_dbclient::api::{DbReturns, Return, Returned, Watch};
use keel_system::backup::api::Copies;
use keel_system::tasks::api::unfinished;

use super::NAME_MAX;
use super::fit::{Fit, Pick, fit, found, stem_of};
use super::functions::finished;
use super::making::{SERVER_GONE, known};
use super::record::ending_sessions;
use super::returned::{self, ActiveModel, DONE, Entity, Model, WAITING, moved};
use super::row::{self, RUNNING};
use super::vault::{Vault, file_of};
use super::withdrawn::{Cleared, EXISTS, clear};
use crate::back::Found;
use crate::run::{SETTLE_PAUSE, Taking, note};
use crate::{MANAGE, STATE_ERROR, told};

pub(super) const RESTORE: &str = "hosting.backup.database.restore";
const APPLY: &str = "hosting.backup.database.restore.apply";
const CLASS: &str = "hosting.backup.return";
const RETURNING: &str = "hosting.backup.database.error.returning";
const EXTENSIONS: &str = "hosting.backup.database.error.extensions";
const BUSY: &str = "dbclient.error.busy";
const RESTORE_FILE: &str = "dbclient.error.restore_file";
const RESTORE_LOGIN: &str = "dbclient.error.restore_login";
const PAUSES: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(300),
    Duration::from_secs(900),
];
const STEP: Duration = Duration::from_millis(500);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Wanted {
    id: Id,
    #[schemars(length(min = 1, max = NAME_MAX))]
    stem: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PutBack {
    restored: String,
    server: String,
}

pub(crate) fn restore() -> FunctionDef {
    function::<Pick, TaskRef>(RESTORE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(ActionScreen::new("hosting.backup.database.restore.title"))
        .handler(|call: Call<Pick>| async move { queued(&call).await })
}

async fn queued(call: &Call<Pick>) -> Result<TaskRef> {
    let tx = call.tx()?;
    let id = &call.params().id;
    let text = id.to_string();
    row::Entity::find_by_id(text.as_str())
        .lock_exclusive()
        .one(tx)
        .await?;
    let copy = finished(tx, id).await?;
    let server = known(call, &copy.server_id).await?;
    found(call, &copy).await?;
    let class = format!("{CLASS}.{}", server.id);
    let underway = unfinished(tx, &class, APPLY).await?;
    if underway.iter().any(|params| params["id"] == text) {
        return Err(KeelError::conflict(RETURNING).param("id", text));
    }
    let runner = call.require::<dyn TaskRunner>()?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![APPLY.to_owned()]);
    let task = TaskSpec {
        function: APPLY.to_owned(),
        params: json!({ "id": text, "stem": stem_of(call, &copy) }),
        principal,
        class,
        sequence: Vec::new(),
        resumable: false,
        request_id: Some(call.request_id().to_owned()),
    };
    let task = runner.enqueue(tx, task).await?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(TaskRef::new(task))
}

pub(crate) fn restore_apply() -> FunctionDef {
    function::<Wanted, PutBack>(APPLY)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .unowned()
        .internal()
        .class(CLASS)
        .handler(|call: Call<Wanted>| async move { put_back(&call).await })
}

async fn put_back(call: &Call<Wanted>) -> Result<PutBack> {
    let Wanted { id, stem } = call.params();
    let copy = finished(call.db(), id).await?;
    let fit = fit(call, &copy).await?;
    if let Some(waiting) = returned::waiting(call.db(), &copy.id).await? {
        if let Some(back) = resumed(call, &copy, &fit, &waiting).await? {
            return Ok(back);
        }
        known(call, &copy.server_id).await?;
    }
    anew(call, &copy, &fit, stem).await
}

async fn resumed<P>(
    call: &Call<P>,
    copy: &row::Model,
    fit: &Fit,
    waiting: &Model,
) -> Result<Option<PutBack>> {
    let _turn = call.require::<Taking>()?.begin(&waiting.id);
    let ended = gone_on(call, copy, fit, waiting).await;
    discarded(call, waiting).await;
    ended
}

async fn gone_on<P>(
    call: &Call<P>,
    copy: &row::Model,
    fit: &Fit,
    waiting: &Model,
) -> Result<Option<PutBack>> {
    let file = staged(call, copy, fit, waiting)
        .await
        .map_err(|error| outward(call, waiting, error))?;
    let running = ActiveModel {
        state: Set(RUNNING.to_owned()),
        finished_at: Set(None),
        ..Default::default()
    };
    let Some(row) = moved(call.db(), &waiting.id, WAITING, running).await? else {
        return Ok(None);
    };
    let returned = attempted(call, fit, &row, file).await;
    concluded(call, fit, &row, returned).await.map(Some)
}

async fn anew<P>(call: &Call<P>, copy: &row::Model, fit: &Fit, stem: &str) -> Result<PutBack> {
    let restored = fit.name(stem)?;
    let id = Id::generate().to_string();
    let _turn = call.require::<Taking>()?.begin(&id);
    let row = ActiveModel {
        id: Set(id),
        backup_id: Set(copy.id.clone()),
        server_id: Set(fit.server.id.clone()),
        server_name: Set(fit.server.name.clone()),
        database: Set(copy.database.clone()),
        owner: Set(copy.owner.clone()),
        restored: Set(restored),
        state: Set(RUNNING.to_owned()),
        error: Set(None),
        commands: Set(None),
        left_out: Set(None),
        login_left: Set(None),
        remains: Set(None),
        whole: Set(false),
        cleared: Set(false),
        created_at: Set(call.require::<dyn Clock>()?.now()),
        finished_at: Set(None),
    }
    .insert(call.db())
    .await?;
    let returned = match staged(call, copy, fit, &row).await {
        Ok(file) => attempted(call, fit, &row, file).await,
        Err(error) => Err(error),
    };
    discarded(call, &row).await;
    concluded(call, fit, &row, returned).await
}

async fn discarded<P>(call: &Call<P>, row: &Model) {
    let discarded = match call.require::<Vault>() {
        Ok(vault) => vault.discard(&row.id).await,
        Err(error) => Err(error),
    };
    if let Err(error) = discarded {
        tracing::warn!(
            id = %row.id,
            error = %error,
            "the file a copy of a database was put back from could not be removed; the hourly job tries again"
        );
    }
}

async fn staged<P>(call: &Call<P>, copy: &row::Model, fit: &Fit, row: &Model) -> Result<PathBuf> {
    say(
        call,
        &format!(
            "putting the copy of the database {} back into the database {} of the server {}",
            row.database, row.restored, row.server_name
        ),
    )
    .await;
    let vault = call.require::<Vault>()?;
    vault.ready().await?;
    vault.discard(&row.id).await?;
    let file = vault.draft(&file_of(&row.id))?;
    match &fit.found {
        Found::Here(_) => vault.borrow(&copy.file, &row.id).await?,
        Found::Stored {
            copy: stored,
            bytes,
        } => {
            say(
                call,
                &format!(
                    "the copy is not on this server any more, so its {bytes} bytes are taken from the storage"
                ),
            )
            .await;
            let task = call.task();
            let stopped = || task.is_some_and(TaskHandle::is_stopping);
            call.require::<dyn Copies>()?
                .fetch(call.db(), *stored, &file, &stopped)
                .await?;
            say(call, "the copy has arrived from the storage").await;
        }
    }
    match stop_of(call) {
        Some((task, stop)) => Err(task.stopped(stop)),
        None => Ok(file),
    }
}

async fn attempted<P>(call: &Call<P>, fit: &Fit, row: &Model, file: PathBuf) -> Result<Returned> {
    let what = Return {
        id: row.claim(),
        source: row.database.clone(),
        owner: row.owner.clone(),
        database: row.restored.clone(),
        file,
        sha256: fit.digest.clone(),
        major: fit.major,
        shape: fit.shape.clone(),
    };
    patiently(call, fit, &what).await
}

async fn patiently<P>(call: &Call<P>, fit: &Fit, what: &Return) -> Result<Returned> {
    let returns = call.require::<dyn DbReturns>()?;
    for pause in PAUSES {
        match returns.put_back(&fit.target, what, watch(call)).await {
            Err(busy) if busy.key() == BUSY => {
                say(
                    call,
                    &format!(
                        "the server is busy with another change; trying again in {} s",
                        pause.as_secs()
                    ),
                )
                .await;
                if !rested(call, pause).await {
                    return Err(busy);
                }
            }
            outcome => return outcome,
        }
    }
    returns.put_back(&fit.target, what, watch(call)).await
}

fn watch<P>(call: &Call<P>) -> Watch {
    let task = call.task().cloned();
    Watch::new(
        move || task.as_ref().is_some_and(TaskHandle::is_stopping),
        |_| {},
    )
}

fn stop_of<P>(call: &Call<P>) -> Option<(&TaskHandle, TaskStop)> {
    let task = call.task()?;
    Some((task, task.stop()?))
}

async fn rested<P>(call: &Call<P>, pause: Duration) -> bool {
    let until = Instant::now() + pause;
    while Instant::now() < until {
        if stop_of(call).is_some() {
            return false;
        }
        sleep(STEP).await;
    }
    true
}

async fn concluded<P>(
    call: &Call<P>,
    fit: &Fit,
    row: &Model,
    returned: Result<Returned>,
) -> Result<PutBack> {
    let back = PutBack {
        restored: row.restored.clone(),
        server: row.server_name.clone(),
    };
    match returned {
        Ok(Returned::Done {
            left_out,
            login_left,
            mut handover,
        }) => {
            say(call, &format!("the copy is back in {}", row.restored)).await;
            let left_out = (!left_out.is_empty()).then(|| left_out.join(", "));
            if let Some(names) = &left_out {
                say(call, &format!("did not come back: {names}")).await;
            }
            if let Some(login) = &login_left {
                say(call, &format!("the login {login} stays on the server")).await;
            }
            handover.push(ending_sessions(&row.restored));
            let done = ActiveModel {
                commands: Set(Some(handover.join("\n"))),
                left_out: Set(left_out),
                login_left: Set(login_left),
                ..Default::default()
            };
            settled(call, row, DONE, done).await?;
            Ok(back)
        }
        Ok(Returned::Waiting {
            extensions,
            commands,
        }) => {
            let told = ActiveModel {
                commands: Set(Some(commands.join("\n"))),
                ..Default::default()
            };
            waits(call, fit, row, told).await?;
            Err(KeelError::conflict(EXTENSIONS).param("extensions", extensions.join(", ")))
        }
        Err(error) => {
            let is_taken = error.key() == EXISTS;
            let is_untouched = is_untouched(row, &error);
            let outward = outward(call, row, error);
            if is_untouched {
                waits(call, fit, row, Default::default()).await?;
                return Err(outward);
            }
            let (cleared, remains, whole) = match clear(call, &fit.target, row, is_taken).await {
                Cleared::Whole => {
                    say(call, &format!("the copy is back in {}", row.restored)).await;
                    let done = ActiveModel {
                        commands: Set(None),
                        ..Default::default()
                    };
                    settled(call, row, DONE, done).await?;
                    return Ok(back);
                }
                Cleared::Nothing => (true, None, false),
                Cleared::Left { remains, is_whole } => (false, remains, is_whole),
            };
            let failed = ActiveModel {
                error: Set(Some(told::written(&outward))),
                commands: Set(None),
                cleared: Set(cleared),
                remains: Set(remains),
                whole: Set(whole),
                ..Default::default()
            };
            if let Err(refused) = settled(call, row, STATE_ERROR, failed).await {
                tracing::error!(
                    id = %row.id,
                    error = %refused,
                    "it could not be written down that a copy of a database did not come back; the hourly job does it"
                );
            }
            Err(outward)
        }
    }
}

fn is_untouched(row: &Model, error: &KeelError) -> bool {
    row.commands.is_some() && matches!(error.key(), RESTORE_FILE | RESTORE_LOGIN)
}

fn outward<P>(call: &Call<P>, row: &Model, error: KeelError) -> KeelError {
    let Some((task, stop)) = stop_of(call) else {
        return error;
    };
    tracing::info!(
        id = %row.id,
        error = %error,
        "a copy of a database is not put back any further, since its task was stopped"
    );
    task.stopped(stop)
}

async fn waits<P>(call: &Call<P>, fit: &Fit, row: &Model, told: ActiveModel) -> Result<()> {
    if settled(call, row, WAITING, told).await?.is_some() {
        return Ok(());
    }
    clear(call, &fit.target, row, false).await;
    Err(KeelError::not_found(SERVER_GONE).param("server", row.server_id.as_str()))
}

async fn settled<P>(
    call: &Call<P>,
    row: &Model,
    state: &str,
    outcome: ActiveModel,
) -> Result<Option<Model>> {
    let db = call.db();
    let outcome = ActiveModel {
        state: Set(state.to_owned()),
        finished_at: Set(Some(call.require::<dyn Clock>()?.now())),
        ..outcome
    };
    let refused = match moved(db, &row.id, RUNNING, outcome.clone()).await {
        Ok(settled) => return Ok(settled),
        Err(refused) => refused,
    };
    tracing::warn!(
        id = %row.id,
        error = %refused,
        "the outcome of the return of a database could not be written; it is written once more"
    );
    sleep(SETTLE_PAUSE).await;
    if let Some(settled) = moved(db, &row.id, RUNNING, outcome).await? {
        return Ok(Some(settled));
    }
    Ok(Entity::find_by_id(row.id.as_str())
        .one(db)
        .await?
        .filter(|settled| settled.state == state))
}

async fn say<P>(call: &Call<P>, line: &str) {
    if let Err(error) = note(call, line).await {
        tracing::warn!(error = %error, "a line of the journal of a return could not be written");
    }
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::DateTime;

    use super::*;

    #[test]
    fn only_a_return_that_waited_and_was_refused_before_its_data_waits_again() {
        let row = |commands: Option<&str>| Model {
            id: Id::generate().to_string(),
            backup_id: "copy".to_owned(),
            server_id: "remote".to_owned(),
            server_name: "Remote".to_owned(),
            database: "shop".to_owned(),
            owner: None,
            restored: "shop_restored_20261226".to_owned(),
            state: RUNNING.to_owned(),
            error: None,
            commands: commands.map(str::to_owned),
            left_out: None,
            login_left: None,
            remains: None,
            whole: false,
            cleared: false,
            created_at: DateTime::UNIX_EPOCH,
            finished_at: None,
        };
        let resumed = row(Some("CREATE EXTENSION x;"));
        for (key, is_kept) in [
            (RESTORE_LOGIN, true),
            (RESTORE_FILE, true),
            (BUSY, false),
            (EXISTS, false),
            ("dbclient.error.restore_failed", false),
            ("dbclient.error.restore_stopped", false),
        ] {
            let error = KeelError::unavailable(key);
            assert_eq!(is_untouched(&resumed, &error), is_kept, "{key}");
            assert!(!is_untouched(&row(None), &error), "{key}");
        }
    }
}
