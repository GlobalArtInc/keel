use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel::sdk::tokio;
use keel::sdk::{ComponentServices, ServiceNow, ServiceOutcome, ServiceTarget};
use keel_host::api::{HostExecutor, Origin, component_programs, component_services, package_fact};
use keel_system::cron::api::Scheduler;

use crate::bind::SERVICE;
use crate::{PRODUCT, replica, sync, zone};

pub(crate) const ID: &str = "dns";
const RESOLVER: &str = "/etc/resolv.conf";

struct NameServer<S>(S);

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new(ID, "dns.component.title")
        .icon("network")
        .order(50)
        .covers(["dns_record", "dns_template"])
        .facts(facts)
        .switch(
            "dns.component.keeps",
            NameServer(component_services(PRODUCT, [SERVICE])),
        )
        .programs(component_programs(PRODUCT, ["bind"]))
        .installs(&["bind"])
}

#[async_trait]
impl<S: ComponentServices> ComponentServices for NameServer<S> {
    fn names(&self) -> Vec<String> {
        self.0.names()
    }

    fn label(&self, name: &str) -> String {
        self.0.label(name)
    }

    fn declared(&self, name: &str) -> Option<String> {
        self.0.declared(name)
    }

    async fn look(&self, call: Call<()>) -> Result<Vec<ServiceNow>> {
        self.0.look(call).await
    }

    async fn bring(
        &self,
        call: Call<()>,
        target: ServiceTarget,
        only: &[String],
    ) -> Result<Vec<ServiceOutcome>> {
        let scheduler = call.require::<Scheduler>()?;
        let outcomes = self.0.bring(call, target, only).await?;
        let answers = target == ServiceTarget::Running
            && outcomes
                .iter()
                .any(|outcome| outcome.now.name == SERVICE && outcome.now.running);
        if answers && let Err(error) = scheduler.run_now(sync::JOB).await {
            tracing::warn!(
                error = %error,
                "the zones of other servers wait for the next run of the sync job, which comes every minute"
            );
        }
        Ok(outcomes)
    }
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let bind = host.pkg().get("bind9").await;
    let answers = !matches!(bind, Ok(None));
    let zones = zone::Entity::find().count(call.db()).await?;
    let mut facts =
        package_fact(ComponentFacts::new(), "BIND", bind).holds("dns.component.zones", zones);
    let replicas = replica::row::Entity::find().count(call.db()).await?;
    if replicas > 0 {
        facts = facts.holds("dns.component.replicas", replicas);
    }
    if answers {
        if zones > 0 {
            facts = facts.affects("dns.component.secondaries", 1);
        }
        facts = facts.affects("dns.component.outside", 1);
        if resolves_here().await {
            facts = facts.affects("dns.component.resolver", 1);
        }
    }
    Ok(facts)
}

async fn resolves_here() -> bool {
    match tokio::fs::read_to_string(RESOLVER).await {
        Ok(text) => asks_itself(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => asks_itself(""),
        Err(error) => {
            tracing::warn!(error = %error, "{RESOLVER} cannot be read, so nothing is said about the resolver of this server");
            false
        }
    }
}

fn asks_itself(text: &str) -> bool {
    let servers: Vec<&str> = text
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let server = words.next().filter(|word| *word == "nameserver");
            server.and(words.next())
        })
        .collect();
    let here = [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ];
    servers.is_empty()
        || servers.iter().any(|server| {
            server
                .parse::<IpAddr>()
                .is_ok_and(|address| here.contains(&address))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_asks_its_own_bind_when_the_resolver_names_it_or_names_nobody() {
        for text in [
            "nameserver 127.0.0.1\n",
            "search example.net\nnameserver 192.0.2.53\nnameserver\t::1\n",
            "# nameserver 192.0.2.53\noptions edns0\n",
            "",
        ] {
            assert!(asks_itself(text), "{text:?}");
        }
        for text in [
            "nameserver 192.0.2.53\n; nameserver 127.0.0.1\n",
            "nameserver 127.0.0.53\noptions trust-ad\n",
            "nameserver fe80::1%eth0\n",
        ] {
            assert!(!asks_itself(text), "{text:?}");
        }
    }
}
