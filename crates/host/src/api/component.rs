use std::collections::BTreeMap;
use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use tokio::time::sleep;

use super::{HostExecutor, Origin, ServiceStatus};
use crate::frame::{ERROR_POLICY, failure};

const RESTING: [&str; 2] = ["inactive", "failed"];
const FIRST_BREATH: Duration = Duration::from_secs(1);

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
