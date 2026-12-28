use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel::sdk::task::{CANCELLED_KEY, INTERRUPTED_KEY, TaskHandle};
use keel::types::Scope;
use keel_host::api::{
    Host, Origin, Patience, SoftwareAction, SoftwareList, SoftwareModule, SoftwareOptions,
    SoftwarePhase, SoftwarePresence, SoftwareProgram, SoftwareStage, SoftwareStepPhase,
    follow_software,
};

use crate::PRODUCT;
use crate::component::{ID, MARIADB, turned_off};
use crate::postgresql::POSTGRESQL;
use crate::servers::say;

pub(crate) const CLASS: &str = "hosting_database.engine";
pub(crate) const SEEN: &str = "seen";
const PHP: &str = "php";
const HOST_NOT_FOUND: &str = "host.error.not_found";
const HOST_FRAME: &str = "host.error.frame";
const POLICY: &str = "software.allow";

#[derive(Default)]
pub(crate) struct Underway(Mutex<BTreeMap<&'static str, SoftwareAction>>);

pub(crate) struct Turn {
    underway: Arc<Underway>,
    program: &'static str,
}

impl Underway {
    fn actions(&self) -> MutexGuard<'_, BTreeMap<&'static str, SoftwareAction>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn now(&self, program: &str) -> Option<SoftwareAction> {
        self.actions().get(program).copied()
    }

    pub(crate) fn begin(self: Arc<Self>, program: &'static str, action: SoftwareAction) -> Turn {
        self.actions().insert(program, action);
        Turn {
            underway: self,
            program,
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.underway.actions().remove(self.program);
    }
}

pub(crate) struct Attempt {
    pub(crate) marked: bool,
    pub(crate) begun: bool,
}

impl Attempt {
    pub(crate) fn left_no_trace(&self) -> bool {
        self.marked && !self.begun
    }

    pub(crate) fn keeps_the_mark(&self, refused: &KeelError) -> bool {
        match refused.key() {
            INTERRUPTED_KEY => true,
            CANCELLED_KEY => !self.left_no_trace(),
            _ => false,
        }
    }
}

pub(crate) struct Program {
    pub(crate) id: &'static str,
    pub(crate) unknown: &'static str,
    pub(crate) not_allowed: &'static str,
    pub(crate) barred: &'static str,
    pub(crate) kept: &'static str,
}

impl Program {
    pub(crate) fn of<'a>(&self, software: &'a SoftwareList) -> Result<&'a SoftwareProgram> {
        found(software, self.id).ok_or_else(|| KeelError::unavailable(self.unknown))
    }

    pub(crate) fn presence(&self, software: &SoftwareList) -> Result<SoftwarePresence> {
        Ok(self.of(software)?.state)
    }

    pub(crate) fn of_the_panel(&self, software: &SoftwareList) -> Result<SoftwarePresence> {
        let program = self.of(software)?;
        match program.foreign() {
            Some(refused) => Err(refused),
            None => Ok(program.state),
        }
    }

    pub(crate) fn allowed(&self, software: &SoftwareList) -> Result<()> {
        let program = self.of(software)?;
        if program.allowed {
            return Ok(());
        }
        let (setting, add) = match &program.missing {
            Some(missing) if missing.add.is_empty() => {
                return Err(KeelError::forbidden(self.barred)
                    .param("setting", missing.key.as_str())
                    .param("remove", self.id));
            }
            Some(missing) => (missing.key.as_str(), missing.add.join(", ")),
            None => (POLICY, self.id.to_owned()),
        };
        Err(KeelError::forbidden(self.not_allowed)
            .param("setting", setting)
            .param("add", add))
    }

    pub(crate) async fn take_away(
        &self,
        task: &TaskHandle,
        host: &Host<'_>,
        attempt: &mut Attempt,
    ) -> Result<()> {
        task.checkpoint(&json!({ "asked": self.id })).await?;
        let resumed = std::mem::replace(&mut attempt.begun, true);
        let job = match host.software().remove(self.id, &[]).await {
            Ok(job) => job,
            Err(refused) => {
                attempt.begun =
                    resumed || Patience::covers(&refused) || refused.key() == HOST_FRAME;
                return Err(refused);
            }
        };
        if let Err(failed) = follow_software(task, host, &job).await {
            attempt.begun = resumed || !stopped_at_the_check(host, &job).await;
            return Err(failed);
        }
        match self.presence(&host.software().list().await?)? {
            SoftwarePresence::Absent => Ok(()),
            SoftwarePresence::Installed | SoftwarePresence::Partial | SoftwarePresence::Foreign => {
                Err(KeelError::conflict(self.kept))
            }
        }
    }
}

pub(crate) struct PhpModule {
    pub(crate) id: &'static str,
    pub(crate) present: &'static str,
    pub(crate) absent: &'static str,
    pub(crate) failed: &'static str,
}

impl PhpModule {
    fn of<'a>(
        &self,
        software: &'a SoftwareList,
    ) -> Option<(&'a SoftwareProgram, &'a SoftwareModule)> {
        let php = found(software, PHP).filter(|php| php.state == SoftwarePresence::Installed)?;
        let module = php.modules.iter().find(|module| module.id == self.id)?;
        Some((php, module))
    }

    pub(crate) fn lacking<'a>(&self, software: &'a SoftwareList) -> Option<&'a SoftwareProgram> {
        self.of(software)
            .filter(|(_, module)| !module.installed && module.installable && module.allowed)
            .map(|(php, _)| php)
    }

    pub(crate) async fn finish<P>(
        &self,
        call: &Call<P>,
        task: &TaskHandle,
        host: &Host<'_>,
        wanted: bool,
    ) -> Result<()> {
        let added = if let Some(stop) = task.stop() {
            Err(task.stopped(stop))
        } else if wanted {
            self.add(call, task, host).await
        } else {
            Ok(())
        };
        let failed = added
            .as_ref()
            .is_err_and(|refused| refused.key() != INTERRUPTED_KEY);
        if wanted && failed {
            task.log(&spoken(call, self.failed, json!({}))?).await?;
        }
        added
    }

    async fn add<P>(&self, call: &Call<P>, task: &TaskHandle, host: &Host<'_>) -> Result<()> {
        let software = host.software().list().await?;
        let Some((_, module)) = self.of(&software) else {
            return task.log(&spoken(call, self.absent, json!({}))?).await;
        };
        if module.installed {
            return task.log(&spoken(call, self.present, json!({}))?).await;
        }
        let job = host
            .software()
            .install_with(PHP, &[self.id], &SoftwareOptions::default())
            .await?;
        follow_software(task, host, &job).await
    }
}

async fn stopped_at_the_check(host: &Host<'_>, job: &str) -> bool {
    match host.software().progress(job, 0).await {
        Ok(progress) => {
            [SoftwarePhase::Failed, SoftwarePhase::Interrupted].contains(&progress.state)
                && progress.steps.iter().any(|step| {
                    step.step == SoftwareStage::Check && step.state != SoftwareStepPhase::Done
                })
        }
        Err(unknown) => {
            tracing::warn!(
                job,
                error = %unknown,
                "the steps of the removal are not known, so it is taken as begun"
            );
            false
        }
    }
}

pub(crate) fn as_seen(seen: SoftwarePresence, now: SoftwarePresence, begun: bool) -> bool {
    now == seen || now == SoftwarePresence::Absent || (begun && now == SoftwarePresence::Partial)
}

fn is_stop(error: &KeelError) -> bool {
    matches!(error.key(), CANCELLED_KEY | INTERRUPTED_KEY)
}

pub(crate) async fn finish_running(task: &TaskHandle, host: &Host<'_>) -> Result<()> {
    let Some(job) = host.software().list().await?.job else {
        return Ok(());
    };
    let ours = match host.software().progress(&job, 0).await {
        Ok(progress) => {
            progress.state == SoftwarePhase::Running
                && [MARIADB, POSTGRESQL, PHP].contains(&progress.program.as_str())
        }
        Err(gone) if gone.key() == HOST_NOT_FOUND => false,
        Err(refused) => return Err(refused),
    };
    if !ours {
        return Ok(());
    }
    match follow_software(task, host, &job).await {
        Err(stopped) if is_stop(&stopped) => Err(stopped),
        Err(failed) => {
            tracing::warn!(
                job,
                error = failed.key(),
                "the change of the software begun before this task failed; the task goes on from what is there"
            );
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

pub(crate) async fn queued<P>(call: &Call<P>, function: &str, params: Value) -> Result<TaskRef> {
    let runner = call.require::<dyn TaskRunner>()?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![function.to_owned()]);
    let id = runner
        .enqueue(
            call.tx()?,
            TaskSpec {
                function: function.to_owned(),
                params,
                principal,
                class: CLASS.to_owned(),
                sequence: Vec::new(),
                resumable: true,
                request_id: Some(call.request_id().to_owned()),
            },
        )
        .await?;
    call.after_commit(move |_| async move { runner.wake(id).await });
    Ok(TaskRef::new(id))
}

pub(crate) fn running_task<'a, P>(
    call: &'a Call<P>,
    missing: &'static str,
) -> Result<&'a TaskHandle> {
    call.task().ok_or_else(|| KeelError::internal(missing))
}

pub(crate) fn origin<P>(call: &Call<P>) -> Origin {
    Origin::new(PRODUCT, call.principal(), call.request_id())
}

pub(crate) fn spoken<P>(call: &Call<P>, key: &str, params: Value) -> Result<String> {
    let texts = call.require::<dyn Texts>()?;
    Ok(say(texts.as_ref(), &call.principal().lang, key, params))
}

pub(crate) async fn refuse_off<P>(
    call: &Call<P>,
    db: &Db,
    program: &str,
    error: &str,
) -> Result<()> {
    let components = call.require::<dyn Components>()?;
    if !components.shown(ID)
        || components.paused(ID)
        || turned_off(components.as_ref(), db, program).await?
    {
        return Err(KeelError::conflict(error));
    }
    Ok(())
}

fn found<'a>(software: &'a SoftwareList, id: &str) -> Option<&'a SoftwareProgram> {
    software.programs.iter().find(|program| program.id == id)
}

pub(crate) fn shown_release(php: &SoftwareProgram) -> String {
    let version = php.version.as_deref().unwrap_or(php.release.as_str());
    let bare = version
        .split_once(':')
        .map_or(version, |(_, version)| version);
    bare.split(['.', '+', '-'])
        .take(2)
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;

    use super::*;

    const DEMO: Program = Program {
        id: "demo",
        unknown: "demo.error.unknown",
        not_allowed: "demo.error.not_allowed",
        barred: "demo.error.barred",
        kept: "demo.error.kept",
    };
    const MODULE: PhpModule = PhpModule {
        id: "demo",
        present: "demo.log.present",
        absent: "demo.log.absent",
        failed: "demo.log.failed",
    };

    fn software(demo: Value, php: Value) -> SoftwareList {
        let program = |id: &str, given: Value| {
            let mut program = json!({
                "id": id, "title": id, "release": "8.4", "state": "installed", "version": null,
                "packages": [], "services": [], "installable": true, "removable": true,
                "allowed": true, "missing": null, "modules": [],
            });
            for (key, value) in given.as_object().expect("an object") {
                program[key] = value.clone();
            }
            program
        };
        serde_json::from_value(json!({
            "job": null,
            "programs": [program(DEMO.id, demo), program(PHP, php)],
        }))
        .expect("the software of a host")
    }

    fn module(installed: bool, allowed: bool) -> Value {
        json!({
            "version": "8.4.29-1~deb13u1",
            "modules": [{
                "id": MODULE.id, "installed": installed, "version": null, "installable": true,
                "removable": true, "allowed": allowed, "missing": null,
            }],
        })
    }

    #[test]
    fn a_program_the_policy_lacks_is_refused_with_the_line_root_has_to_add() {
        let missing = json!({
            "allowed": false,
            "missing": { "key": "software.allow", "add": ["demo"] },
        });
        let refused = DEMO
            .allowed(&software(missing, json!({})))
            .expect_err("a refusal");
        assert_eq!(refused.key(), DEMO.not_allowed);
        assert_eq!(refused.params()["setting"], "software.allow");
        assert_eq!(refused.params()["add"], "demo");
        let denied = json!({
            "allowed": false,
            "missing": { "key": "software.deny", "add": [], "remove": ["demo"] },
        });
        let barred = DEMO
            .allowed(&software(denied, json!({})))
            .expect_err("a refusal");
        assert_eq!(barred.key(), DEMO.barred);
        assert_eq!(barred.params()["setting"], "software.deny");
        assert_eq!(barred.params()["remove"], "demo");
        DEMO.allowed(&software(json!({}), json!({})))
            .expect("an allowed program");
    }

    #[test]
    fn the_php_module_is_offered_only_where_php_is_installed_without_it_and_the_policy_allows_it() {
        let offered = software(json!({}), module(false, true));
        assert_eq!(
            MODULE.lacking(&offered).map(shown_release).as_deref(),
            Some("8.4")
        );
        let mut absent = module(false, true);
        absent["state"] = json!("absent");
        for php in [module(true, true), module(false, false), absent, json!({})] {
            assert!(MODULE.lacking(&software(json!({}), php)).is_none());
        }
    }

    #[test]
    fn an_interrupted_removal_keeps_its_mark_and_a_cancelled_one_only_after_it_began() {
        let kept = |begun: bool, key: &'static str| {
            let attempt = Attempt {
                marked: true,
                begun,
            };
            attempt.keeps_the_mark(&KeelError::conflict(key))
        };
        for (key, before, after) in [
            (INTERRUPTED_KEY, true, true),
            (CANCELLED_KEY, false, true),
            (HOST_FRAME, false, false),
        ] {
            assert_eq!(
                (kept(false, key), kept(true, key)),
                (before, after),
                "{key}"
            );
        }
    }

    #[test]
    fn a_removal_goes_on_only_from_the_state_it_was_asked_in_or_from_what_it_began() {
        use SoftwarePresence::{Absent, Installed, Partial};
        for (seen, now, begun, goes_on) in [
            (Installed, Installed, false, true),
            (Partial, Partial, false, true),
            (Installed, Absent, false, true),
            (Partial, Installed, false, false),
            (Absent, Installed, false, false),
            (Absent, Partial, false, false),
            (Installed, Partial, false, false),
            (Installed, Partial, true, true),
            (Partial, Installed, true, false),
        ] {
            assert_eq!(
                as_seen(seen, now, begun),
                goes_on,
                "{seen:?} {now:?} {begun}"
            );
        }
    }

    #[test]
    fn a_change_is_told_of_its_own_program_until_its_turn_ends() {
        let underway = Arc::new(Underway::default());
        let turn = Arc::clone(&underway).begin(MARIADB, SoftwareAction::Install);
        assert_eq!(underway.now(MARIADB), Some(SoftwareAction::Install));
        assert_eq!(underway.now(POSTGRESQL), None);
        drop(turn);
        assert_eq!(underway.now(MARIADB), None);
    }
}
