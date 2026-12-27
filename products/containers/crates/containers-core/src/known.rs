use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

use crate::api::{HostPort, Known, Present, Underway};
use crate::busy::{self, Busy, of_stack};
use crate::entity::{container, network, volume};
use crate::offers::OWN;
use crate::page::recorded_ports;

pub async fn known<P>(call: &Call<P>, server: &str) -> Result<Known> {
    let db = call.db();
    let busy = Busy::now(call).await?;
    let containers = container::Entity::find()
        .filter(container::Column::ServerId.eq(server))
        .order_by_asc(container::Column::Name)
        .all(db)
        .await?;
    let volumes = volume::Entity::find()
        .filter(volume::Column::ServerId.eq(server))
        .all(db)
        .await?;
    let networks = network::Entity::find()
        .filter(network::Column::ServerId.eq(server))
        .order_by_asc(network::Column::Name)
        .all(db)
        .await?;
    Ok(Known {
        containers: containers
            .into_iter()
            .map(|row| Present {
                is_busy: busy.holds_container(&row),
                is_own: row.kind == OWN,
                is_running: row.running,
                ports: recorded_ports(&row)
                    .into_iter()
                    .map(|port| HostPort {
                        address: port.address,
                        server_port: port.server_port,
                        container_port: port.container_port,
                    })
                    .collect(),
                id: row.id,
                name: row.name,
                project: row.project,
                service: row.service,
                engine_id: row.engine_id,
                number: row.number,
                want: row.want,
                status: row.status,
                health: row.health,
                exit_code: row.exit_code,
                cpu: row.cpu,
                memory_used: row.memory_used,
            })
            .collect(),
        volumes: volumes.into_iter().map(|row| row.name).collect(),
        networks: networks
            .into_iter()
            .map(|row| (row.name, row.engine_id, row.own))
            .collect(),
        busy: busy.volumes_and_networks(server),
    })
}

pub async fn stacks_underway<P>(
    call: &Call<P>,
    stacks: &[String],
) -> Result<HashMap<String, Underway>> {
    let mut found = HashMap::new();
    for row in busy::underway(call).await? {
        let stack = stacks
            .iter()
            .find(|stack| row.object.as_deref() == Some(of_stack(stack).as_str()));
        if let (Some(stack), Some(task)) = (stack, row.task) {
            let function = row.function;
            found.insert(stack.clone(), Underway { task, function });
        }
    }
    Ok(found)
}
