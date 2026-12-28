use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel::sdk::task::{CANCELLED_KEY, INTERRUPTED_KEY, TaskHandle};
use keel::types::Scope;
use keel_host::api::{
    Host, HostExecutor, Origin, Patience, SoftwareModule, SoftwarePresence, SoftwareProgram,
    follow_software, upstream_version,
};

use crate::{PRODUCT, site};

pub(crate) const SAVE: &str = "hosting.site.php.module.save";
const PAGE: &str = "hosting.site.php.modules";
const RELEASES: &str = "hosting.site.php.release.options";
const MODULES: &str = "hosting.site.php.module.options";
const FOLLOW: &str = "hosting.site.php.module.follow";
const CLASS: &str = "hosting.site.php";
const PROGRAM: &str = "php";
const INSTALLED: &str = "installed";
const TICKS_MAX: u32 = 64;
const AGENT_BUSY: &str = "host.error.busy";
const BUSY: &str = "hosting.site.error.php_busy";
const NOTHING: &str = "hosting.site.error.php_nothing";
const DENIED: &str = "hosting.site.error.php_denied";
const BARRED: &str = "hosting.site.error.php_barred";
const CHANGED: &str = "hosting.site.error.php_changed";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Unasked {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct ReleaseTick {
    #[schemars(extend("x-ui" = json!({ "key": true })))]
    version: String,
    #[serde(default)]
    installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    seen: Option<BTreeSet<String>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct ModuleTick {
    #[schemars(extend("x-ui" = json!({ "key": true })))]
    name: String,
    installed: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PageView {
    versions: Vec<ReleaseTick>,
    modules: Vec<ModuleTick>,
    used: String,
    only: String,
    restart: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Save {
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "options": RELEASES }), "x-ui" = json!({ "control": "matrix", "helpFrom": "only" })))]
    versions: Vec<ReleaseTick>,
    #[serde(default)]
    #[schemars(with = "Vec<ModuleTick>", length(max = TICKS_MAX), extend("x-keel" = json!({ "options": MODULES }), "x-ui" = json!({ "control": "matrix" })))]
    modules: Option<Vec<ModuleTick>>,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Followed {
    job: String,
    #[serde(default)]
    then: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Second {
    job: Option<String>,
}

struct Words {
    texts: Arc<dyn Texts>,
    lang: String,
}

impl Words {
    fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.clone(),
        })
    }

    fn known(&self, key: &str, params: Value) -> Option<String> {
        self.texts.text(&self.lang, key, &params)
    }

    fn say(&self, key: &str, params: Value) -> String {
        self.known(key, params).unwrap_or_else(|| key.to_owned())
    }
}

fn release(program: &SoftwareProgram) -> String {
    program
        .version
        .as_deref()
        .map(upstream_version)
        .and_then(|full| {
            let mut parts = full.split('.');
            Some(format!("{}.{}", parts.next()?, parts.next()?))
        })
        .unwrap_or_else(|| program.release.clone())
}

async fn catalogue(host: &Host<'_>) -> Result<(Option<String>, SoftwareProgram)> {
    let list = host.software().list().await?;
    let program = list
        .programs
        .into_iter()
        .find(|program| program.id == PROGRAM)
        .ok_or_else(|| KeelError::internal("hosting.site.error.php_catalogue"))?;
    Ok((list.job, program))
}

fn installed_of(program: &SoftwareProgram) -> BTreeSet<String> {
    program
        .modules
        .iter()
        .filter(|module| module.installed)
        .map(|module| module.id.clone())
        .collect()
}

async fn sites_on<P>(call: &Call<P>, version: &str) -> Result<u64> {
    Ok(site::Entity::find()
        .filter(site::Column::Php.eq(version))
        .count(call.db())
        .await?)
}

pub(crate) fn page() -> FunctionDef {
    function::<Unasked, PageView>(PAGE)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Unasked>| async move { viewed(&call).await })
}

async fn viewed(call: &Call<Unasked>) -> Result<PageView> {
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let words = Words::of(call)?;
    let (job, program) = catalogue(&host).await?;
    let system = host.system_info().await?.os;
    let version = release(&program);
    let present = program.state != SoftwarePresence::Absent;
    let used = if present {
        let count = sites_on(call, &version).await?;
        let key = if count == 1 {
            "hosting.site.php.used_one"
        } else {
            "hosting.site.php.used"
        };
        words.say(key, json!({ "count": count, "version": version }))
    } else {
        words.say("hosting.site.php.absent", Value::Null)
    };
    let only = match system {
        _ if !present => String::new(),
        Some(system) => words.say(
            "hosting.site.php.only_named",
            json!({ "system": system, "version": version }),
        ),
        None => words.say("hosting.site.php.only", json!({ "version": version })),
    };
    let restart = if job.is_some() {
        words.say("hosting.site.php.busy", Value::Null)
    } else {
        words.say("hosting.site.php.restart", json!({ "version": version }))
    };
    Ok(PageView {
        versions: vec![ReleaseTick {
            version,
            installed: present,
            seen: Some(installed_of(&program)),
        }],
        modules: program
            .modules
            .into_iter()
            .filter(|module| module.installed)
            .map(|module| ModuleTick {
                name: module.id,
                installed: true,
            })
            .collect(),
        used,
        only,
        restart,
    })
}

pub(crate) fn releases() -> FunctionDef {
    function::<OptionsQuery, Choices>(RELEASES)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
            let (_, program) = catalogue(&host).await?;
            let system = host.system_info().await?.os;
            let version = release(&program);
            let full = program.version.as_deref().map(upstream_version);
            let hint: Vec<String> = [full, system].into_iter().flatten().collect();
            let choice = Choice {
                hint: (!hint.is_empty()).then(|| hint.join(", ")),
                locked: vec![INSTALLED.to_owned()],
                ..Choice::new(version.clone(), version)
            };
            Ok(Choices {
                data: vec![choice],
                more: false,
                total: None,
            })
        })
}

fn choice(program: &SoftwareProgram, module: &SoftwareModule, words: &Words) -> Choice {
    let reason = match &module.missing {
        _ if program.state == SoftwarePresence::Absent => None,
        Some(missing) if !module.allowed && missing.add.is_empty() => Some(words.say(
            "hosting.site.php.reason.barred",
            json!({ "remove": PROGRAM, "key": missing.key }),
        )),
        Some(missing) if !module.allowed => Some(words.say(
            "hosting.site.php.reason.denied",
            json!({ "add": missing.add.join(", "), "key": missing.key }),
        )),
        _ if module.installed && !module.removable => {
            Some(words.say("hosting.site.php.reason.part", Value::Null))
        }
        _ => None,
    };
    let purpose = words.known(
        &format!("hosting.site.php.purpose.{}", module.id),
        Value::Null,
    );
    let hint: Vec<String> = [purpose, reason].into_iter().flatten().collect();
    let changeable = module.allowed
        && if module.installed {
            module.removable
        } else {
            module.installable
        };
    Choice {
        hint: (!hint.is_empty()).then(|| hint.join("; ")),
        locked: if changeable {
            Vec::new()
        } else {
            vec![INSTALLED.to_owned()]
        },
        ..Choice::new(module.id.clone(), module.id.clone())
    }
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(MODULES)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
            let words = Words::of(&call)?;
            let (_, program) = catalogue(&host).await?;
            let mut data: Vec<Choice> = program
                .modules
                .iter()
                .map(|module| choice(&program, module, &words))
                .collect();
            data.sort_by(|left, right| left.value.cmp(&right.value));
            Ok(Choices {
                data,
                more: false,
                total: None,
            })
        })
}

pub(crate) fn save() -> FunctionDef {
    function::<Save, TaskRef>(SAVE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("hosting.site.php.title")
            .read(PAGE)
            .page("versions", ["versions"])
            .hint_from("used")
            .page("modules", ["modules"])
            .hint_from("restart")
            .note("hosting.site.php.module.note.removal")
            .note_tone(NoteTone::Warning))
        .handler(|call: Call<Save>| async move { change(&call).await })
}

async fn change(call: &Call<Save>) -> Result<TaskRef> {
    let Some(ticks) = &call.params().modules else {
        return Err(KeelError::conflict(NOTHING));
    };
    let executor = call.require::<dyn HostExecutor>()?;
    let runner = call.require::<dyn TaskRunner>()?;
    let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let (running, program) = catalogue(&host).await?;
    if running.is_some() {
        return Err(KeelError::conflict(BUSY));
    }
    let unknown = ticks
        .iter()
        .any(|tick| program.modules.iter().all(|module| module.id != tick.name));
    if unknown {
        return Err(KeelError::validation("hosting.site.error.php_module").field("modules"));
    }
    let installed = installed_of(&program);
    let seen: Vec<&BTreeSet<String>> = call
        .params()
        .versions
        .iter()
        .filter_map(|release| release.seen.as_ref())
        .collect();
    if seen.iter().any(|seen| **seen != installed) {
        return Err(KeelError::conflict(CHANGED));
    }
    let whole_page = !seen.is_empty();
    let named: BTreeSet<&str> = ticks.iter().map(|tick| tick.name.as_str()).collect();
    let wanted: BTreeSet<&str> = ticks
        .iter()
        .filter(|tick| tick.installed)
        .map(|tick| tick.name.as_str())
        .collect();
    let (removed, added): (Vec<&SoftwareModule>, Vec<&SoftwareModule>) = program
        .modules
        .iter()
        .filter(|module| whole_page || named.contains(module.id.as_str()))
        .filter(|module| module.installed != wanted.contains(module.id.as_str()))
        .partition(|module| module.installed);
    if removed.is_empty() && added.is_empty() {
        return Err(KeelError::conflict(NOTHING));
    }
    if !removed.is_empty()
        && let Some(missing) = added
            .iter()
            .filter(|module| !module.allowed)
            .find_map(|module| module.missing.as_ref())
    {
        let refused = if missing.add.is_empty() {
            KeelError::forbidden(BARRED).param("remove", PROGRAM)
        } else {
            KeelError::forbidden(DENIED).param("add", missing.add.join(", "))
        };
        return Err(refused.param("key", missing.key.as_str()));
    }
    let removed: Vec<&str> = removed.iter().map(|module| module.id.as_str()).collect();
    let added: Vec<&str> = added.iter().map(|module| module.id.as_str()).collect();
    let software = host.software();
    let (job, then) = if removed.is_empty() {
        (software.install(PROGRAM, &added).await?, Vec::new())
    } else {
        (software.remove(PROGRAM, &removed).await?, added)
    };
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![FOLLOW.to_owned()]);
    let task = runner
        .spawn(TaskSpec {
            function: FOLLOW.to_owned(),
            params: json!({ "job": job, "then": then }),
            principal,
            class: CLASS.to_owned(),
            sequence: Vec::new(),
            resumable: true,
            request_id: Some(call.request_id().to_owned()),
        })
        .await?;
    Ok(TaskRef::new(task))
}

pub(crate) fn follow() -> FunctionDef {
    function::<Followed, Followed>(FOLLOW)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .handler(|call: Call<Followed>| async move {
            let task = call
                .task()
                .ok_or_else(|| KeelError::internal("hosting.site.error.php_task"))?;
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
            let Followed { job, then } = call.params();
            let words = Words::of(&call)?;
            let resumed = task.resume_from::<Second>()?;
            let second = match resumed {
                Some(Second { job: Some(second) }) => Some(second),
                earlier => {
                    let mut missing = then.clone();
                    let started = async {
                        if earlier.is_none() {
                            follow_software(task, &host, job).await?;
                        }
                        install_then(task, &host, then, earlier.is_some(), &mut missing).await
                    }
                    .await;
                    match started {
                        Ok(second) => second,
                        Err(error) => {
                            tell_missing(task, &words, &missing).await;
                            return Err(error);
                        }
                    }
                }
            };
            if let Some(second) = second {
                task.checkpoint(&Second {
                    job: Some(second.clone()),
                })
                .await?;
                follow_software(task, &host, &second).await?;
            }
            Ok(call.params().clone())
        })
}

async fn tell_missing(task: &TaskHandle, words: &Words, missing: &[String]) {
    if missing.is_empty() {
        return;
    }
    let modules = missing.join(", ");
    let line = words.say(
        "hosting.site.php.module.unfinished",
        json!({ "modules": modules }),
    );
    if let Err(error) = task.log(&line).await {
        tracing::error!(
            modules,
            error = %error,
            "the log of a task could not say which PHP modules are not installed"
        );
    }
}

async fn install_then(
    task: &TaskHandle,
    host: &Host<'_>,
    wanted: &[String],
    mut repeat: bool,
    missing: &mut Vec<String>,
) -> Result<Option<String>> {
    let mut patience = Patience::default();
    let mut unanswered = false;
    let mut passed = None;
    while !wanted.is_empty() {
        if let Some(stop) = task.stop() {
            return Err(task.stopped(stop));
        }
        let (running, program) = match catalogue(host).await {
            Ok(found) => found,
            Err(error) if Patience::covers(&error) => {
                patience.wait(error).await?;
                continue;
            }
            Err(error) => return Err(error),
        };
        let installed = installed_of(&program);
        missing.retain(|module| !installed.contains(module));
        if let Some(job) = running.filter(|job| passed.as_ref() != Some(job)) {
            match follow_software(task, host, &job).await {
                Err(failed) if matches!(failed.key(), CANCELLED_KEY | INTERRUPTED_KEY) => {
                    return Err(failed);
                }
                Err(failed) if Patience::covers(&failed) => {
                    patience.wait(failed).await?;
                    continue;
                }
                Err(failed) => tracing::warn!(
                    job,
                    error = failed.key(),
                    "another change of the software failed; the task goes on from what is there"
                ),
                Ok(()) if unanswered => {}
                Ok(()) => patience = Patience::default(),
            }
            passed = Some(job);
            continue;
        }
        let asked: Vec<&str> = program
            .modules
            .iter()
            .filter(|module| wanted.contains(&module.id) && (repeat || !module.installed))
            .map(|module| module.id.as_str())
            .collect();
        if asked.is_empty() {
            return Ok(None);
        }
        task.checkpoint(&Second { job: None }).await?;
        match host.software().install(PROGRAM, &asked).await {
            Ok(job) => return Ok(Some(job)),
            Err(error) if Patience::covers(&error) => {
                unanswered = true;
                repeat = true;
                patience.wait(error).await?;
            }
            Err(error) if error.key() == AGENT_BUSY => patience.wait(error).await?,
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}
