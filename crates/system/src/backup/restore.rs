use std::collections::BTreeSet;

use keel_sdk::prelude::*;
use keel_sdk::system::{Backups, TaskRunner, TaskSpec};
use keel_sdk::types::Scope;

use super::back::{Found, brought, missing};
use super::create::{CLASS, ERROR_INLINE};
use super::schedule::{Working, unstopped};
use super::{APPLY, RESTORE};
use crate::tasks::api::unfinished;

pub const PROGRESS_CHECK: &str = "backup.progress.check";
pub const PROGRESS_REQUEST: &str = "backup.progress.request";
const PROGRESS_FETCH: &str = "backup.progress.fetch";
pub(super) const NAME_PATTERN: &str = r"^[A-Za-z0-9][A-Za-z0-9._-]*\.tar\.zst$";
pub(super) const NAME_MAX: usize = 255;
const STEPS: u64 = 2;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub(super) struct Pick {
    #[schemars(length(min = 1, max = NAME_MAX), regex(pattern = NAME_PATTERN))]
    pub archive: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub(super) struct Requested {
    pub(super) archive: String,
    pub(super) keel: String,
    pub(super) products: Vec<String>,
    pub(super) tables: u32,
    pub(super) secret_key: bool,
    pub(super) request: String,
    pub(super) requested_by: String,
}

pub(super) fn restore() -> FunctionDef {
    function::<Pick, TaskRef>(RESTORE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .ui(ActionScreen::new("backup.restore.title"))
        .handler(|call: Call<Pick>| async move {
            let name = call.params().archive.as_str();
            Found::to_restore(&call, name).await?;
            let mut principal = call.principal().clone();
            principal.scope = Scope::Functions(vec![APPLY.to_owned()]);
            let runner = call.require::<dyn TaskRunner>()?;
            let task = runner
                .enqueue(
                    call.tx()?,
                    TaskSpec {
                        function: APPLY.to_owned(),
                        params: json!({ "archive": name }),
                        principal,
                        class: CLASS.to_owned(),
                        sequence: Vec::new(),
                        resumable: false,
                        request_id: Some(call.request_id().to_owned()),
                    },
                )
                .await?;
            call.after_commit(move |_| async move { runner.wake(task).await });
            Ok(TaskRef::new(task))
        })
}

pub(super) async fn restoring(db: &Db) -> Result<BTreeSet<String>> {
    let restores = unfinished(db, CLASS, APPLY).await?;
    Ok(restores
        .iter()
        .filter_map(|params| params["archive"].as_str())
        .map(str::to_owned)
        .collect())
}

pub(super) fn apply() -> FunctionDef {
    function::<Pick, Requested>(APPLY)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .handler(|call: Call<Pick>| async move {
            let task = call
                .task()
                .ok_or_else(|| KeelError::internal(ERROR_INLINE))?;
            let backups = call.require::<dyn Backups>()?;
            let working = call.require::<Working>()?;
            let name = call.params().archive.as_str();
            let _used = working.using(name).await;
            let (path, fetched) = match Found::to_restore(&call, name).await? {
                Found::Here { path } => (path, 0),
                Found::There { copy, .. } => {
                    task.progress(0, Some(STEPS + 1), Some(PROGRESS_FETCH))
                        .await?;
                    (brought(&call, task, copy, name).await?, 1)
                }
            };
            let steps = STEPS + fetched;
            task.progress(fetched, Some(steps), Some(PROGRESS_CHECK))
                .await?;
            let manifest = backups.inspect(&path).await?;
            backups.admits(&manifest)?;
            task.log(&format!(
                "{name} was taken by keel {} at {} with {} table(s) and the products {}",
                manifest.keel,
                manifest.at.to_rfc3339(),
                manifest.tables.len(),
                manifest
                    .products
                    .iter()
                    .map(|product| product.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .await?;
            task.progress(fetched + 1, Some(steps), Some(PROGRESS_REQUEST))
                .await?;
            let requested_by = call.principal().login.clone();
            let request = {
                let _files = working.files().await;
                unstopped(task)?;
                if !path.is_file() {
                    return Err(missing(name));
                }
                backups.request_restore(&path, &requested_by).await?
            };
            task.log(&format!(
                "the restore request is written to {}; the service restores the archive before it opens its port at the next start, which the operator triggers with a restart",
                request.display()
            ))
            .await?;
            task.progress(steps, Some(steps), Some(PROGRESS_REQUEST))
                .await?;
            Ok(Requested {
                archive: path.display().to_string(),
                keel: manifest.keel.clone(),
                products: manifest
                    .products
                    .iter()
                    .map(|product| product.id.clone())
                    .collect(),
                tables: u32::try_from(manifest.tables.len()).unwrap_or(u32::MAX),
                secret_key: manifest.secret_key,
                request: request.display().to_string(),
                requested_by,
            })
        })
}

#[cfg(test)]
mod tests {
    use keel_sdk::serde_json;

    use super::*;

    #[test]
    fn a_restore_is_asked_for_in_a_write_and_done_by_a_task_without_one() {
        let def = restore();
        assert_eq!(def.name(), RESTORE);
        assert_eq!(def.mode(), Mode::Write);
        assert_eq!(def.access().level, Level::Admin);
        let descriptor = serde_json::to_value(def.descriptor().expect("compiles")).unwrap();
        assert_eq!(descriptor["ui"]["title"], json!("backup.restore.title"));
        assert_eq!(descriptor["params"]["required"], json!(["archive"]));
        assert_eq!(
            descriptor["params"]["properties"]["archive"]["maxLength"],
            json!(255)
        );
        assert_eq!(
            descriptor["params"]["properties"]["archive"]["pattern"],
            json!(NAME_PATTERN)
        );
        let def = apply();
        assert!(def.is_internal());
        assert_eq!(def.mode(), Mode::Read);
        assert_eq!(def.access().level, Level::Admin);
        assert_eq!(def.class(), CLASS);
    }
}
