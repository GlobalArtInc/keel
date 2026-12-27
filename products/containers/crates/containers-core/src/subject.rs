use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::actions::REMOVE;
use crate::api::{HostPort, Subject};
use crate::busy::{self, container_in};
use crate::entity::container;
use crate::offers::OWN;
use crate::page::{found, recorded_ports};

pub async fn subject<P>(call: &Call<P>, id: &str) -> Result<Subject> {
    let row = found(call.db(), id).await?;
    told(call, row).await
}

pub async fn subject_named<P>(call: &Call<P>, server: &str, name: &str) -> Result<Option<Subject>> {
    let row = container::Entity::find()
        .filter(container::Column::ServerId.eq(server))
        .filter(container::Column::Name.eq(name))
        .one(call.db())
        .await?;
    match row {
        Some(row) => told(call, row).await.map(Some),
        None => Ok(None),
    }
}

async fn told<P>(call: &Call<P>, row: container::Model) -> Result<Subject> {
    let is_leaving = busy::underway(call)
        .await?
        .iter()
        .any(|one| one.function == REMOVE && container_in(one) == Some(row.id.as_str()));
    let is_own = row.kind == OWN;
    let is_alone = row.project.is_none();
    Ok(Subject {
        is_own,
        is_changed: !is_own && is_alone && row.number.is_some(),
        stands_alone: is_own && is_alone,
        is_leaving,
        ports: recorded_ports(&row)
            .into_iter()
            .map(|port| HostPort {
                address: port.address,
                server_port: port.server_port,
                container_port: port.container_port,
            })
            .collect(),
        id: row.id,
        server: row.server_id,
        name: row.name,
    })
}
