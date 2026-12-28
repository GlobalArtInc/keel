use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::serde_json;
use keel_containers_rules::ports::Port;
use keel_containers_servers::api::Server;

use crate::api::HostPort;
use crate::busy::{self, is_about};
use crate::create::Creation;
use crate::entity::{container, operation};
use crate::operation::{State, stack};
use crate::ops;
use crate::page::ports_there;
use crate::subject::ENDED;

pub(crate) const RECORDED: &str = "recorded";

pub async fn ports_beside<P>(
    call: &Call<P>,
    server: &Server,
    container: &str,
) -> Result<Vec<HostPort>> {
    let db = call.tx()?;
    let rows = container::Entity::find()
        .filter(container::Column::ServerId.eq(server.id.as_str()))
        .all(db)
        .await?;
    let (own, others): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| row.name == container);
    let mut ports = Vec::new();
    for row in others.iter().filter(|row| row.running) {
        ports.extend(ports_there(row)?);
    }
    let mut ended = operation::Entity::find()
        .filter(operation::Column::ServerId.eq(server.id.as_str()))
        .filter(operation::Column::State.is_in(ENDED.map(State::as_str)));
    if let Some(read_at) = own.first().and_then(|row| row.seen_at) {
        ended = ended.filter(operation::Column::UpdatedAt.gte(read_at));
    }
    let underway = busy::underway(call).await?.into_iter();
    let mut orders: Vec<operation::Model> = underway
        .filter(|order| order.server_id == server.id)
        .collect();
    orders.extend(ended.all(db).await?);
    for order in &orders {
        let is_own = order.op != stack::OP && own.iter().any(|row| is_about(order, row));
        if !is_own {
            ports.extend(brought_up(order, &others, container, server.site())?);
        }
    }
    Ok(ports)
}

fn brought_up(
    order: &operation::Model,
    others: &[container::Model],
    container: &str,
    site: IpAddr,
) -> Result<Vec<HostPort>> {
    let mut rows: Vec<&container::Model> = Vec::new();
    let mut ports: Vec<Port> = Vec::new();
    match order.op.as_str() {
        ops::START | ops::RESTART | ops::UPDATE_START | ops::UPDATE_REVERT | ops::CHANGE => {
            rows.extend(others.iter().filter(|row| is_about(order, row)));
            let named: &[&str] = match order.op.as_str() {
                ops::CHANGE => &["ports", RECORDED],
                ops::UPDATE_START => &[RECORDED],
                _ => &[],
            };
            for name in named {
                let told: Option<Vec<Port>> = serde_json::from_value(order.args[*name].clone())?;
                ports.extend(told.unwrap_or_default());
            }
        }
        ops::CREATE => {
            let creation: Creation = serde_json::from_value(order.args.clone())?;
            ports.extend(creation.spec.ports);
        }
        stack::OP => {
            let (ids, specs) = stack::brought_up(order)?;
            rows.extend(others.iter().filter(|row| {
                let id = row.engine_id.as_ref();
                id.is_some_and(|id| ids.contains(id))
            }));
            for spec in specs {
                if spec.name.as_str() != container {
                    ports.extend(spec.ports);
                }
            }
        }
        _ => {}
    }
    let mut there: Vec<HostPort> = ports.iter().map(|port| HostPort::at(site, port)).collect();
    for row in rows {
        there.extend(ports_there(row)?);
    }
    Ok(there)
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::{DateTime, Utc};

    use super::*;
    use crate::entity::Names;

    fn order(op: &str, args: Value) -> operation::Model {
        operation::Model {
            id: "1".to_owned(),
            server_id: "s".to_owned(),
            function: "containers.container.create".to_owned(),
            name: "next".to_owned(),
            op: op.to_owned(),
            args,
            state: State::Waiting.as_str().to_owned(),
            error: None,
            created_at: DateTime::<Utc>::UNIX_EPOCH,
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
            object: None,
            task: None,
            values_sealed: None,
            also: Names(Vec::new()),
        }
    }

    #[test]
    fn an_order_tells_the_ports_it_will_bring_up_beside_the_container_asked_about() {
        let ports = json!([
            { "server_port": 8081, "container_port": 80, "protocol": "tcp" },
            { "address": "127.0.0.1", "server_port": 8082, "container_port": 81, "protocol": "tcp" },
        ]);
        let spec = |name: &str| {
            json!({
                "name": name, "image": { "reference": "docker.io/library/nginx:1" },
                "restart": "always", "ports": ports,
            })
        };
        let single =
            json!({ "op": "1", "pull": "2", "volumes": [], "network": null, "spec": spec("next") });
        let of_stack = |name: &str| {
            let step = json!({ "create": { "service": "web", "spec": spec(name) } });
            json!({ "stack": "s", "steps": [{ "op": "3", "step": step }], "done": [], "sent": null })
        };
        let all = vec!["10.20.0.5:8081", "127.0.0.1:8082"];
        for (op, args, expected) in [
            (ops::CREATE, single, all.clone()),
            (ops::CHANGE, json!({ "ports": ports }), all.clone()),
            (ops::CHANGE, json!({ "ports": null }), Vec::new()),
            (
                ops::CHANGE,
                json!({ "ports": null, "recorded": ports }),
                all.clone(),
            ),
            (ops::UPDATE_START, json!({ "recorded": ports }), all.clone()),
            (ops::UPDATE_START, json!({ "recorded": null }), Vec::new()),
            (stack::OP, of_stack("site-web"), all),
            (stack::OP, of_stack("api"), Vec::new()),
            (ops::STOP, json!({}), Vec::new()),
        ] {
            let site = "10.20.0.5".parse().expect("an address");
            let told = brought_up(&order(op, args), &[], "api", site).expect("the ports");
            let told: Vec<String> = told
                .iter()
                .map(|port| format!("{}:{}", port.address, port.server_port))
                .collect();
            assert_eq!(told, expected, "{op}");
        }
    }
}
