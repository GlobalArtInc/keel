use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel_host::api::{HostExecutor, Origin, upstream_version};

use crate::{PRODUCT, domain, mailbox};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("hosting.mail", "hosting.mail.component.title")
        .icon("mail")
        .order(60)
        .covers(["hosting_mail"])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let packages = host.pkg();
    let postfix = packages.get("postfix").await?;
    let dovecot = packages.get("dovecot-core").await?;
    let mailboxes = mailbox::Entity::find().count(call.db()).await?;
    let mut facts = ComponentFacts::new()
        .package("Postfix", postfix.as_deref().map(upstream_version))
        .package("Dovecot", dovecot.as_deref().map(upstream_version))
        .holds("hosting.mail.component.mailboxes", mailboxes);
    if mailboxes == 0 {
        let domains = domain::Entity::find().count(call.db()).await?;
        if domains > 0 {
            facts = facts.holds("hosting.mail.component.domains", domains);
        }
    }
    Ok(facts)
}
