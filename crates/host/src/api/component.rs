use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError, Weak};
use std::time::Duration;

use keel_sdk::futures::future::BoxFuture;
use keel_sdk::prelude::*;
use keel_sdk::system::Texts;
use keel_sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use tokio::sync::OnceCell;
use tokio::task::yield_now;
use tokio::time::{sleep, timeout};

use super::{
    Host, HostExecutor, Origin, ServiceStatus, SoftwareAction, SoftwareList, SoftwarePhase,
    SoftwarePresence, SoftwareProgram, SoftwareProgress, upstream_version,
};
use crate::frame::{ERROR_POLICY, failure};

const RESTING: [&str; 2] = ["inactive", "failed"];
const FIRST_BREATH: Duration = Duration::from_secs(1);
const PROGRAMS_PATIENCE: Duration = Duration::from_secs(3);
const PHP: &str = "php";
const TITLES: [(&str, &str); 8] = [
    ("nginx", "nginx"),
    (PHP, "PHP"),
    ("vsftpd", "vsftpd"),
    ("mariadb", "MariaDB"),
    ("postgresql", "PostgreSQL"),
    ("bind", "BIND"),
    ("postfix", "Postfix"),
    ("dovecot", "Dovecot"),
];

struct Units {
    product: String,
    units: Vec<ServiceUnit>,
}

#[derive(Clone, Debug)]
pub struct ServiceUnit {
    name: String,
    label: Option<String>,
}

impl ServiceUnit {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            label: None,
        }
    }

    pub fn label(mut self, label: &str) -> Self {
        self.label = Some(label.to_owned());
        self
    }

    fn version<'n>(&self, name: &'n str) -> Option<&'n str> {
        let (before, after) = self.name.split_once('*')?;
        let version = name.strip_prefix(before)?.strip_suffix(after)?;
        let plain = |c: char| c.is_ascii_digit() || c == '.';
        (!version.is_empty() && version.chars().all(plain)).then_some(version)
    }

    fn covers(&self, name: &str) -> bool {
        self.name == name || self.version(name).is_some()
    }

    fn labelled(&self, name: &str) -> Option<String> {
        let version = if name == self.name {
            ""
        } else {
            self.version(name)?
        };
        let label = self.label.as_deref()?;
        Some(label.replace('*', version).trim_end().to_owned())
    }
}

impl From<&str> for ServiceUnit {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

pub fn component_services<I, S>(product: &str, units: I) -> impl ComponentServices + use<I, S>
where
    I: IntoIterator<Item = S>,
    S: Into<ServiceUnit>,
{
    Units {
        product: product.to_owned(),
        units: units.into_iter().map(Into::into).collect(),
    }
}

impl Units {
    fn origin(&self, call: &Call<()>) -> Origin {
        Origin::new(&self.product, call.principal(), call.request_id())
    }

    fn installed<'a>(
        units: impl Iterator<Item = &'a ServiceUnit>,
        statuses: Vec<ServiceStatus>,
    ) -> Result<Vec<ServiceNow>> {
        let mut known: BTreeMap<String, ServiceStatus> = statuses
            .into_iter()
            .map(|status| (status.name.clone(), status))
            .collect();
        let mut found = Vec::new();
        for unit in units {
            let ServiceUnit { name, .. } = unit;
            if name.contains('*') {
                found.extend(known.extract_if(.., |name, _| unit.version(name).is_some()));
                continue;
            }
            found.push(known.remove_entry(name).ok_or_else(|| {
                failure(
                    ERROR_POLICY,
                    format!("{name} is not a service of the policy"),
                )
            })?);
        }
        Ok(found
            .into_iter()
            .filter(|(_, status)| status.installed)
            .map(|(name, status)| ServiceNow {
                name,
                running: !RESTING.contains(&status.state.as_str()),
                enabled: status.enabled,
            })
            .collect())
    }
}

#[async_trait]
impl ComponentServices for Units {
    fn names(&self) -> Vec<String> {
        self.units.iter().map(|unit| unit.name.clone()).collect()
    }

    fn label(&self, name: &str) -> String {
        self.units
            .iter()
            .find_map(|unit| unit.labelled(name))
            .unwrap_or_else(|| name.to_owned())
    }

    fn declared(&self, name: &str) -> Option<String> {
        let unit = self.units.iter().find(|unit| unit.covers(name))?;
        Some(unit.name.clone())
    }

    async fn look(&self, call: Call<()>) -> Result<Vec<ServiceNow>> {
        let executor = call.require::<dyn HostExecutor>()?;
        let host = executor.on(self.origin(&call));
        Self::installed(self.units.iter(), host.services().status().await?)
    }

    async fn bring(
        &self,
        call: Call<()>,
        target: ServiceTarget,
        only: &[String],
    ) -> Result<Vec<ServiceOutcome>> {
        let executor = call.require::<dyn HostExecutor>()?;
        let host = executor.on(self.origin(&call));
        let services = host.services();
        let chosen: Vec<&ServiceUnit> = self
            .units
            .iter()
            .filter(|unit| only.contains(&unit.name))
            .collect();
        let found = Self::installed(chosen.iter().copied(), services.status().await?)?;
        let mut due: Vec<&ServiceNow> = found
            .iter()
            .filter(|now| now.enabled.is_none() || !now.is(target))
            .collect();
        if due.is_empty() {
            return Ok(found.into_iter().map(ServiceOutcome::unchanged).collect());
        }
        if target == ServiceTarget::Running {
            due.reverse();
        }
        let mut refused = BTreeMap::new();
        for service in due {
            let done = match target {
                ServiceTarget::Stopped => services.disable(&service.name).await,
                ServiceTarget::Running => services.enable(&service.name).await,
            };
            if let Err(error) = done {
                refused.insert(service.name.clone(), error);
            }
        }
        if target == ServiceTarget::Running {
            sleep(FIRST_BREATH).await;
        }
        let after = Self::installed(chosen.iter().copied(), services.status().await?)?;
        Ok(after
            .into_iter()
            .map(|now| ServiceOutcome {
                error: refused.remove(&now.name),
                now,
            })
            .collect())
    }
}

type Target = Box<dyn Fn(Db) -> BoxFuture<'static, Result<Option<Id>>> + Send + Sync>;

struct Removal {
    program: &'static str,
    declared: ProgramRemoval,
    target: Target,
}

pub struct HostPrograms {
    product: &'static str,
    programs: Vec<&'static str>,
    opens: Vec<(&'static str, ProgramOpen)>,
    counted: Vec<&'static str>,
    removals: Vec<Removal>,
}

pub fn component_programs(
    product: &'static str,
    programs: impl IntoIterator<Item = &'static str>,
) -> HostPrograms {
    HostPrograms {
        product,
        programs: programs.into_iter().collect(),
        opens: Vec::new(),
        counted: Vec::new(),
        removals: Vec::new(),
    }
}

struct Survey {
    software: Option<SoftwareList>,
    change: Option<SoftwareProgress>,
    services: Option<BTreeMap<String, ServiceStatus>>,
}

#[derive(PartialEq, Eq)]
struct Asker {
    executor: usize,
    request_id: String,
    login: String,
}

static SURVEYS: Mutex<Vec<(Asker, Weak<OnceCell<Survey>>)>> = Mutex::new(Vec::new());

fn shared_survey(asker: Asker) -> Arc<OnceCell<Survey>> {
    let mut surveys = SURVEYS.lock().unwrap_or_else(PoisonError::into_inner);
    surveys.retain(|(_, survey)| survey.strong_count() > 0);
    let running = surveys
        .iter()
        .find(|(other, _)| *other == asker)
        .and_then(|(_, survey)| survey.upgrade());
    running.unwrap_or_else(|| {
        let survey = Arc::new(OnceCell::new());
        surveys.push((asker, Arc::downgrade(&survey)));
        survey
    })
}

async fn within<T>(asked: &'static str, answer: impl Future<Output = Result<T>>) -> Option<T> {
    match timeout(PROGRAMS_PATIENCE, answer).await {
        Ok(Ok(answer)) => Some(answer),
        Ok(Err(error)) => {
            tracing::warn!(asked, error = %error, "the state of the programs is not known");
            None
        }
        Err(_) => {
            tracing::warn!(
                asked,
                "the agent did not tell the state of the programs in time"
            );
            None
        }
    }
}

async fn listed_with_the_change(
    host: &Host<'_>,
) -> Result<(SoftwareList, Option<SoftwareProgress>)> {
    let software = host.software();
    let list = software.list().await?;
    let Some(job) = &list.job else {
        return Ok((list, None));
    };
    let change = match software.progress(job, 0).await {
        Ok(change) => Some(change).filter(|change| change.state == SoftwarePhase::Running),
        Err(error) => {
            tracing::warn!(job, error = %error, "the running change of the software is not known");
            None
        }
    };
    Ok((list, change))
}

async fn surveyed(host: &Host<'_>) -> Survey {
    let services = host.services();
    let (software, services) = tokio::join!(
        within("software", listed_with_the_change(host)),
        within("services", services.status()),
    );
    let (software, change) = software.map_or((None, None), |(list, change)| (Some(list), change));
    Survey {
        software,
        change,
        services: services.map(|statuses| {
            statuses
                .into_iter()
                .map(|status| (status.name.clone(), status))
                .collect()
        }),
    }
}

fn state_of(
    program: &SoftwareProgram,
    services: Option<&BTreeMap<String, ServiceStatus>>,
) -> ProgramState {
    match program.state {
        SoftwarePresence::Absent => ProgramState::Absent,
        SoftwarePresence::Partial => ProgramState::Partial,
        SoftwarePresence::Foreign => ProgramState::Unknown,
        SoftwarePresence::Installed => {
            let Some(known) = services else {
                return ProgramState::Unknown;
            };
            let mut found = program
                .services
                .iter()
                .filter_map(|name| known.get(name))
                .filter(|status| status.installed)
                .peekable();
            if found.peek().is_none() {
                ProgramState::Installed
            } else if found.all(|status| !RESTING.contains(&status.state.as_str())) {
                ProgramState::Running
            } else {
                ProgramState::Stopped
            }
        }
    }
}

pub fn software_change_note<P>(call: &Call<P>, action: SoftwareAction) -> Result<String> {
    let key = match action {
        SoftwareAction::Install => "host.software.installing",
        SoftwareAction::Remove => "host.software.removing",
    };
    said(call, key, &json!({}))
}

fn said<P>(call: &Call<P>, key: &str, params: &Value) -> Result<String> {
    let texts = call.require::<dyn Texts>()?;
    let text = texts.text(&call.principal().lang, key, params);
    Ok(text.unwrap_or_else(|| key.to_owned()))
}

fn note_of(
    call: &Call<()>,
    found: Option<&SoftwareProgram>,
    change: Option<SoftwareAction>,
) -> Result<Option<String>> {
    if let Some(action) = change {
        return software_change_note(call, action).map(Some);
    }
    match found.and_then(SoftwareProgram::foreign) {
        Some(refused) => said(call, refused.key(), &json!(refused.params())).map(Some),
        None => Ok(None),
    }
}

fn title_of(id: &str, found: Option<&SoftwareProgram>, version: Option<&str>) -> String {
    let Some(found) = found else {
        let known = TITLES.iter().find(|(known, _)| *known == id);
        return known.map_or(id, |&(_, title)| title).to_owned();
    };
    if id != PHP {
        return found.title.clone();
    }
    let line = version
        .and_then(|version| {
            let (end, _) = version.match_indices('.').nth(1)?;
            version.get(..end)
        })
        .unwrap_or(&found.release);
    format!("{} {line}", found.title)
}

impl HostPrograms {
    pub fn open(
        mut self,
        program: &'static str,
        when: ProgramState,
        label_key: &'static str,
        screen: &'static str,
    ) -> Self {
        let open = ProgramOpen {
            when,
            label_key: label_key.to_owned(),
            screen: screen.to_owned(),
        };
        self.opens.push((program, open));
        self
    }

    pub fn count_modules(mut self, program: &'static str) -> Self {
        self.counted.push(program);
        self
    }

    pub fn remove<F, Fut>(
        self,
        program: &'static str,
        function: &'static str,
        confirm_key: &'static str,
        target: F,
    ) -> Self
    where
        F: Fn(Db) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<Id>>> + Send + 'static,
    {
        self.removing(program, function, confirm_key, None, target)
    }

    pub fn remove_previewed<F, Fut>(
        self,
        program: &'static str,
        function: &'static str,
        confirm_key: &'static str,
        preview: &'static str,
        target: F,
    ) -> Self
    where
        F: Fn(Db) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<Id>>> + Send + 'static,
    {
        self.removing(program, function, confirm_key, Some(preview), target)
    }

    fn removing<F, Fut>(
        mut self,
        program: &'static str,
        function: &'static str,
        confirm_key: &'static str,
        preview: Option<&'static str>,
        target: F,
    ) -> Self
    where
        F: Fn(Db) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<Id>>> + Send + 'static,
    {
        self.removals.push(Removal {
            program,
            declared: ProgramRemoval {
                function: function.to_owned(),
                confirm_key: confirm_key.to_owned(),
                preview: preview.map(str::to_owned),
            },
            target: Box::new(move |db| Box::pin(target(db))),
        });
        self
    }

    async fn removal(&self, now: &ProgramNow, db: &Db) -> Option<ProgramTarget> {
        let installed = [
            ProgramState::Running,
            ProgramState::Stopped,
            ProgramState::Installed,
        ];
        if !installed.contains(&now.state) {
            return None;
        }
        let removal = self.removals.iter().find(|one| one.program == now.id)?;
        let id = within("removal", (removal.target)(db.clone())).await??;
        Some(ProgramTarget {
            function: removal.declared.function.clone(),
            id: id.to_string(),
        })
    }

    fn now(&self, call: &Call<()>, id: &str, survey: &Survey) -> Result<ProgramNow> {
        let found = survey
            .software
            .as_ref()
            .and_then(|list| list.programs.iter().find(|program| program.id == id));
        let version = found
            .and_then(|program| program.version.as_deref())
            .map(upstream_version);
        let change = survey
            .change
            .as_ref()
            .filter(|change| change.program == id && change.modules.is_empty())
            .map(|change| change.action);
        let state = match found {
            Some(program) if change.is_none() => state_of(program, survey.services.as_ref()),
            _ => ProgramState::Unknown,
        };
        let open = self
            .opens
            .iter()
            .find(|(program, open)| *program == id && open.when == state)
            .map(|(_, open)| open.clone());
        let count = found.filter(|_| self.counted.contains(&id)).map(|program| {
            let installed = program.modules.iter().filter(|module| module.installed);
            installed.count() as u64
        });
        Ok(ProgramNow {
            id: id.to_owned(),
            title: title_of(id, found, version.as_deref()),
            state,
            version,
            note: note_of(call, found, change)?,
            open,
            count,
            removal: None,
        })
    }
}

#[async_trait]
impl ComponentPrograms for HostPrograms {
    fn ids(&self) -> Vec<String> {
        self.programs.iter().map(|id| (*id).to_owned()).collect()
    }

    fn opens(&self) -> Vec<ProgramOpen> {
        self.opens.iter().map(|(_, open)| open.clone()).collect()
    }

    fn removals(&self) -> Vec<ProgramRemoval> {
        self.removals
            .iter()
            .map(|removal| removal.declared.clone())
            .collect()
    }

    async fn list(&self, call: &Call<()>) -> Result<Vec<ProgramNow>> {
        let executor = call.require::<dyn HostExecutor>()?;
        let shared = shared_survey(Asker {
            executor: Arc::as_ptr(&executor).cast::<()>().addr(),
            request_id: call.request_id().to_owned(),
            login: call.principal().login.clone(),
        });
        yield_now().await;
        let host = executor.on(Origin::new(
            self.product,
            call.principal(),
            call.request_id(),
        ));
        let survey = shared.get_or_init(|| surveyed(&host)).await;
        let mut listed = Vec::with_capacity(self.programs.len());
        for id in &self.programs {
            let mut now = self.now(call, id, survey)?;
            now.removal = self.removal(&now, call.db()).await;
            listed.push(now);
        }
        Ok(listed)
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::runtime::{CallBuilder, Services};
    use keel_sdk::sea_orm::DatabaseConnection;
    use keel_sdk::types::{Scope, Via};

    use super::super::testing::Recorder;
    use super::*;

    struct Words;

    impl Texts for Words {
        fn text(&self, _: &str, key: &str, params: &Value) -> Option<String> {
            Some(format!("{key} {params}"))
        }
    }

    fn asking(recorder: &Arc<Recorder>) -> Call<()> {
        let admin = Principal {
            id: Id::ROOT_ACCOUNT,
            login: "alice".to_owned(),
            level: Level::Admin,
            account_id: Id::ROOT_ACCOUNT,
            role: "owner".to_owned(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Internal,
            external_id: None,
            origin: None,
            lang: "en".to_owned(),
            grants: BTreeMap::new(),
        };
        let mut services = Services::new();
        services.provide::<dyn HostExecutor>(recorder.clone());
        services.provide::<dyn Texts>(Arc::new(Words));
        CallBuilder::new(admin, "req-1")
            .services(Arc::new(services))
            .read(DatabaseConnection::Disconnected)
            .call(())
    }

    fn unit(name: &str, state: &str, enabled: Value) -> Value {
        json!({ "name": name, "state": state, "installed": state != "missing", "memory": null, "since": null, "enabled": enabled })
    }

    fn sent(op: &str, name: &str) -> (String, Value) {
        let args = json!({ "name": name, "boot": true });
        (format!("host.service.{op}"), args)
    }

    fn asked() -> (String, Value) {
        ("host.service.status".to_owned(), json!({}))
    }

    #[tokio::test]
    async fn services_stop_in_order_and_start_in_reverse_and_only_those_that_are_not_there_yet() {
        let running = |name| unit(name, "active", json!(true));
        let resting = |name| unit(name, "failed", json!(false));
        let up = json!({ "services": [running("nginx"), running("php"), unit("gone", "missing", Value::Null)] });
        let down = json!({ "services": [resting("nginx"), resting("php"), unit("gone", "missing", Value::Null)] });
        let recorder = Arc::new(Recorder::answering(vec![
            up.clone(),
            json!({}),
            json!({}),
            down.clone(),
            down.clone(),
            down,
            json!({}),
            json!({}),
            up,
        ]));
        let units = component_services("demo", ["php", "gone", "nginx"]);
        for target in [
            ServiceTarget::Stopped,
            ServiceTarget::Stopped,
            ServiceTarget::Running,
        ] {
            let outcomes = units
                .bring(asking(&recorder), target, &units.names())
                .await
                .unwrap();
            let names: Vec<&str> = outcomes.iter().map(|one| one.now.name.as_str()).collect();
            assert_eq!(names, ["php", "nginx"]);
            assert!(outcomes.iter().all(|one| one.now.is(target)));
        }
        assert_eq!(
            recorder.calls(),
            [
                asked(),
                sent("stop", "php"),
                sent("stop", "nginx"),
                asked(),
                asked(),
                asked(),
                sent("start", "nginx"),
                sent("start", "php"),
                asked(),
            ]
        );
    }

    #[tokio::test]
    async fn only_the_named_services_are_brought_and_a_pattern_is_named_as_it_was_declared() {
        let all = |clients: &str, enabled: bool| {
            json!({ "services": [
                unit("mariadb", "inactive", json!(false)),
                unit("postgresql@17-clients", clients, json!(enabled)),
            ] })
        };
        let recorder = Arc::new(Recorder::answering(vec![
            all("active", true),
            json!({}),
            all("inactive", false),
        ]));
        let units = component_services("demo", ["mariadb", "postgresql@*-clients"]);
        let only = [units.declared("postgresql@17-clients").unwrap()];
        assert_eq!(only, ["postgresql@*-clients"]);
        let outcomes = units
            .bring(asking(&recorder), ServiceTarget::Stopped, &only)
            .await
            .unwrap();
        let names: Vec<&str> = outcomes.iter().map(|one| one.now.name.as_str()).collect();
        assert_eq!(names, ["postgresql@17-clients"]);
        assert_eq!(
            recorder.calls(),
            [asked(), sent("stop", "postgresql@17-clients"), asked()]
        );
    }

    fn program(id: &str, state: &str, version: Value, services: &[&str]) -> Value {
        json!({
            "id": id,
            "title": if id == "php" { "PHP" } else { id },
            "release": "8.4",
            "state": state,
            "version": version,
            "packages": [],
            "services": services,
            "installable": false,
            "removable": false,
            "allowed": true,
            "missing": null,
            "modules": [],
        })
    }

    #[tokio::test]
    async fn programs_of_several_parts_take_their_states_from_one_question_to_the_agent() {
        let software = json!({ "job": null, "programs": [
            program("nginx", "installed", json!("1.26.3-3+deb13u1"), &["nginx"]),
            program("php", "installed", json!("8.4.29-1~deb13u1"), &["php8.4-fpm"]),
            program("vsftpd", "installed", json!("3.0.5-0.2"), &["vsftpd"]),
            program("mariadb", "partial", Value::Null, &["mariadb"]),
            program("postgresql", "absent", Value::Null, &["postgresql@17-clients"]),
        ] });
        let services = json!({ "services": [
            unit("nginx", "active", json!(true)),
            unit("php8.4-fpm", "failed", json!(true)),
            unit("vsftpd", "missing", Value::Null),
        ] });
        let recorder = Arc::new(Recorder::answering(vec![software, services]));
        let web = component_programs("demo", ["nginx", "php"]).open(
            "php",
            ProgramState::Stopped,
            "demo.modules",
            "demo.php.modules",
        );
        let rest = component_programs("demo", ["vsftpd", "mariadb", "postgresql", "bind"]).open(
            "postgresql",
            ProgramState::Absent,
            "demo.install",
            "demo.postgresql.install",
        );
        let (first, second) = (asking(&recorder), asking(&recorder));
        let (web, rest) =
            keel_sdk::futures::future::join(web.list(&first), rest.list(&second)).await;
        let listed: Vec<ProgramNow> = web.unwrap().into_iter().chain(rest.unwrap()).collect();
        let seen: Vec<(&str, ProgramState, Option<&str>, Option<&str>)> = listed
            .iter()
            .map(|one| {
                (
                    one.title.as_str(),
                    one.state,
                    one.version.as_deref(),
                    one.open.as_ref().map(|open| open.screen.as_str()),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("nginx", ProgramState::Running, Some("1.26.3"), None),
                (
                    "PHP 8.4",
                    ProgramState::Stopped,
                    Some("8.4.29"),
                    Some("demo.php.modules")
                ),
                ("vsftpd", ProgramState::Installed, Some("3.0.5"), None),
                ("mariadb", ProgramState::Partial, None, None),
                (
                    "postgresql",
                    ProgramState::Absent,
                    None,
                    Some("demo.postgresql.install")
                ),
                ("BIND", ProgramState::Unknown, None, None),
            ]
        );
        assert_eq!(
            recorder.calls(),
            [("host.software.list".to_owned(), json!({})), asked()]
        );
    }

    #[tokio::test]
    async fn an_installed_program_counts_its_modules_and_names_what_removes_it() {
        let module = |id: &str, installed: bool| {
            json!({
                "id": id, "installed": installed, "version": null, "installable": false,
                "removable": false, "allowed": true, "missing": null,
            })
        };
        for (state, expected) in [
            ("installed", Some(Id::ROOT_ACCOUNT.to_string())),
            ("absent", None),
        ] {
            let mut php = program("php", "installed", json!("8.4.29"), &[]);
            php["modules"] = json!([
                module("gd", true),
                module("intl", true),
                module("soap", false)
            ]);
            let server = program("postgresql", state, Value::Null, &[]);
            let recorder = Arc::new(Recorder::answering(vec![
                json!({ "job": null, "programs": [php, server] }),
                json!({ "services": [] }),
            ]));
            let listed = component_programs("demo", ["php", "postgresql"])
                .count_modules("php")
                .remove("postgresql", "demo.drop", "demo.confirm", |_| async {
                    Ok(Some(Id::ROOT_ACCOUNT))
                })
                .list(&asking(&recorder))
                .await
                .unwrap();
            assert_eq!((listed[0].count, listed[1].count), (Some(2), None));
            assert_eq!(listed[0].removal, None);
            let target = listed[1].removal.clone();
            assert_eq!(target.map(|target| target.id), expected, "{state}");
        }
    }

    #[tokio::test]
    async fn a_program_in_change_or_not_made_by_the_panel_says_so_and_offers_nothing() {
        let mut foreign = program("postgresql", "foreign", Value::Null, &[]);
        foreign["reason"] = json!("no data");
        let partial = program("postgresql", "partial", Value::Null, &[]);
        let change = json!({
            "job": "00676c0f2a1b2c3d", "action": "install", "program": "postgresql",
            "modules": [], "state": "running", "started": 0, "elapsed": 1, "steps": [],
            "waiting": null, "space": null, "error": null,
            "log": { "lines": [], "next": 0, "more": false },
        });
        for (answers, note) in [
            (
                vec![json!({ "job": null, "programs": [foreign] })],
                "host.error.foreign {\"detail\":\"no data\"}",
            ),
            (
                vec![
                    json!({ "job": "00676c0f2a1b2c3d", "programs": [partial] }),
                    change,
                ],
                "host.software.installing {}",
            ),
        ] {
            let services = json!({ "services": [] });
            let recorder = Arc::new(Recorder::answering(
                answers.into_iter().chain([services]).collect(),
            ));
            let listed = component_programs("demo", ["postgresql"])
                .open(
                    "postgresql",
                    ProgramState::Partial,
                    "demo.install",
                    "demo.x",
                )
                .remove("postgresql", "demo.drop", "demo.confirm", |_| async {
                    Ok(Some(Id::ROOT_ACCOUNT))
                })
                .list(&asking(&recorder))
                .await
                .unwrap();
            assert_eq!(listed[0].state, ProgramState::Unknown);
            assert_eq!(listed[0].note.as_deref(), Some(note));
            assert_eq!((&listed[0].open, &listed[0].removal), (&None, &None));
        }
    }

    #[tokio::test]
    async fn an_agent_that_does_not_answer_the_question_leaves_the_programs_without_a_state() {
        let recorder = Arc::new(Recorder::answering(Vec::new()));
        let listed = component_programs("demo", ["mariadb", "php"])
            .list(&asking(&recorder))
            .await
            .unwrap();
        let seen: Vec<(&str, ProgramState)> = listed
            .iter()
            .map(|one| (one.title.as_str(), one.state))
            .collect();
        assert_eq!(
            seen,
            [
                ("MariaDB", ProgramState::Unknown),
                ("PHP", ProgramState::Unknown)
            ]
        );
    }

    #[tokio::test]
    async fn a_pattern_names_every_installed_version_and_is_told_to_people_by_its_label() {
        let recorder = Arc::new(Recorder::answering(vec![
            json!({ "services": [
                unit("php8.4-fpm", "active", json!(true)),
                unit("phpx-fpm", "active", json!(true)),
                unit("nginx", "active", json!(true)),
                unit("php8.3-fpm", "inactive", json!(false)),
            ] }),
            json!({ "services": [unit("nginx", "active", json!(true))] }),
        ]));
        let units = component_services(
            "demo",
            [
                ServiceUnit::new("nginx"),
                ServiceUnit::new("php*-fpm").label("PHP *"),
            ],
        );
        for expected in [&["nginx", "php8.3-fpm", "php8.4-fpm"][..], &["nginx"]] {
            let found = units.look(asking(&recorder)).await.unwrap();
            let names: Vec<&str> = found.iter().map(|now| now.name.as_str()).collect();
            assert_eq!(names, expected);
        }
        assert_eq!(units.names(), ["nginx", "php*-fpm"]);
        for (name, label) in [
            ("php8.4-fpm", "PHP 8.4"),
            ("php*-fpm", "PHP"),
            ("nginx", "nginx"),
            ("phpx-fpm", "phpx-fpm"),
        ] {
            assert_eq!(units.label(name), label);
        }
        for (name, covered) in [
            ("nginx", true),
            ("php8.4-fpm", true),
            ("phpfoo", false),
            ("php8.4-fpm-exporter", false),
        ] {
            assert_eq!(units.covers(name), covered, "{name}");
        }
    }

    #[tokio::test]
    async fn an_older_agent_tells_no_autostart_and_a_service_outside_the_policy_is_refused() {
        let recorder = Arc::new(Recorder::answering(vec![
            json!({ "services": [{ "name": "vsftpd", "state": "active", "installed": true, "memory": null, "since": null }] }),
            json!({ "services": [] }),
        ]));
        let units = component_services("demo", ["vsftpd"]);
        assert_eq!(
            units.look(asking(&recorder)).await.unwrap(),
            [ServiceNow {
                name: "vsftpd".to_owned(),
                running: true,
                enabled: None
            }]
        );
        let refused = units.look(asking(&recorder)).await.unwrap_err();
        assert_eq!(refused.key(), "host.error.policy");
        assert_eq!(
            refused.params()["detail"],
            "vsftpd is not a service of the policy"
        );
    }
}
