use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use serde_json::{Map, Value, json};

use super::podman;

pub const PATH: &str = "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
pub const REMAP: u32 = 100_000;
pub const DIGESTS: [&str; 2] = [
    "sha256:1111111111111111111111111111111111111111111111111111111111111111",
    "sha256:2222222222222222222222222222222222222222222222222222222222222222",
];
pub const REPOSITORY: &str = "docker.io/library/magazine";

const TEMPLATE: &str =
    include_str!("../../../containers-rules/tests/fixtures/docker-29/foreign-simple.json");

#[derive(Default)]
pub struct World {
    pub base: PathBuf,
    pub containers: BTreeMap<String, Value>,
    pub volumes: BTreeMap<String, Value>,
    pub networks: BTreeMap<String, String>,
    pub network_labels: BTreeMap<String, Value>,
    pub network_details: BTreeMap<String, Map<String, Value>>,
    pub calls: Vec<String>,
    pub reads: Vec<String>,
    pub lost: Option<&'static str>,
    pub cut: Option<Cut>,
    pub spoil: Option<(&'static str, Value)>,
    pub crashing: Option<String>,
    pub refusing: Option<(&'static str, String)>,
    pub silent: Option<String>,
    pub shares_ids: bool,
    pub is_podman: bool,
    pub without_names: bool,
    pub without_images: bool,
    pub keeps_prepared: bool,
    pub keeps_running: Option<String>,
    pub log: String,
    pub started_early: bool,
    pub registries: Option<Value>,
    pub pull: Vec<Value>,
    pub image_volumes: Vec<&'static str>,
    pub image_labels: BTreeMap<&'static str, &'static str>,
    pub on_call: Option<OnCall>,
    pub shell: Option<Value>,
    made: u64,
}

pub struct Cut {
    pub after: usize,
    pub performed: bool,
    pub has_come: bool,
}

type Answer = (u16, Value);
type OnCall = (&'static str, Box<dyn FnOnce() + Send>);

#[derive(Clone)]
pub struct Fake(Arc<Mutex<World>>);

impl Fake {
    pub fn serve(socket: &Path) -> Self {
        let listener = UnixListener::bind(socket).unwrap();
        let fake = Self(Arc::new(Mutex::new(World::default())));
        fake.world()
            .networks
            .insert("bridge".to_owned(), "b".repeat(64));
        let served = fake.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (Ok(stream), served) = (stream, served.clone()) else {
                    return;
                };
                thread::spawn(move || served.converse(stream));
            }
        });
        fake
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }

    pub fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.world().calls)
    }

    fn act_on(&self, path: &str) {
        let mut world = self.world();
        let act = world.on_call.take_if(|(call, _)| path.ends_with(*call));
        drop(world);
        if let Some((_, act)) = act {
            act();
        }
    }

    fn converse(&self, mut stream: UnixStream) {
        let Some((method, path, body)) = request(&mut stream) else {
            return;
        };
        let (path, query) = path.split_once('?').unwrap_or((&path, ""));
        let path = path.trim_start_matches('/');
        let path = match path.split_once('/') {
            Some((version, rest)) if version.starts_with('v') => rest,
            _ => path,
        };
        self.act_on(path);
        let mut world = self.world();
        if method != "GET" {
            world.calls.push(format!("{method} {path}"));
        } else {
            world.reads.push(path.to_owned());
        }
        if world.silent.as_ref().is_some_and(|silent| path == silent) {
            return;
        }
        let is_cut = world.is_cut();
        if is_cut == Some(false) {
            return;
        }
        let (status, answer) = world.answer(&method, path, &pairs(query), &body);
        let is_lost = method != "GET" && world.lost.is_some_and(|lost| path.ends_with(lost));
        if is_lost {
            world.lost = None;
        }
        if is_lost || is_cut.is_some() {
            return;
        }
        drop(world);
        let text = match status {
            204 | 304 => String::new(),
            _ => answer
                .as_str()
                .map_or_else(|| answer.to_string(), str::to_owned),
        };
        let head = match status {
            101 => "HTTP/1.1 101 UPGRADED\r\n\r\n".to_owned(),
            _ => format!(
                "HTTP/1.1 {status} Said\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                text.len()
            ),
        };
        stream.write_all((head + &text).as_bytes()).ok();
    }
}

impl World {
    pub fn id_of(&self, name: &str) -> String {
        let named = |inspect: &Value| bare_name(inspect) == name;
        let found = self.containers.iter().find(|(_, inspect)| named(inspect));
        found
            .unwrap_or_else(|| panic!("no container {name}"))
            .0
            .clone()
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .containers
            .values()
            .map(|inspect| bare_name(inspect).to_owned())
            .collect();
        names.sort();
        names
    }

    fn is_cut(&mut self) -> Option<bool> {
        let cut = self.cut.as_mut()?;
        if cut.after > 0 {
            cut.after -= 1;
            return None;
        }
        cut.has_come = true;
        Some(std::mem::take(&mut cut.performed))
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.containers[id]["State"]["Running"] == true
    }

    pub fn running(&self) -> Vec<String> {
        let mut names = self.names();
        names.retain(|name| self.is_running(&self.id_of(name)));
        names
    }

    pub fn put(&mut self, name: &str, change: impl FnOnce(&mut Value)) -> String {
        let id = self.new_id();
        let mut inspect: Value = serde_json::from_str(TEMPLATE).unwrap();
        inspect["Id"] = json!(id);
        inspect["Name"] = json!(format!("/{name}"));
        inspect["NetworkSettings"]["Networks"]["bridge"]["NetworkID"] = json!("b".repeat(64));
        set_running(&mut inspect, false, 0);
        change(&mut inspect);
        self.containers.insert(id.clone(), inspect);
        id
    }

    fn new_id(&mut self) -> String {
        self.made += 1;
        format!("{:064x}", 0xc000 + self.made)
    }

    fn root(&self) -> String {
        match (self.is_podman, self.shares_ids) {
            (true, _) => podman::STORAGE.to_owned(),
            (false, true) => "/var/lib/docker".to_owned(),
            (false, false) => format!("/var/lib/docker/{REMAP}.{REMAP}"),
        }
    }

    pub fn put_volume(&mut self, name: &str) {
        let place = format!("{}/volumes/{name}/_data", self.root());
        self.made += 1;
        let volume = json!({
            "Name": name, "Driver": "local", "Mountpoint": place, "Scope": "local",
            "CreatedAt": format!("made {}", self.made), "Labels": null, "Options": null,
        });
        self.volumes.insert(name.to_owned(), volume);
    }

    fn answer(
        &mut self,
        method: &str,
        path: &str,
        query: &BTreeMap<String, String>,
        body: &Value,
    ) -> Answer {
        let parts: Vec<&str> = path.split('/').collect();
        match (method, parts.as_slice()) {
            ("GET", ["_ping"]) => (200, json!("OK")),
            ("GET", ["version"]) => {
                let (name, version, api) = match self.is_podman {
                    true => ("Podman Engine", "5.4.2", "1.41"),
                    false => ("Engine", "29.0.1", "1.51"),
                };
                (
                    200,
                    json!({
                        "Version": version, "ApiVersion": api, "MinAPIVersion": "1.24",
                        "Components": [{ "Name": name, "Version": version }],
                    }),
                )
            }
            ("GET", ["libpod", "info"]) => {
                (200, json!({ "store": { "graphRoot": podman::STORAGE } }))
            }
            ("GET", ["libpod", "networks", "json"]) => {
                let networks = self.networks.iter().map(|(name, id)| {
                    let labels = self.network_labels.get(id);
                    let mut network = json!({
                        "id": id, "name": name, "driver": "bridge", "labels": labels,
                        "dns_enabled": !self.without_names,
                    });
                    let details = self.network_details.get(name).cloned();
                    let fields = network.as_object_mut().unwrap();
                    fields.extend(details.unwrap_or_default());
                    network
                });
                (200, networks.collect())
            }
            ("GET", ["libpod", "containers", id, "json"]) => match self.containers.get(*id) {
                Some(inspect) => (200, inspect.clone()),
                None => missing(id),
            },
            ("GET", ["libpod", "containers", _, "logs"]) => (200, json!(self.log)),
            ("POST", ["libpod", "containers", "create"]) => {
                let id = self.new_id();
                let mut inspect = podman::created(&id, body, &self.networks, &self.image_labels);
                if let Some((place, value)) = self.spoil.clone() {
                    *inspect.pointer_mut(place).unwrap() = value;
                }
                self.containers.insert(id.clone(), inspect);
                (201, json!({ "Id": id, "Warnings": [] }))
            }
            ("POST", ["libpod", "containers", id, "init"]) => {
                let wanted = held_ports(&self.containers[*id]);
                let is_held = self.containers.iter().any(|(other, inspect)| {
                    let state = inspect["State"]["Status"].as_str().unwrap();
                    other.as_str() != *id
                        && matches!(state, "initialized" | "running" | "paused")
                        && held_ports(inspect).iter().any(|port| wanted.contains(port))
                });
                let inspect = self.containers.get_mut(*id).unwrap();
                let refused = ("init", bare_name(inspect).to_owned());
                if is_held || self.refusing.as_ref() == Some(&refused) {
                    let message = "listen tcp4 127.0.0.1:18080: bind: address already in use";
                    return (500, json!({ "message": message }));
                }
                podman::prepare(&self.base, inspect);
                if self.started_early {
                    set_running(inspect, true, 0);
                    return (304, Value::Null);
                }
                (204, Value::Null)
            }
            ("POST", ["images", "create"]) => {
                let lines = self.pull.iter().map(|line| format!("{line}\n"));
                (200, Value::String(lines.collect()))
            }
            ("GET", ["info"]) => (
                200,
                json!({
                    "Driver": "overlay2",
                    "DockerRootDir": self.root(),
                    "SecurityOptions": match self.is_podman || self.shares_ids {
                        true => json!(["name=seccomp,profile=builtin"]),
                        false => json!(["name=seccomp,profile=builtin", "name=userns"]),
                    },
                    "CgroupVersion": "2", "CgroupDriver": "systemd", "MemTotal": 8_000_000_000_i64,
                    "RegistryConfig": self.registries,
                }),
            ),
            ("GET", ["containers", "json"]) => {
                let listed = self.containers.iter().map(|(id, inspect)| {
                    json!({
                        "Id": id, "Names": [format!("/{}", bare_name(inspect))], "Created": 1,
                        "State": inspect["State"]["Status"], "Ports": listed_ports(inspect, self.is_podman),
                    })
                });
                (200, listed.collect())
            }
            ("POST", ["containers", "create"]) => self.create(&query["name"], body),
            ("POST", ["containers", _, "exec"]) if self.shell.is_some() => {
                (201, json!({ "Id": "e".repeat(64) }))
            }
            ("POST", ["exec", _, "start"]) => (101, json!("$ ")),
            ("GET", ["exec", _, "json"]) => (200, json!(self.shell)),
            (_, ["containers", id, rest @ ..]) => self.container(method, id, rest, query),
            ("GET", ["volumes"]) => {
                let volumes: Vec<&Value> = self.volumes.values().collect();
                (200, json!({ "Volumes": volumes }))
            }
            ("POST", ["volumes", "create"]) => {
                let name = body["Name"].as_str().unwrap().to_owned();
                if let Some(there) = self.volumes.get(&name) {
                    let mut there = there.clone();
                    if !self.is_podman {
                        there["Labels"] = Value::Null;
                    }
                    return (201, there);
                }
                self.put_volume(&name);
                let made = self.volumes.get_mut(&name).unwrap();
                made["Labels"] = body["Labels"].clone();
                (201, made.clone())
            }
            ("GET", ["volumes", name]) => match self.volumes.get(*name) {
                Some(volume) => (200, volume.clone()),
                None => missing(name),
            },
            ("DELETE", ["volumes", name]) => match self.volumes.remove(*name) {
                Some(_) => (204, Value::Null),
                None => missing(name),
            },
            ("GET", ["networks"]) => {
                let networks = self.networks.iter().map(|(name, id)| {
                    let labels = self.network_labels.get(id);
                    let mut network = json!({
                        "Id": id, "Name": name, "Driver": "bridge", "Internal": false,
                        "Labels": labels,
                    });
                    let details = self.network_details.get(name).cloned();
                    let fields = network.as_object_mut().unwrap();
                    fields.extend(details.unwrap_or_default());
                    network
                });
                (200, networks.collect())
            }
            ("POST", ["networks", "create"]) => {
                self.made += 1;
                let id = format!("{:064x}", 0xe000 + self.made);
                let name = body["Name"].as_str().unwrap().to_owned();
                if self.networks.contains_key(&name) {
                    return (409, json!({ "message": "the network is there" }));
                }
                self.networks.insert(name, id.clone());
                self.network_labels
                    .insert(id.clone(), body["Labels"].clone());
                (201, json!({ "Id": id, "Warning": "" }))
            }
            ("DELETE", ["networks", id]) => {
                self.networks.retain(|_, known| known != id);
                (204, Value::Null)
            }
            ("GET", ["images", name @ .., "json"]) => self.image(&name.join("/")),
            _ => missing(path),
        }
    }

    fn image(&self, name: &str) -> Answer {
        let Some(place) = DIGESTS
            .iter()
            .position(|digest| name == format!("{REPOSITORY}@{digest}"))
            .or_else(|| (name == format!("{REPOSITORY}:6")).then_some(0))
            .filter(|_| !self.without_images)
        else {
            return missing(name);
        };
        let volumes: Map<String, Value> = self
            .image_volumes
            .iter()
            .map(|path| ((*path).to_owned(), json!({})))
            .collect();
        (
            200,
            json!({
                "Id": image_id(place), "RepoTags": [], "Size": 1,
                "RepoDigests": [format!("magazine@{}", DIGESTS[place])],
                "Config": { "User": "", "Labels": self.image_labels, "Volumes": volumes },
            }),
        )
    }

    fn container(
        &mut self,
        method: &str,
        id: &str,
        rest: &[&str],
        query: &BTreeMap<String, String>,
    ) -> Answer {
        let crashing = self.crashing.clone();
        let Some(inspect) = self.containers.get_mut(id) else {
            return missing(id);
        };
        let call = rest.first().copied().unwrap_or("remove");
        let refused = (call, bare_name(inspect).to_owned());
        if method != "GET" && self.refusing.as_ref() == Some(&refused) {
            return (500, json!({ "message": format!("{call} is not done") }));
        }
        let running = inspect["State"]["Running"] == true;
        let is_paused = inspect["State"]["Paused"] == true;
        let is_prepared = inspect["State"]["Status"] == "initialized";
        let is_stopping = inspect["State"]["Status"] == "stopping";
        match (method, rest) {
            ("GET", ["json"]) => return (200, inspect.clone()),
            ("GET", ["logs"]) => return (200, json!(self.log)),
            ("POST", ["unpause"]) if is_paused => set_running(inspect, true, 0),
            ("POST" | "DELETE", ["start" | "stop"] | []) if is_paused && self.is_podman => {
                return (500, json!({ "message": "the container is paused" }));
            }
            ("POST", ["start"]) if is_stopping => {
                return (500, json!({ "message": "the container is being stopped" }));
            }
            ("POST", ["start"]) if running => return (304, Value::Null),
            ("POST", ["stop"]) if inspect["State"]["Status"] == "created" => {}
            ("POST", ["stop"]) if is_prepared && self.keeps_prepared => {}
            ("POST", ["stop"]) if self.keeps_running.as_deref() == Some(id) => {}
            ("POST", ["stop"]) if !running && !is_prepared && !is_stopping => {
                return (304, Value::Null);
            }
            ("POST", ["start" | "restart"]) => {
                let fails = crashing.is_some_and(|image| inspect["Image"] == image);
                set_running(inspect, !fails, i64::from(fails));
            }
            ("POST", ["stop"]) => set_running(inspect, false, 0),
            ("POST", ["rename"]) => {
                let slash = if self.is_podman { "" } else { "/" };
                inspect["Name"] = json!(format!("{slash}{}", query["name"]));
            }
            ("DELETE", []) if running => {
                return (409, json!({ "message": "the container is running" }));
            }
            ("DELETE", []) => drop(self.containers.remove(id)),
            _ => return missing(id),
        }
        (204, Value::Null)
    }

    fn create(&mut self, name: &str, body: &Value) -> Answer {
        let reference = body["Image"].as_str().unwrap();
        let (status, image) = self.image(reference);
        if status != 200 {
            return (status, image);
        }
        let networks = self.networks.clone();
        let labels = self.image_labels.clone();
        let spoil = self.spoil.clone();
        let id = self.put(name, |inspect| {
            inspect["Image"] = image["Id"].clone();
            let host = body["HostConfig"].as_object().unwrap();
            for (field, value) in host {
                inspect["HostConfig"][field] = value.clone();
            }
            for field in [
                "Hostname",
                "User",
                "WorkingDir",
                "Cmd",
                "Entrypoint",
                "StopTimeout",
                "Healthcheck",
                "ExposedPorts",
                "Image",
            ] {
                if let Some(value) = body.get(field) {
                    inspect["Config"][field] = value.clone();
                }
            }
            inspect["NetworkSettings"]["Ports"] = body["HostConfig"]["PortBindings"].clone();
            let mut every = json!(labels);
            for (label, value) in body["Labels"].as_object().unwrap() {
                every[label] = value.clone();
            }
            inspect["Config"]["Labels"] = every;
            let mut variables = vec![json!(PATH)];
            variables.extend(body["Env"].as_array().unwrap().iter().cloned());
            inspect["Config"]["Env"] = json!(variables);
            let mounts = host["Mounts"].as_array().unwrap().iter();
            inspect["Mounts"] = mounts.map(mounted).collect();
            let wanted = body["NetworkingConfig"]["EndpointsConfig"].as_object();
            let joined: Map<String, Value> = networks
                .iter()
                .filter_map(|(name, id)| {
                    let aliases = &wanted?.get(id)?["Aliases"];
                    let network = json!({ "NetworkID": id, "Aliases": aliases });
                    Some((name.clone(), network))
                })
                .collect();
            inspect["NetworkSettings"]["Networks"] = match joined.is_empty() {
                true => json!({ "none": { "NetworkID": "" } }),
                false => Value::Object(joined),
            };
            if let Some((place, value)) = spoil {
                *inspect.pointer_mut(place).unwrap() = value;
            }
        });
        (201, json!({ "Id": id, "Warnings": [] }))
    }
}

pub fn image_id(place: usize) -> String {
    format!("sha256:{:064x}", 0xa000 + place)
}

pub fn mounted(asked: &Value) -> Value {
    let source = asked["Source"].as_str().unwrap_or_default();
    let is_volume = asked["Type"] == "volume";
    let place = match is_volume {
        true => format!("/var/lib/docker/{REMAP}.{REMAP}/volumes/{source}/_data"),
        false => source.to_owned(),
    };
    let mut mount = json!({
        "Type": asked["Type"], "Source": place, "Destination": asked["Target"], "Mode": "",
        "RW": asked["ReadOnly"] != true, "Propagation": if is_volume { "" } else { "rprivate" },
    });
    if is_volume {
        mount["Name"] = json!(source);
        mount["Driver"] = json!("local");
    }
    mount
}

pub fn set_running(inspect: &mut Value, running: bool, code: i64) {
    inspect["State"]["Running"] = json!(running);
    inspect["State"]["Paused"] = json!(false);
    inspect["State"]["Status"] = json!(if running { "running" } else { "exited" });
    inspect["State"]["ExitCode"] = json!(code);
}

fn listed_ports(inspect: &Value, is_podman: bool) -> Value {
    let ports = inspect["NetworkSettings"]["Ports"].as_object();
    let listed = ports.into_iter().flatten().flat_map(|(inside, places)| {
        let (port, protocol) = inside.split_once('/').unwrap();
        let port: u16 = port.parse().unwrap();
        let places = places.as_array().into_iter().flatten();
        places.map(move |place| {
            let public: u16 = place["HostPort"].as_str().unwrap().parse().unwrap();
            json!({
                "IP": place["HostIp"], "PrivatePort": port, "PublicPort": public, "Type": protocol,
            })
        })
    });
    let listed: Vec<Value> = listed.collect();
    let is_in_a_range = |one: &Value| {
        let before = one["PublicPort"].as_u64().unwrap() - 1;
        let mut others = listed.iter();
        others.any(|other| {
            (&other["IP"], &other["Type"]) == (&one["IP"], &one["Type"])
                && other["PublicPort"] == before
        })
    };
    let named = listed
        .iter()
        .filter(|one| !is_podman || !is_in_a_range(one));
    named.cloned().collect()
}

fn held_ports(inspect: &Value) -> Vec<(&str, &Value)> {
    let ports = inspect["HostConfig"]["PortBindings"].as_object();
    let held = ports.into_iter().flatten().flat_map(|(inside, places)| {
        let (_, protocol) = inside.split_once('/').unwrap();
        let places = places.as_array().into_iter().flatten();
        places.map(move |place| (protocol, place))
    });
    held.collect()
}

pub fn bare_name(inspect: &Value) -> &str {
    inspect["Name"].as_str().unwrap().trim_start_matches('/')
}

fn missing(what: &str) -> Answer {
    (404, json!({ "message": format!("no such thing: {what}") }))
}

fn pairs(query: &str) -> BTreeMap<String, String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

fn request(stream: &mut UnixStream) -> Option<(String, String, Value)> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).ok()?;
        head.extend(byte);
    }
    let head = String::from_utf8(head).ok()?;
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    let mut first = head.lines().next()?.split(' ').map(str::to_owned);
    let (method, path) = (first.next()?, unescaped(&first.next()?));
    let body = serde_json::from_slice(&body).unwrap_or_default();
    Some((method, path, body))
}

fn unescaped(path: &str) -> String {
    let mut plain = String::new();
    let mut rest = path;
    while let Some((before, after)) = rest.split_once('%') {
        plain.push_str(before);
        plain.push(u8::from_str_radix(&after[..2], 16).unwrap().into());
        rest = &after[2..];
    }
    plain + rest
}
