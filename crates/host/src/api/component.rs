use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError, Weak};
use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use tokio::sync::OnceCell;
use tokio::task::yield_now;
use tokio::time::{sleep, timeout};

use super::{
    Host, HostExecutor, Origin, ServiceStatus, SoftwareList, SoftwarePresence, SoftwareProgram,
    upstream_version,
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
    names: Vec<String>,
}

pub fn component_services<I, S>(product: &str, names: I) -> impl ComponentServices + use<I, S>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    Units {
        product: product.to_owned(),
        names: names.into_iter().map(Into::into).collect(),
    }
}

impl Units {
    fn origin(&self, call: &Call<()>) -> Origin {
        Origin::new(&self.product, call.principal(), call.request_id())
    }

    fn installed(&self, statuses: Vec<ServiceStatus>) -> Result<Vec<ServiceNow>> {
        let mut known: BTreeMap<String, ServiceStatus> = statuses
            .into_iter()
            .map(|status| (status.name.clone(), status))
            .collect();
        let mut installed = Vec::with_capacity(self.names.len());
        for name in &self.names {
            let status = known.remove(name).ok_or_else(|| {
                failure(
                    ERROR_POLICY,
                    format!("{name} is not a service of the policy"),
                )
            })?;
            if status.installed {
                installed.push(ServiceNow {
                    running: !RESTING.contains(&status.state.as_str()),
                    enabled: status.enabled,
                    name: status.name,
                });
            }
        }
        Ok(installed)
    }
}

#[async_trait]
impl ComponentServices for Units {
    fn names(&self) -> Vec<String> {
        self.names.clone()
    }

    async fn look(&self, call: Call<()>) -> Result<Vec<ServiceNow>> {
        let executor = call.require::<dyn HostExecutor>()?;
        let host = executor.on(self.origin(&call));
        self.installed(host.services().status().await?)
    }

    async fn bring(&self, call: Call<()>, target: ServiceTarget) -> Result<Vec<ServiceOutcome>> {
        let executor = call.require::<dyn HostExecutor>()?;
        let host = executor.on(self.origin(&call));
        let services = host.services();
        let found = self.installed(services.status().await?)?;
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
        let after = self.installed(services.status().await?)?;
        Ok(after
            .into_iter()
            .map(|now| ServiceOutcome {
                error: refused.remove(&now.name),
                now,
            })
            .collect())
    }
}

pub struct HostPrograms {
    product: &'static str,
    programs: Vec<&'static str>,
    opens: Vec<(&'static str, ProgramState, ProgramOpen)>,
}

pub fn component_programs(
    product: &'static str,
    programs: impl IntoIterator<Item = &'static str>,
) -> HostPrograms {
    HostPrograms {
        product,
        programs: programs.into_iter().collect(),
        opens: Vec::new(),
    }
}

struct Survey {
    software: Option<SoftwareList>,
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

async fn surveyed(host: &Host<'_>) -> Survey {
    let software = host.software();
    let services = host.services();
    let (software, services) = tokio::join!(
        within("software", software.list()),
        within("services", services.status()),
    );
    Survey {
        software,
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
            label_key: label_key.to_owned(),
            screen: screen.to_owned(),
        };
        self.opens.push((program, when, open));
        self
    }

    fn now(&self, id: &str, survey: &Survey) -> ProgramNow {
        let found = survey
            .software
            .as_ref()
            .and_then(|list| list.programs.iter().find(|program| program.id == id));
        let version = found
            .and_then(|program| program.version.as_deref())
            .map(upstream_version);
        let state = found.map_or(ProgramState::Unknown, |program| {
            state_of(program, survey.services.as_ref())
        });
        let open = self
            .opens
            .iter()
            .find(|(program, when, _)| *program == id && *when == state)
            .map(|(_, _, open)| open.clone());
        ProgramNow {
            id: id.to_owned(),
            title: title_of(id, found, version.as_deref()),
            state,
            version,
            note: None,
            open,
        }
    }
}

#[async_trait]
impl ComponentPrograms for HostPrograms {
    fn opens(&self) -> Vec<ProgramOpen> {
        self.opens.iter().map(|(_, _, open)| open.clone()).collect()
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
        Ok(self
            .programs
            .iter()
            .map(|id| self.now(id, survey))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::runtime::{CallBuilder, Services};
    use keel_sdk::sea_orm::DatabaseConnection;
    use keel_sdk::types::{Scope, Via};

    use super::super::testing::Recorder;
    use super::*;

    fn asking(recorder: &Arc<Recorder>) -> Call<()> {
        let admin = Principal {
            id: Id::ROOT_ACCOUNT,
            login: "alice".to_owned(),
            level: Level::Admin,
            account_id: Id::ROOT_ACCOUNT,
            role: "owner".to_owned(),
            actor: None,
            scope: Scope::Full,
            via: Via::Internal,
            external_id: None,
            origin: None,
            lang: "en".to_owned(),
            grants: BTreeMap::new(),
        };
        let mut services = Services::new();
        services.provide::<dyn HostExecutor>(recorder.clone());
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
            let outcomes = units.bring(asking(&recorder), target).await.unwrap();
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
