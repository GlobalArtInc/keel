use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel_host::api::{HostExecutor, Origin, upstream_version};

use crate::{PRODUCT, account};

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new("hosting.ftp", "hosting.ftp.component.title")
        .icon("upload")
        .order(30)
        .covers(["hosting_ftp"])
        .needs(["hosting.site"])
        .facts(facts)
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let vsftpd = host.pkg().get("vsftpd").await?;
    let accounts = account::Entity::find().count(call.db()).await?;
    Ok(ComponentFacts::new()
        .package("vsftpd", vsftpd.as_deref().map(upstream_version))
        .holds("hosting.ftp.component.accounts", accounts))
}
