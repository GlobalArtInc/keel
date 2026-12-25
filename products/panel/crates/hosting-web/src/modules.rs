use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel::types::{Filter, FilterOp, FilterValue, Scope};
use keel_host::api::{
    Host, HostExecutor, Origin, SoftwareAction, SoftwareModule, SoftwarePresence, SoftwareProgram,
    follow_software, upstream_version,
};

use crate::{PRODUCT, site};

const LIST: &str = "hosting.site.php.modules";
const INSTALL: &str = "hosting.site.php.module.install";
const REMOVE: &str = "hosting.site.php.module.remove";
const PREVIEW: &str = "hosting.site.php.module.preview";
const FOLLOW: &str = "hosting.site.php.module.follow";
const CLASS: &str = "hosting.site.php";
const PROGRAM: &str = "php";
const NAME: &str = "name";
const PURPOSE: &str = "purpose";
const STATE: &str = "state";
const INSTALLED: &str = "installed";
const ABSENT: &str = "absent";
const PICKED_MAX: u32 = 64;
const BUSY: &str = "hosting.site.error.php_busy";
const NOTHING: &str = "hosting.site.error.php_nothing";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Picked {
    #[schemars(length(min = 1, max = PICKED_MAX))]
    ids: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Followed {
    job: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ModuleRow {
    name: String,
    purpose: Option<String>,
    state: String,
    version: Option<String>,
    reason: Option<String>,
    can_install: bool,
    can_remove: bool,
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

fn row(program: &SoftwareProgram, module: &SoftwareModule, words: &Words) -> ModuleRow {
    let reason = match &module.missing {
        _ if program.state == SoftwarePresence::Absent => None,
        Some(missing) if !module.allowed => Some(words.say(
            "hosting.site.php.reason.denied",
            json!({ "add": missing.add.join(", "), "key": missing.key }),
        )),
        _ if module.installed && !module.removable => {
            Some(words.say("hosting.site.php.reason.part", Value::Null))
        }
        _ => None,
    };
    ModuleRow {
        name: module.id.clone(),
        purpose: words.known(
            &format!("hosting.site.php.purpose.{}", module.id),
            Value::Null,
        ),
        state: if module.installed { INSTALLED } else { ABSENT }.to_owned(),
        version: module.version.as_deref().map(upstream_version),
        reason,
        can_install: module.allowed && module.installable && !module.installed,
        can_remove: module.allowed && module.removable && module.installed,
    }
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

fn chosen<'p>(program: &'p SoftwareProgram, ids: &[String]) -> Result<Vec<&'p SoftwareModule>> {
    let unknown = ids
        .iter()
        .any(|id| program.modules.iter().all(|module| module.id != *id));
    if unknown {
        return Err(KeelError::validation("hosting.site.error.php_module"));
    }
    Ok(program
        .modules
        .iter()
        .filter(|module| ids.contains(&module.id))
        .collect())
}

async fn sites_on<P>(call: &Call<P>, version: &str) -> Result<u64> {
    Ok(site::Entity::find()
        .filter(site::Column::Php.eq(version))
        .count(call.db())
        .await?)
}

fn matches(row: &ModuleRow, filter: &Filter) -> bool {
    if filter.key != STATE {
        return true;
    }
    let actual = row.state.as_str();
    let found = match &filter.value {
        FilterValue::Many(expected) => expected.iter().any(|value| value == actual),
        FilterValue::One(expected) => expected == actual,
    };
    match filter.op {
        FilterOp::Ne => !found,
        _ => found,
    }
}

struct ModuleSource;

#[async_trait]
impl ListSource for ModuleSource {
    type Row = ModuleRow;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<ModuleRow>> {
        let executor = call.require::<dyn HostExecutor>()?;
        let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
        let words = Words::of(call)?;
        let (job, program) = catalogue(&host).await?;
        let version = release(&program);
        let mut notes = Vec::new();
        if job.is_some() {
            notes.push(words.say("hosting.site.php.note.busy", Value::Null));
        }
        if program.state == SoftwarePresence::Absent {
            notes.push(words.say("hosting.site.php.note.absent", Value::Null));
        } else {
            let count = sites_on(call, &version).await?;
            notes.push(words.say(
                "hosting.site.php.note.sites",
                json!({ "count": count, "version": version }),
            ));
            notes.push(words.say("hosting.site.php.note.restart", Value::Null));
        }
        let query = call.params();
        let search = query.search.trim().to_lowercase();
        let mut rows: Vec<ModuleRow> = program
            .modules
            .iter()
            .map(|module| row(&program, module, &words))
            .filter(|row| {
                search.is_empty()
                    || row.name.contains(&search)
                    || row
                        .purpose
                        .as_ref()
                        .is_some_and(|purpose| purpose.to_lowercase().contains(&search))
            })
            .filter(|row| query.filters.iter().all(|filter| matches(row, filter)))
            .collect();
        let (key, dir) = query
            .sort
            .as_ref()
            .map_or((NAME, SortDir::Asc), |sort| (sort.key.as_str(), sort.dir));
        rows.sort_by(|left, right| {
            let ordering = if key == STATE {
                left.state.cmp(&right.state)
            } else {
                left.name.cmp(&right.name)
            }
            .then_with(|| left.name.cmp(&right.name));
            match dir {
                SortDir::Asc => ordering,
                SortDir::Desc => ordering.reverse(),
            }
        });
        let total = rows.len() as u64;
        let size = query.page_size as usize;
        let start = (query.page as usize - 1).saturating_mul(size);
        let data = rows.into_iter().skip(start).take(size).collect();
        Ok(Page::new(data, total)
            .heading(words.say("hosting.site.php.heading", json!({ "version": version })))
            .notes(notes))
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<ModuleRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .key(NAME)
        .ui(List::new("hosting.site.php.title")
            .search([NAME, PURPOSE])
            .column(Column::new(NAME, ColumnType::Text).sortable().primary())
            .column(Column::new(PURPOSE, ColumnType::Text))
            .column(
                Column::new(STATE, ColumnType::Status)
                    .sortable()
                    .map([(INSTALLED, Tone::Success), (ABSENT, Tone::Neutral)])
                    .filter_options([INSTALLED, ABSENT]),
            )
            .column(Column::new("version", ColumnType::Text))
            .column(Column::new("reason", ColumnType::Text).message())
            .fixed_if("canInstall == false && canRemove == false")
            .action(
                Action::new("install", ActionRole::Group)
                    .function(INSTALL)
                    .icon("plus")
                    .hidden_if("canInstall == false"),
            )
            .action(
                Action::new("remove", ActionRole::Delete)
                    .function(REMOVE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        from: Some(PREVIEW.to_owned()),
                        ..ConfirmDetails::default()
                    })
                    .hidden_if("canRemove == false"),
            )
            .action(Action::new("refresh", ActionRole::Refresh))
            .row_actions(["install", "remove"])
            .empty("hosting.site.php.empty", None))
        .default_sort(NAME, SortDir::Asc)
        .source(ModuleSource)
}

pub(crate) fn install() -> FunctionDef {
    change_function(INSTALL, SoftwareAction::Install)
}

pub(crate) fn remove() -> FunctionDef {
    change_function(REMOVE, SoftwareAction::Remove)
}

fn change_function(name: &str, action: SoftwareAction) -> FunctionDef {
    function::<Picked, TaskRef>(name)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(move |call: Call<Picked>| async move { change(&call, action).await })
}

async fn change(call: &Call<Picked>, action: SoftwareAction) -> Result<TaskRef> {
    let executor = call.require::<dyn HostExecutor>()?;
    let runner = call.require::<dyn TaskRunner>()?;
    let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let (running, program) = catalogue(&host).await?;
    if running.is_some() {
        return Err(KeelError::conflict(BUSY));
    }
    let installed_before = action == SoftwareAction::Remove;
    let modules: Vec<&str> = chosen(&program, &call.params().ids)?
        .into_iter()
        .filter(|module| module.installed == installed_before)
        .map(|module| module.id.as_str())
        .collect();
    if modules.is_empty() {
        return Err(KeelError::conflict(NOTHING));
    }
    let software = host.software();
    let job = match action {
        SoftwareAction::Install => software.install(PROGRAM, &modules).await?,
        SoftwareAction::Remove => software.remove(PROGRAM, &modules).await?,
    };
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![FOLLOW.to_owned()]);
    let task = runner
        .spawn(TaskSpec {
            function: FOLLOW.to_owned(),
            params: json!({ "job": job }),
            principal,
            class: CLASS.to_owned(),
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
            follow_software(task, &host, &call.params().job).await?;
            Ok(call.params().clone())
        })
}

pub(crate) fn preview() -> FunctionDef {
    function::<Picked, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Picked>| async move {
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
            let words = Words::of(&call)?;
            let (_, program) = catalogue(&host).await?;
            let items = chosen(&program, &call.params().ids)?
                .into_iter()
                .filter(|module| module.installed)
                .map(|module| module.id.clone())
                .collect();
            let version = release(&program);
            let count = sites_on(&call, &version).await?;
            Ok(ConfirmPreview {
                title: Some(words.say("hosting.site.php.preview.title", Value::Null)),
                banner: Some(words.say("hosting.site.php.preview.banner", Value::Null)),
                banner_status: Some(NoteTone::Warning),
                text: Some(words.say(
                    "hosting.site.php.preview.text",
                    json!({ "count": count, "version": version }),
                )),
                items,
                ..ConfirmPreview::default()
            })
        })
}
