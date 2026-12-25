use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel_host::api::{HostExecutor, Origin, component_programs, component_services, package_fact};

use crate::{PRODUCT, account};

const SERVICE: &str = "vsftpd";

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("hosting.ftp", "hosting.ftp.component.title")
        .icon("upload")
        .order(30)
        .covers(["hosting_ftp"])
        .needs(["hosting.site"])
        .facts(facts)
        .switch(
            "hosting.ftp.component.keeps",
            component_services(PRODUCT, [SERVICE]),
        )
        .programs(component_programs(PRODUCT, [SERVICE]))
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let vsftpd = host.pkg().get(SERVICE).await;
    let accounts = account::Entity::find().count(call.db()).await?;
    Ok(package_fact(ComponentFacts::new(), SERVICE, vsftpd)
        .holds("hosting.ftp.component.accounts", accounts))
}
