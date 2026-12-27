use keel::prelude::*;

const SERVICE: &str = "Service";
const CLUSTER_IP: &str = "clusterIP";
const CLUSTER_IPS: &str = "clusterIPs";
const NODE_PORT: &str = "nodePort";
const WITHOUT_ADDRESS: &str = "ExternalName";
const ON_NODES: [&str; 2] = ["NodePort", "LoadBalancer"];

pub(crate) fn restore(live: &Value, sent: &mut Value) {
    if live["kind"] != SERVICE {
        return;
    }
    let types = [type_of(live), type_of(sent)].map(str::to_owned);
    let Some(spec) = sent.get_mut("spec").and_then(Value::as_object_mut) else {
        return;
    };
    let old = &live["spec"];
    if types.iter().all(|name| name != WITHOUT_ADDRESS) {
        if let Some(address) = old.get(CLUSTER_IP)
            && !spec.contains_key(CLUSTER_IP)
        {
            spec.insert(CLUSTER_IP.to_owned(), address.clone());
        }
        if let Some(addresses) = old.get(CLUSTER_IPS)
            && !spec.contains_key(CLUSTER_IPS)
            && spec.get(CLUSTER_IP) == old.get(CLUSTER_IP)
        {
            spec.insert(CLUSTER_IPS.to_owned(), addresses.clone());
        }
    }
    let on_nodes = types.iter().all(|name| ON_NODES.contains(&name.as_str()));
    let Some(ports) = spec
        .get_mut("ports")
        .and_then(Value::as_array_mut)
        .filter(|_| on_nodes)
    else {
        return;
    };
    let taken: Vec<Value> = ports
        .iter()
        .filter_map(|port| port.get(NODE_PORT).cloned())
        .collect();
    for port in ports {
        let number = old["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|old| old.get("name") == port.get("name"))
            .and_then(|old| old.get(NODE_PORT))
            .filter(|number| !taken.contains(number));
        if let Some(number) = number
            && let Some(port) = port.as_object_mut()
            && !port.contains_key(NODE_PORT)
        {
            port.insert(NODE_PORT.to_owned(), number.clone());
        }
    }
}

pub(crate) fn leave_out(sent: &Value, taken: &mut Value) {
    if sent["kind"] != SERVICE {
        return;
    }
    let Some(spec) = taken.get_mut("spec").and_then(Value::as_object_mut) else {
        return;
    };
    for key in [CLUSTER_IP, CLUSTER_IPS] {
        if sent["spec"].get(key).is_none() {
            spec.shift_remove(key);
        }
    }
    let ports = spec.get_mut("ports").and_then(Value::as_array_mut);
    for (index, port) in ports.into_iter().flatten().enumerate() {
        if sent["spec"]["ports"][index].get(NODE_PORT).is_none()
            && let Some(port) = port.as_object_mut()
        {
            port.shift_remove(NODE_PORT);
        }
    }
}

fn type_of(service: &Value) -> &str {
    service["spec"]["type"].as_str().unwrap_or("ClusterIP")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(name: &str, address: Value, ports: Value) -> Value {
        let mut service = json!({ "kind": SERVICE, "spec": { "type": name, "ports": ports } });
        if !address.is_null() {
            service["spec"][CLUSTER_IP] = address;
        }
        service
    }

    #[test]
    fn what_the_cluster_assigned_comes_back_unless_the_type_gives_it_up() {
        let live = service(
            "NodePort",
            json!("10.96.0.12"),
            json!([{ "name": "web", "port": 80, "nodePort": 30080 }]),
        );
        let cleared = json!([{ "name": "tls", "port": 443 }, { "name": "web", "port": 80 }]);
        let kept = json!([{ "name": "tls", "port": 443 },
                          { "name": "web", "port": 80, "nodePort": 30080 }]);
        for (name, address, ports) in [
            ("LoadBalancer", json!("10.96.0.12"), &kept),
            ("ClusterIP", json!("10.96.0.12"), &cleared),
            ("ExternalName", Value::Null, &cleared),
        ] {
            let mut sent = service(name, Value::Null, cleared.clone());
            restore(&live, &mut sent);
            assert_eq!(sent, service(name, address, ports.clone()));
        }
        let moved = json!([{ "name": "tls", "port": 443, "nodePort": 30080 },
                           { "name": "web", "port": 80 }]);
        let mut sent = service("NodePort", json!("None"), moved);
        let own = sent.clone();
        restore(&live, &mut sent);
        assert_eq!(sent, own);
    }

    #[test]
    fn what_a_dry_run_assigned_is_not_a_change_and_what_was_asked_for_is() {
        let ports = |first: Value| json!([first, { "port": 443, "nodePort": 30443 }]);
        let sent = service("NodePort", Value::Null, ports(json!({ "port": 80 })));
        let mut taken = service(
            "NodePort",
            json!("10.96.0.12"),
            ports(json!({ "port": 80, "nodePort": 31234 })),
        );
        leave_out(&sent, &mut taken);
        assert_eq!(taken, sent);
    }
}
