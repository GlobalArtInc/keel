use std::net::{IpAddr, UdpSocket};
use std::path::Path;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel::sdk::system::call_with;
use keel::sdk::{ProgramPresence, ProgramSetup, tokio};
use keel_host::api::{HostExecutor, Origin, component_programs, component_services, package_fact};
use keel_system::notify::api::Channels;

use crate::host::{DOVECOT, POSTFIX};
use crate::wiring::OWN_FILTER;
use crate::{PRODUCT, domain, mailbox};

pub(crate) const COMPONENT: &str = "hosting.mail";
pub(crate) const PACKAGES: [&str; 2] = ["postfix", "dovecot-core"];
const PROGRAM: &str = "mail";
const RESOLVE: Duration = Duration::from_secs(1);
const SURVEY: Duration = Duration::from_secs(3);

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new(COMPONENT, "hosting.mail.component.title")
        .icon("mail")
        .order(60)
        .covers(["hosting_mail"])
        .facts(facts)
        .switch(
            "hosting.mail.component.keeps",
            component_services(PRODUCT, [POSTFIX, DOVECOT]),
        )
        .programs(component_programs(PRODUCT, ["postfix", "dovecot"]))
        .installs(&[PROGRAM])
}

pub(crate) async fn is_unfinished<P: Send + Sync>(call: &Call<P>) -> bool {
    let asking = call_with(call, ());
    let asked = async {
        let programs = asking.require::<dyn ProgramSetup>()?;
        programs.presence(&asking, PROGRAM).await
    };
    let answered = tokio::time::timeout(SURVEY, asked).await;
    match answered {
        Ok(Ok(found)) => matches!(found, ProgramPresence::Absent | ProgramPresence::Partial),
        Ok(Err(error)) => {
            tracing::warn!(error = %error, "it is not known whether the setup of the mail is finished, so nothing is said about it");
            false
        }
        Err(_) => {
            tracing::warn!(
                "the setup of the mail was not looked at in time, so nothing is said about it"
            );
            false
        }
    }
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let packages = host.pkg();
    let [postfix, dovecot] = PACKAGES;
    let postfix = packages.get(postfix).await;
    let dovecot = packages.get(dovecot).await;
    let sends = !matches!(postfix, Ok(None));
    let mailboxes = mailbox::Entity::find().count(call.db()).await?;
    let facts = package_fact(ComponentFacts::new(), "Postfix", postfix);
    let mut facts = package_fact(facts, "Dovecot", dovecot)
        .holds("hosting.mail.component.mailboxes", mailboxes);
    if mailboxes == 0 {
        let domains = domain::Entity::find().count(call.db()).await?;
        if domains > 0 {
            facts = facts.holds("hosting.mail.component.domains", domains);
        }
    }
    if sends {
        if has_own_filter() {
            facts = facts.holds("hosting.mail.component.own_filter", 1);
        }
        facts = facts.affects("hosting.mail.component.queue", 1);
        if carries_the_panel(call.db()).await {
            facts = facts.affects("hosting.mail.component.panel", 1);
        }
    }
    Ok(facts)
}

pub(crate) fn has_own_filter() -> bool {
    Path::new(OWN_FILTER).try_exists().unwrap_or_else(|error| {
        tracing::warn!(path = OWN_FILTER, error = %error, "it is not known whether the mail goes through a filter of the server, so nothing is said about one");
        false
    })
}

async fn carries_the_panel(db: &Db) -> bool {
    let hosts = match Channels::email_hosts(db).await {
        Ok(hosts) => hosts,
        Err(error) => {
            tracing::warn!(error = %error, "the mail servers of the panel could not be read, so nothing is said about its own mail");
            return false;
        }
    };
    let asked = async {
        for host in &hosts {
            if is_this_server(host).await {
                return true;
            }
        }
        false
    };
    tokio::time::timeout(RESOLVE, asked)
        .await
        .unwrap_or_else(|_| {
            tracing::warn!(
                hosts = hosts.join(", "),
                "the mail servers of the panel were not resolved in time, so nothing is said about its own mail"
            );
            false
        })
}

async fn is_this_server(host: &str) -> bool {
    match tokio::net::lookup_host((host, 0)).await {
        Ok(mut addresses) => addresses.any(|address| own(address.ip())),
        Err(error) => {
            tracing::warn!(host, error = %error, "a mail server of the panel could not be resolved");
            false
        }
    }
}

fn own(address: IpAddr) -> bool {
    UdpSocket::bind((address, 0)).is_ok()
}
