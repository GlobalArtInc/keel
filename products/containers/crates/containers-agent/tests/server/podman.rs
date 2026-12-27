use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::fake::PATH;

const INSPECT: &str = include_str!(
    "../../../containers-rules/tests/fixtures/podman-libpod/own-alone-initialized.json"
);
const RUNTIME: &str = include_str!(
    "../../../containers-rules/tests/fixtures/podman-libpod/own-alone-initialized.config.json"
);
const VOLUME: &str = "/var/lib/content";
const MARK_OF_INIT: &str = "io.podman.annotations.init";
const ANNOTATIONS: [&str; 2] = ["/Config/Annotations", "/HostConfig/Annotations"];

pub const STORAGE: &str = "/var/lib/containers/storage";

fn template(text: &str, id: &str) -> Value {
    let known: Value = serde_json::from_str(INSPECT).unwrap();
    serde_json::from_str(&text.replace(known["Id"].as_str().unwrap(), id)).unwrap()
}

pub fn created(
    id: &str,
    body: &Value,
    networks: &BTreeMap<String, String>,
    image_labels: &BTreeMap<&str, &str>,
) -> Value {
    let mut inspect = template(INSPECT, id);
    let given = |field: &str, usual: Value| body.get(field).cloned().unwrap_or(usual);
    let number = |pointer: &str| body.pointer(pointer).and_then(Value::as_u64);

    let config = &mut inspect["Config"];
    let hostname = given("hostname", json!(id[..12]));
    let mut variables = vec![json!(PATH), json!("container=podman")];
    for (name, value) in body["env"].as_object().unwrap() {
        variables.push(json!(format!("{name}={}", value.as_str().unwrap())));
    }
    variables.push(json!(format!("HOSTNAME={}", hostname.as_str().unwrap())));
    let mut labels = json!(image_labels);
    for (label, value) in body["labels"].as_object().unwrap() {
        labels[label] = value.clone();
    }
    for (field, value) in [
        ("Env", json!(variables)),
        ("Hostname", hostname),
        ("Labels", labels),
        ("Image", body["image"].clone()),
        ("Cmd", given("command", Value::Null)),
        ("Entrypoint", given("entrypoint", Value::Null)),
        ("User", given("user", json!(""))),
        ("WorkingDir", given("work_dir", json!("/"))),
        ("StopTimeout", given("stop_timeout", json!(10))),
        ("Healthcheck", given("healthconfig", Value::Null)),
    ] {
        config[field] = value;
    }

    let mounts: Vec<Value> = mounted(body).collect();
    let binds = mounts.iter().map(|mount| {
        let named = mount["Name"].as_str().or(mount["Source"].as_str());
        let target = mount["Destination"].as_str().unwrap();
        format!("{}:{target}:rprivate", named.unwrap())
    });
    let memory = number("/resource_limits/memory/limit").unwrap_or_default();
    let quota = number("/resource_limits/cpu/quota").unwrap_or_default();
    let ids = &body["idmappings"]["UIDMap"][0];
    let ids = json!([format!("0:{}:{}", ids["host_id"], ids["size"])]);
    let host = &mut inspect["HostConfig"];
    for (field, value) in [
        ("Binds", binds.collect()),
        ("Tmpfs", tmpfs(body)),
        ("PortBindings", ports(body)),
        ("Init", body["init"].clone()),
        ("ReadonlyRootfs", body["read_only_filesystem"].clone()),
        ("NetworkMode", body["netns"]["nsmode"].clone()),
        ("CgroupParent", body["cgroup_parent"].clone()),
        ("ShmSize", given("shm_size", json!(65_536_000))),
        (
            "PidsLimit",
            body["resource_limits"]["pids"]["limit"].clone(),
        ),
        ("Memory", json!(memory)),
        ("MemorySwap", json!(memory * 2)),
        ("CpuQuota", json!(quota)),
        ("NanoCpus", json!(quota * 10_000)),
        ("Ulimits", limits(body)),
        ("IDMappings", json!({ "UidMap": ids, "GidMap": ids })),
    ] {
        host[field] = value;
    }

    inspect["Name"] = body["name"].clone();
    inspect["Mounts"] = json!(mounts);
    inspect["BoundingCaps"] = body["cap_add"].clone();
    inspect["EffectiveCaps"] = body["cap_add"].clone();
    inspect["NetworkSettings"]["Networks"] = joined(id, body, networks);
    inspect["NetworkSettings"]["Ports"] = ports(body);
    let annotations = match body["init"] == true {
        true => json!({ MARK_OF_INIT: "TRUE" }),
        false => json!({}),
    };
    for pointer in ANNOTATIONS {
        *inspect.pointer_mut(pointer).unwrap() = annotations.clone();
    }
    inspect.as_object_mut().unwrap().remove("OCIConfigPath");
    inspect["State"]["Status"] = json!("created");
    inspect
}

pub fn prepare(base: &Path, inspect: &mut Value) {
    let id = inspect["Id"].as_str().unwrap().to_owned();
    let (whole, mut config) = (template(INSPECT, &id), template(RUNTIME, &id));
    let (from, count) = {
        let map = inspect["HostConfig"]["IDMappings"]["UidMap"][0].as_str();
        let mut parts = map.unwrap().split(':').skip(1);
        let mut next = || parts.next().unwrap().parse::<u32>().unwrap();
        (next(), next())
    };
    let ids = json!([{ "containerID": 0, "hostID": from, "size": count }]);
    config["process"]["env"] = inspect["Config"]["Env"].clone();
    config["linux"]["uidMappings"] = ids.clone();
    config["linux"]["gidMappings"] = ids;
    let mounts = config["mounts"].as_array_mut().unwrap();
    mounts.retain(|mount| mount["destination"] != VOLUME);
    for mount in inspect["Mounts"].as_array().unwrap() {
        let access = if mount["RW"] == true { "rw" } else { "ro" };
        mounts.push(json!({
            "destination": mount["Destination"], "type": "bind", "source": mount["Source"],
            "options": [access, "bind", "rprivate", "nosuid", "nodev"],
        }));
    }
    for pointer in ANNOTATIONS {
        let given = inspect
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap();
        for (name, value) in whole.pointer(pointer).unwrap().as_object().unwrap() {
            if name != MARK_OF_INIT {
                given.insert(name.clone(), value.clone());
            }
        }
        config["annotations"] = json!(given);
    }
    let path = whole["OCIConfigPath"].as_str().unwrap();
    let place = base.join(path.trim_start_matches('/'));
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    fs::write(place, config.to_string()).unwrap();
    inspect["OCIConfigPath"] = json!(path);
    inspect["State"]["Status"] = json!("initialized");
}

fn mounted(body: &Value) -> impl Iterator<Item = Value> {
    let list = |field: &str| body[field].as_array().unwrap().iter();
    let is_written = |mount: &Value| !mount["Options"].as_array().unwrap().contains(&json!("ro"));
    let volumes = list("volumes").map(move |volume| {
        let name = volume["Name"].as_str().unwrap();
        json!({
            "Type": "volume", "Name": name, "Source": format!("{STORAGE}/volumes/{name}/_data"),
            "Destination": volume["Dest"], "Driver": "local", "Mode": "",
            "Options": ["bind", "nosuid", "nodev", "idmap"], "RW": is_written(volume),
            "Propagation": "rprivate",
        })
    });
    let folders = list("mounts").filter(|mount| mount["type"] == "bind");
    let folders = folders.map(|mount| {
        let is_read_only = mount["options"].as_array().unwrap().contains(&json!("ro"));
        json!({
            "Type": "bind", "Source": mount["source"], "Destination": mount["destination"],
            "Driver": "", "Mode": "", "Options": ["nosuid", "nodev", "rbind"],
            "RW": !is_read_only, "Propagation": "rprivate",
        })
    });
    volumes.chain(folders)
}

fn tmpfs(body: &Value) -> Value {
    let mounts = body["mounts"].as_array().unwrap().iter();
    let mounts = mounts
        .filter(|mount| mount["type"] == "tmpfs")
        .map(|mount| {
            let options = mount["options"].as_array().unwrap().iter();
            let options: Vec<&str> = options.map(|option| option.as_str().unwrap()).collect();
            let target = mount["destination"].as_str().unwrap().to_owned();
            (target, json!(options.join(",")))
        });
    Value::Object(mounts.collect())
}

fn ports(body: &Value) -> Value {
    let mut bindings = Map::new();
    for port in body["portmappings"].as_array().unwrap() {
        let name = format!(
            "{}/{}",
            port["container_port"],
            port["protocol"].as_str().unwrap()
        );
        let binding = json!({
            "HostIp": port["host_ip"], "HostPort": port["host_port"].to_string(),
        });
        let bound = bindings.entry(name).or_insert_with(|| json!([]));
        bound.as_array_mut().unwrap().push(binding);
    }
    Value::Object(bindings)
}

fn limits(body: &Value) -> Value {
    let limits = body["r_limits"].as_array().unwrap().iter();
    let limits = limits.map(|limit| {
        let name = limit["type"].as_str().unwrap().to_uppercase();
        json!({ "Name": format!("RLIMIT_{name}"), "Soft": limit["soft"], "Hard": limit["hard"] })
    });
    limits.collect()
}

fn joined(id: &str, body: &Value, networks: &BTreeMap<String, String>) -> Value {
    let wanted = body["Networks"].as_object().unwrap();
    if wanted.is_empty() {
        return json!({ "none": { "NetworkID": "none", "IPAMConfig": null } });
    }
    let joined = networks.iter().filter_map(|(name, network)| {
        let mut aliases = wanted.get(network)?["aliases"].as_array()?.clone();
        aliases.push(json!(id[..12]));
        let joined = json!({ "NetworkID": network, "Aliases": aliases, "IPAMConfig": null });
        Some((name.clone(), joined))
    });
    Value::Object(joined.collect())
}
