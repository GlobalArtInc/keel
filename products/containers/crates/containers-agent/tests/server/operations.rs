use std::fs;
use std::ops::ControlFlow;
use std::sync::atomic::Ordering;
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use keel_containers_agent::{Error, ImagePull, Interface, Outcome, Progress, Server, Store};
use keel_containers_engine::Kind;
use keel_containers_rules::names::{ContainerId, Name};
use keel_containers_rules::taint::{HostPath, Uses};
use nix::unistd::{getegid, geteuid};
use serde_json::{Value, json};

use super::fake::{Cut, DIGESTS, REPOSITORY, mounted, set_running};
use super::{
    Room, SECRET, STACKS, alone, asked, create, hold_the_socket, hold_the_socket_and_the_volume,
    id, key, op, own, plain, shop, shop_on_podman, spec,
};

type Call = fn(&Server, usize, &ContainerId) -> String;

const CALLS: [(&str, Call); 14] = [
    ("get", |server, _, id| {
        key(server.get(&asked(json!({ "id": id }))))
    }),
    ("env.read", |server, _, id| {
        key(server.env_read(&asked(json!({ "id": id }))))
    }),
    ("samples", |server, _, id| {
        key(server.samples(&asked(json!({ "ids": [id] }))))
    }),
    ("logs", |server, _, id| {
        key(server.logs(&asked(json!({ "id": id }))))
    }),
    ("terminal", |server, _, id| {
        let size = json!({ "columns": 80, "rows": 24 });
        let request = json!({ "id": id, "shell": "sh", "size": size });
        key(server.terminal(&asked(request)))
    }),
    ("stop", |server, number, id| {
        key(server.stop(&asked(json!({ "op": op(number), "id": id }))))
    }),
    ("start", |server, number, id| {
        key(server.start(&asked(json!({ "op": op(number), "id": id }))))
    }),
    ("restart", |server, number, id| {
        key(server.restart(&asked(json!({ "op": op(number), "id": id }))))
    }),
    ("update.revert", |server, number, id| {
        key(server.update_revert(&asked(json!({ "op": op(number), "id": id }))))
    }),
    ("remove", |server, number, id| {
        let container = json!({ "id": id });
        key(server.remove(&asked(json!({ "op": op(number), "container": container }))))
    }),
    ("update.start", |server, number, id| {
        let digest = DIGESTS[1];
        key(server.update_start(&asked(
            json!({ "op": op(number), "id": id, "digest": digest }),
        )))
    }),
    ("recreate", |server, number, id| {
        let spec = plain("magazine");
        key(server.recreate(&asked(json!({ "op": op(number), "id": id, "spec": spec }))))
    }),
    ("change", |server, number, id| {
        key(server.change(&asked(json!({ "op": op(number), "id": id, "ports": [] }))))
    }),
    ("adopt", |server, number, id| {
        let spec = plain("blog");
        key(server.adopt(&asked(json!({ "op": op(number), "id": id, "spec": spec }))))
    }),
];

fn row(make: impl Fn(&Room) -> ContainerId) -> Vec<(&'static str, String)> {
    let said = CALLS.iter().map(|(name, call)| {
        let room = shop();
        let id = make(&room);
        (*name, call(&room.server(), 5, &id))
    });
    said.filter(|(_, said)| said != "yes").collect()
}

fn refused<'a>(row: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    row.iter()
        .map(|(name, said)| (*name, said.as_str()))
        .collect()
}

#[test]
fn every_kind_of_container_gets_the_operations_of_its_row() {
    let running = |change: fn(&mut serde_json::Value)| {
        move |room: &Room| {
            id(&room.fake.world().put("other", |inspect| {
                alone(inspect);
                change(inspect);
                set_running(inspect, true, 0);
            }))
        }
    };
    assert_eq!(
        refused(&row(own)),
        [
            ("terminal", "failed.not_found"),
            ("update.revert", "failed.no_previous"),
            ("change", "denied.in_stack"),
            ("adopt", "denied.already_keel"),
        ]
    );
    assert_eq!(
        refused(&row(running(|_| {}))),
        [
            ("terminal", "failed.not_found"),
            ("update.revert", "denied.not_keel"),
            ("remove", "denied.running"),
            ("update.start", "denied.adopt_first"),
            ("recreate", "denied.adopt_first"),
            ("change", "denied.adopt_first"),
        ]
    );
    assert_eq!(
        refused(&row(running(hold_the_socket))),
        [
            ("env.read", "denied.violator"),
            ("terminal", "denied.violator"),
            ("update.revert", "denied.violator"),
            ("remove", "denied.violator"),
            ("update.start", "denied.violator"),
            ("recreate", "denied.violator"),
            ("change", "denied.violator"),
            ("adopt", "denied.violator"),
        ]
    );
}

type Act = fn(&Server, Value) -> String;

#[test]
fn a_container_that_may_be_gone_once_it_stops_is_left_as_it_is_for_who_has_to_keep_it() {
    let acts: [(&str, bool, Act); 3] = [
        ("start", false, |server, request| {
            key(server.start(&asked(request)))
        }),
        ("stop", true, |server, request| {
            key(server.stop(&asked(request)))
        }),
        ("restart", true, |server, request| {
            key(server.restart(&asked(request)))
        }),
    ];
    for (action, is_up, act) in acts {
        for (removes, said) in [
            (json!(true), "failed.gone_when_stopped"),
            (Value::Null, "failed.gone_when_stopped"),
            (json!(false), "yes"),
        ] {
            let room = shop();
            let id = room.fake.world().put("other", |inspect| {
                alone(inspect);
                inspect["HostConfig"]["AutoRemove"] = removes.clone();
                set_running(inspect, is_up, 0);
            });
            let server = room.server();
            let kept = json!({ "op": op(1), "id": id, "keep": true });
            assert_eq!(act(&server, kept), said, "{action} {removes}");
            if said == "yes" {
                continue;
            }
            assert_eq!(room.fake.calls(), Vec::<String>::new());
            assert_eq!(room.fake.world().is_running(&id), is_up);
            let unmarked = json!({ "op": op(2), "id": id });
            assert_eq!(act(&server, unmarked), "yes", "{action} {removes}");
        }
    }
}

#[test]
fn a_volume_or_a_network_goes_only_when_keel_made_it_and_nothing_uses_it() {
    let room = shop();
    let server = room.server();
    let volume = |number, name: &str| {
        key(server.volume_remove(&asked(json!({ "op": op(number), "name": name }))))
    };
    assert_eq!(volume(1, "content"), "denied.not_keel");
    assert_eq!(volume(2, "nothing"), "failed.not_found");
    let made = json!({ "op": op(3), "name": "cache" });
    assert_eq!(key(server.volume_create(&asked(made))), "yes");
    let again = json!({ "op": op(4), "name": "cache" });
    assert_eq!(key(server.volume_create(&asked(again))), "failed.exists");
    assert_eq!(volume(5, "cache"), "yes");

    let network = |number, id: &str| {
        key(server.network_remove(&asked(json!({ "op": op(number), "id": id }))))
    };
    assert_eq!(network(6, &"a".repeat(64)), "denied.not_keel");
    let made = json!({ "op": op(7), "name": "back" });
    assert_eq!(key(server.network_create(&asked(made))), "yes");
    let made = room.fake.world().networks["back"].clone();
    assert_eq!(network(8, &made), "yes");
    let bridge = json!({ "op": op(9), "name": "bridge" });
    assert_eq!(key(server.network_create(&asked(bridge))), "failed.exists");
}

#[test]
fn nothing_starts_beside_a_violator_that_shares_its_volume() {
    let room = shop();
    let own = own(&room);
    let server = room.server();
    let stop = json!({ "op": op(2), "id": own });
    assert_eq!(key(server.stop(&asked(stop))), "yes");
    let runner = room
        .fake
        .world()
        .put("runner", hold_the_socket_and_the_volume);
    let start = json!({ "op": op(3), "id": own });
    let refused = server.start(&asked(start)).unwrap_err();
    assert_eq!(refused.key(), "containers.denied.neighbour_volume");
    assert_eq!(refused.params()["resource"], "content");
    assert_eq!(refused.params()["neighbour"], "runner");
    let start = json!({ "op": op(4), "id": runner });
    assert_eq!(key(server.start(&asked(start))), "denied.reached_volume");
    assert_eq!(key(server.create(&create(5))), "denied.neighbour_volume");
    assert!(room.fake.world().running().is_empty());
}

#[test]
fn a_container_is_not_made_in_the_network_of_a_violator_unless_root_trusts_it() {
    let room = shop();
    let back = "e".repeat(64);
    room.fake.world().networks.insert("back".to_owned(), back);
    let mut request = create(1);
    let mut beside = spec();
    beside["networks"] = json!([{ "name": "back" }]);
    request.spec = asked(beside);
    request.start = false;
    let server = room.server();
    let own = server.create(&request).unwrap().id.unwrap();
    room.fake.world().put("runner", |inspect| {
        hold_the_socket(inspect);
        inspect["HostConfig"]["NetworkMode"] = json!("shop");
        let shop = json!({ "shop": { "NetworkID": "a".repeat(64) } });
        inspect["NetworkSettings"]["Networks"] = shop;
    });
    let refused = server.create(&create(2)).unwrap_err();
    assert_eq!(refused.key(), "containers.denied.neighbour_network");
    assert_eq!(refused.params()["neighbour"], "runner");
    let recreate = json!({ "op": op(3), "id": own, "spec": spec() });
    let refused = server.recreate(&asked(recreate)).unwrap_err();
    assert_eq!(refused.key(), "containers.denied.neighbour_network");
    assert_eq!(room.fake.world().containers.len(), 2);
    let policy = json!({ "engine": "docker", "trusted_networks": ["shop"] });
    assert_eq!(key(room.server_with(policy).create(&create(4))), "yes");
}

#[test]
fn the_address_for_sites_is_told_and_only_whether_the_panel_is_known() {
    let room = shop();
    *room.ports.interfaces.lock().unwrap() = Some(Vec::new());
    for (mut policy, site, panel_known) in [
        (json!({}), "127.0.0.1", false),
        (json!({ "site_address": "10.20.0.5" }), "10.20.0.5", false),
        (
            json!({ "site_address": "10.20.0.5", "panel_addresses": ["10.20.0.1"] }),
            "10.20.0.5",
            true,
        ),
        (
            json!({ "site_address": "10.20.0.5", "panel_addresses": ["fd00::1"] }),
            "10.20.0.5",
            false,
        ),
    ] {
        policy["engine"] = json!("docker");
        let told = room.server_with(policy).addresses().unwrap();
        assert_eq!(
            serde_json::to_value(told).unwrap(),
            json!({ "addresses": [], "site": site, "panel_known": panel_known })
        );
    }
}

#[test]
fn the_addresses_of_the_server_are_told_without_those_no_port_is_opened_on() {
    let told = |room: &Room, engine: &str, found: &[(&str, &str)]| {
        let found = found.iter().map(|(name, address)| Interface {
            name: (*name).to_owned(),
            address: address.parse().unwrap(),
        });
        *room.ports.interfaces.lock().unwrap() = Some(found.collect());
        let policy = json!({
            "engine": engine, "site_address": "10.20.0.5", "panel_addresses": ["10.20.0.1"],
        });
        let told = room.server_with(policy).addresses().unwrap().addresses;
        Vec::from_iter(told.iter().map(ToString::to_string))
    };
    let docker = shop();
    assert_eq!(key(docker.server().addresses()), "failed.addresses");
    let ours = format!("br-{}", "a".repeat(12));
    let found = [
        ("lo", "127.0.0.1"),
        ("lo", "::1"),
        ("eth1", "fd00::7"),
        ("eth1", "192.168.0.7"),
        ("eth1", "10.20.0.5"),
        ("eth0", "2001:db8::7"),
        ("eth0", "fe80::7"),
        ("eth0", "169.254.0.7"),
        ("vmbr0", "203.0.113.7"),
        ("vmbr0:1", "203.0.113.7"),
        ("br-lan", "192.168.1.7"),
        ("docker0", "172.17.0.1"),
        (ours.as_str(), "172.18.0.1"),
    ];
    let expected = [
        "203.0.113.7",
        "2001:db8::7",
        "192.168.0.7",
        "192.168.1.7",
        "fd00::7",
    ];
    assert_eq!(told(&docker, "docker", &found), expected);
    let behind_nat = [("lo", "127.0.0.1"), ("eth0", "192.168.0.7")];
    assert_eq!(told(&docker, "docker", &behind_nat), ["192.168.0.7"]);
    let named = json!({ "Options": { "com.docker.network.bridge.name": "shop0" } });
    let named = named.as_object().unwrap().clone();
    let mut world = docker.fake.world();
    world.network_details.insert("shop".to_owned(), named);
    drop(world);
    let found = [
        ("shop0", "172.18.0.1"),
        ("docker_gwbridge", "172.19.0.1"),
        ("eth0", "192.168.0.7"),
    ];
    assert_eq!(told(&docker, "docker", &found), ["192.168.0.7"]);

    let podman = shop_on_podman();
    let mut world = podman.fake.world();
    for (name, digit, details) in [
        ("shop", "a", json!({ "network_interface": "podman1" })),
        (
            "outside",
            "c",
            json!({ "driver": "macvlan", "network_interface": "eth0" }),
        ),
        (
            "machines",
            "d",
            json!({ "network_interface": "vmbr0", "options": { "mode": "unmanaged" } }),
        ),
    ] {
        world.networks.insert(name.to_owned(), digit.repeat(64));
        let details = details.as_object().unwrap().clone();
        world.network_details.insert(name.to_owned(), details);
    }
    drop(world);
    let found = [
        ("podman1", "10.89.0.1"),
        ("eth0", "203.0.113.7"),
        ("vmbr0", "203.0.113.8"),
    ];
    let expected = ["203.0.113.7", "203.0.113.8"];
    assert_eq!(told(&podman, "podman", &found), expected);
}

fn framed(stream: u8, record: &str) -> String {
    let length = u32::try_from(record.len()).unwrap().to_be_bytes();
    let head = [vec![stream, 0, 0, 0], length.to_vec()].concat();
    String::from_utf8(head).unwrap() + record
}

#[test]
fn the_rest_of_a_short_line_of_podman_comes_with_the_next_page() {
    let room = shop_on_podman();
    let own = own(&room);
    let server = room.server();
    let read = |after: &Value| {
        let page = server.logs(&asked(json!({ "id": own, "after": after })));
        let page = page.unwrap();
        assert!(!page.has_more && page.lines.iter().all(|line| !line.is_cut));
        let texts = page.lines.iter().map(|line| line.text.clone());
        (texts.collect::<Vec<_>>(), json!(page.after))
    };
    room.fake.world().log = [
        framed(1, "2026-12-25T18:25:05.1Z load"),
        framed(2, "2026-12-25T18:25:05.2Z error\n"),
    ]
    .concat();
    let (first, after) = read(&Value::Null);
    assert_eq!(first, ["error", "load"]);
    assert_eq!(read(&after), (Vec::new(), after.clone()));
    room.fake.world().log += &framed(1, "2026-12-25T18:25:05.3Z ed\n");
    let (second, after) = read(&after);
    assert_eq!(second, ["ed"]);
    assert_eq!(read(&after), (Vec::new(), after.clone()));
}

#[test]
fn the_unfinished_last_line_of_a_stopped_container_is_shown_once_and_unmarked() {
    let room = shop_on_podman();
    let own = own(&room);
    let server = room.server();
    let stop = json!({ "op": op(2), "id": own });
    assert_eq!(key(server.stop(&asked(stop))), "yes");
    room.fake.world().log = [
        framed(1, "2026-12-25T18:25:05Z bye"),
        framed(2, "2026-12-25T18:35:05Z late\n"),
    ]
    .concat();
    let first = server.logs(&asked(json!({ "id": own }))).unwrap();
    let texts: Vec<&str> = first.lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(texts, ["late", "bye"]);
    assert!(!first.has_more && first.lines.iter().all(|line| !line.is_cut));
    let next = server.logs(&asked(json!({ "id": own, "after": first.after })));
    let next = next.unwrap();
    assert!(next.lines.is_empty() && !next.has_more);
}

#[test]
fn the_rest_of_a_line_that_was_not_finished_comes_with_the_next_page() {
    const TIME: &str = "2026-12-25T18:25:05.116066785Z ";
    let (start, rest) = ("a".repeat(16 * 1024), "b".repeat(64));
    for (is_podman, tty, stream) in [
        (false, false, 1),
        (false, false, 2),
        (false, true, 1),
        (true, false, 1),
        (true, true, 1),
    ] {
        let room = match is_podman {
            true => shop_on_podman(),
            false => shop(),
        };
        let own = own(&room);
        let server = room.server();
        let write = |text: &str| {
            let record = format!("{TIME}{text}");
            room.fake.world().log += &match is_podman || !tty {
                true => framed(stream, &record),
                false => record,
            };
        };
        let read = |after: &Value| {
            let page = server.logs(&asked(json!({ "id": own, "after": after })));
            let page = page.unwrap();
            assert!(!page.has_more && page.lines.iter().all(|line| !line.is_cut));
            let texts = page.lines.iter().map(|line| line.text.clone());
            (texts.collect::<Vec<_>>(), json!(page.after))
        };
        let mut world = room.fake.world();
        world.containers.get_mut(own.as_str()).unwrap()["Config"]["Tty"] = json!(tty);
        drop(world);
        write(&start);
        let (first, after) = read(&Value::Null);
        assert_eq!(first.concat(), start);
        assert_eq!(read(&after), (Vec::new(), after.clone()));
        write(&format!("{rest}\n"));
        write("next\n");
        let (second, after) = read(&after);
        assert_eq!(second, [rest.as_str(), "next"]);
        assert_eq!(read(&after), (Vec::new(), after.clone()));
    }
}

#[test]
fn an_own_container_tells_who_sees_its_ports_and_a_violator_what_it_mounts() {
    let room = shop();
    let server = room.server_with(json!({
        "engine": "docker", "site_address": "10.20.0.5", "panel_addresses": ["10.20.0.1"],
    }));
    let own = server.create(&create(1)).unwrap().id.unwrap();
    let shown = server.get(&asked(json!({ "id": own }))).unwrap();
    let port = json!([{
        "address": "10.20.0.5", "server_port": 18080, "container_port": 80,
        "protocol": "tcp", "panel_only": true, "open": false,
    }]);
    assert_eq!(json!(shown.published), port);
    let runner = room.fake.world().put("runner", |inspect| {
        hold_the_socket(inspect);
        let places = json!([{ "HostIp": "", "HostPort": "9000" }]);
        inspect["HostConfig"]["PortBindings"] = json!({ "9000/tcp": places });
    });
    let shown = server.get(&asked(json!({ "id": runner }))).unwrap();
    assert_eq!((shown.view.ports.len(), shown.published.len()), (1, 0));
    assert_eq!(shown.mounts.len(), 1);
    assert_eq!(shown.mounts[0].source, "/run/docker.sock");
}

#[test]
fn a_restart_policy_is_told_and_only_podman_is_asked_whether_it_works_at_boot() {
    for (room, at_boot) in [
        (shop(), [None; 2]),
        (shop_on_podman(), [Some(false), Some(true)]),
    ] {
        let id = own(&room);
        let server = room.server();
        let told = || {
            let shown = server.get(&asked(json!({ "id": id }))).unwrap();
            (shown.restart_policy, shown.restarts_at_boot)
        };
        assert_eq!(told(), (None, None));
        let policy = json!({ "Name": "always", "MaximumRetryCount": 0 });
        let place = id.to_string();
        room.fake.world().containers.get_mut(&place).unwrap()["HostConfig"]["RestartPolicy"] =
            policy;
        for (is_restarting, expected) in [false, true].into_iter().zip(at_boot) {
            room.ports
                .is_restarting
                .store(is_restarting, Ordering::SeqCst);
            assert_eq!(told(), (Some("always".to_owned()), expected));
        }
        room.ports.is_restarting.store(false, Ordering::SeqCst);
        room.fake.world().containers.get_mut(&place).unwrap()["Config"]["Labels"]["PODMAN_SYSTEMD_UNIT"] =
            json!("web.service");
        assert_eq!(told(), (Some("always".to_owned()), None));
    }
}

#[test]
fn a_violator_does_not_start_over_a_volume_an_own_container_wrote_to() {
    let room = shop();
    let own = own(&room);
    let server = room.server();
    let remove = json!({ "op": op(2), "container": { "id": own } });
    assert_eq!(key(server.remove(&asked(remove))), "yes");
    let runner = {
        let mut world = room.fake.world();
        world.put("runner", hold_the_socket_and_the_volume)
    };
    let change = |number| json!({ "op": op(number), "id": runner });
    let start = server.start(&asked(change(3)));
    assert_eq!(key(start), "denied.reached_volume");
    set_running(
        room.fake.world().containers.get_mut(&runner).unwrap(),
        true,
        0,
    );
    let restart = server.restart(&asked(change(4)));
    assert_eq!(key(restart), "denied.reached_volume");
    assert_eq!(room.fake.world().running(), ["runner"]);
    assert_eq!(key(server.stop(&asked(change(5)))), "yes");
    assert!(room.fake.world().running().is_empty());
}

#[test]
fn a_folder_with_a_folder_of_a_violator_inside_is_refused() {
    let room = shop();
    for (path, mode) in [("a", 0o700), ("a/data", 0o755), ("a/data/x", 0o755)] {
        room.make(&format!("{STACKS}/{path}"), mode);
    }
    room.fake.world().put("runner", |inspect| {
        alone(inspect);
        let inside = format!("{STACKS}/a/data/x");
        let folder = json!({ "Type": "bind", "Source": inside, "Target": "/x" });
        inspect["Mounts"] = json!([mounted(&folder)]);
    });
    let mut spec = plain("magazine");
    let source = json!({ "stack": "a", "folder": "data" });
    spec["folders"] = json!([{ "source": source, "target": "/data" }]);
    let request = json!({ "op": op(1), "spec": spec });
    let refused = key(room.server().create(&asked(request)));
    assert_eq!(refused, "denied.neighbour_folder");
}

#[test]
fn a_settings_file_belongs_only_to_a_container_that_is_still_ours() {
    let room = shop();
    let own = own(&room);
    let server = room.server();
    let put = |number, owner: u64| {
        let request = json!({
            "op": op(number), "owner": { "container": owner }, "name": "a.conf", "content": "a",
        });
        key(server.file_put(&asked(request)))
    };
    assert_eq!(put(2, 1), "yes");
    assert_eq!(put(3, 9), "failed.not_found");
    {
        let mut world = room.fake.world();
        let inspect = world.containers.get_mut(own.as_str()).unwrap();
        inspect["HostConfig"]["Privileged"] = json!(true);
    }
    assert_eq!(put(4, 1), "denied.violator");
}

#[test]
fn a_settings_file_that_is_removed_leaves_no_content_behind() {
    let room = shop();
    own(&room);
    let server = room.server();
    let text = "listen on every address";
    let owner = json!({ "container": 1 });
    let put = json!({ "op": op(2), "owner": owner, "name": "a.conf", "content": text });
    assert_eq!(key(server.file_put(&asked(put))), "yes");
    assert!(room.kept().contains(text));
    let remove = |number, owner: u64| {
        let owner = json!({ "container": owner });
        let request = json!({ "op": op(number), "owner": owner, "name": "a.conf" });
        key(server.file_remove(&asked(request)))
    };
    assert_eq!(remove(3, 9), "failed.not_found");
    assert_eq!(remove(4, 1), "yes");
    assert!(!room.kept().contains(text));
}

#[test]
fn a_folder_of_a_stack_is_made_and_a_second_call_keeps_what_is_in_it() {
    let room = Room::new();
    room.make("/var/lib/docker", 0o700);
    room.fake.world().shares_ids = true;
    let server = room.server_with(json!({ "engine": "docker", "shared_ids": "accept" }));
    let make = |number| {
        let inside = json!({ "uid": geteuid().as_raw(), "gid": getegid().as_raw() });
        let request = json!({
            "op": op(number), "stack": "shop", "folder": "data", "inside": inside,
        });
        key(server.folder_create(&asked(request)))
    };
    let file = room.base().join("srv/containers/shop/data/file");
    assert_eq!(make(1), "yes");
    fs::write(&file, "kept").unwrap();
    assert_eq!(make(2), "yes");
    assert_eq!(fs::read_to_string(file).unwrap(), "kept");
}

#[test]
fn the_engine_restarts_only_when_no_violator_comes_up_beside_an_own_container() {
    let room = shop();
    own(&room);
    let server = room.server();
    let restart = |number| server.engine_restart(&asked(json!({ "op": op(number) })));
    assert_eq!(key(restart(2)), "yes");
    assert_eq!(key(restart(2)), "yes");
    assert_eq!(*room.ports.restarted.lock().unwrap(), [Kind::Docker]);
    let mut world = room.fake.world();
    world.put("runner", hold_the_socket_and_the_volume);
    drop(world);
    let refused = restart(3).unwrap_err();
    assert_eq!(refused.key(), "containers.denied.engine_restart");
    assert_eq!(refused.params()["container"], "runner");
    assert_eq!(room.ports.restarted.lock().unwrap().len(), 1);
}

#[test]
fn no_operation_but_the_restart_of_the_engine_wakes_a_stopped_one() {
    let room = shop();
    let own = own(&room);
    let server = room.server();
    let cut = || {
        room.fake.world().cut = Some(Cut {
            after: 0,
            performed: false,
            has_come: false,
        });
    };
    let has_come = || room.fake.world().cut.take().unwrap().has_come;
    room.ports.is_off.store(true, Ordering::SeqCst);
    cut();
    for (number, (name, call)) in CALLS.iter().enumerate() {
        let said = call(&server, number + 2, &own);
        assert_eq!(said, "failed.engine_stopped", "{name}");
    }
    assert_eq!(key(server.engine_info()), "failed.engine_stopped");
    assert!(!has_come());
    let restart = json!({ "op": op(20) });
    assert_eq!(key(server.engine_restart(&asked(restart))), "yes");
    assert_eq!(*room.ports.restarted.lock().unwrap(), [Kind::Docker]);
}

#[test]
fn nothing_else_changes_a_container_while_it_restarts() {
    let room = shop();
    let own = own(&room);
    let (say, heard) = channel();
    let (beside, id) = (room.server(), own.clone());
    let act = move || {
        let update = json!({ "op": op(2), "id": id, "digest": DIGESTS[1] });
        let remove = json!({ "op": op(3), "container": { "id": id } });
        let update = key(beside.update_start(&asked(update)));
        say.send([update, key(beside.remove(&asked(remove)))])
            .unwrap();
    };
    room.fake.world().on_call = Some(("/stop", Box::new(act)));
    let server = room.server();
    let restart = json!({ "op": op(4), "id": own });
    assert_eq!(key(server.restart(&asked(restart))), "yes");
    assert_eq!(heard.recv().unwrap(), ["failed.in_progress"; 2]);
    assert!(room.fake.world().is_running(own.as_str()));
    let remove = json!({ "op": op(5), "container": { "id": own } });
    assert_eq!(key(server.remove(&asked(remove))), "yes");
}

#[test]
fn a_stop_in_the_middle_of_a_restart_has_the_last_word() {
    let room = shop();
    let own = own(&room);
    let (say, heard) = channel();
    let beside = room.server();
    let stop = json!({ "op": op(2), "id": own });
    let act = move || say.send(key(beside.stop(&asked(stop)))).unwrap();
    room.fake.world().on_call = Some(("/stop", Box::new(act)));
    let server = room.server();
    let change = |number| json!({ "op": op(number), "id": own });
    assert_eq!(key(server.restart(&asked(change(3)))), "failed.interrupted");
    assert_eq!(heard.recv().unwrap(), "yes");
    assert!(room.fake.world().running().is_empty());
    assert_eq!(key(server.start(&asked(change(4)))), "yes");
}

#[test]
fn a_restart_starts_the_container_once_the_engine_answers_again() {
    let room = shop();
    let own = own(&room);
    let fake = room.fake.clone();
    let act = move || {
        fake.world().cut = Some(Cut {
            after: 1,
            performed: false,
            has_come: false,
        });
        thread::spawn(move || {
            while fake.world().cut.take_if(|cut| cut.has_come).is_none() {
                thread::sleep(Duration::from_millis(10));
            }
        });
    };
    room.fake.world().on_call = Some(("/stop", Box::new(act)));
    let restart = json!({ "op": op(2), "id": own });
    assert_eq!(key(room.server().restart(&asked(restart))), "yes");
    assert!(room.fake.world().cut.is_none());
    assert!(room.fake.world().is_running(own.as_str()));
}

#[test]
fn a_stop_does_not_wait_for_the_restart_of_another_container() {
    let room = shop();
    let own = own(&room);
    let other = id(&room.fake.world().put("other", |inspect| {
        alone(inspect);
        set_running(inspect, true, 0);
    }));
    let (say, heard) = channel();
    let beside = room.server();
    let stop = json!({ "op": op(2), "id": other });
    let act = move || say.send(key(beside.stop(&asked(stop)))).unwrap();
    room.fake.world().on_call = Some(("/stop", Box::new(act)));
    let restart = json!({ "op": op(3), "id": own });
    assert_eq!(key(room.server().restart(&asked(restart))), "yes");
    assert_eq!(heard.recv().unwrap(), "yes");
    assert_eq!(room.fake.world().running().len(), 1);
}

#[test]
fn a_size_of_a_terminal_and_a_number_of_an_image_are_checked() {
    let room = shop();
    let own = own(&room);
    let server = room.server();
    for (columns, rows) in [(0, 24), (80, 501)] {
        let size = json!({ "columns": columns, "rows": rows });
        let request = json!({ "id": own, "shell": "sh", "size": size });
        let refused = key(server.terminal(&asked(request)));
        assert_eq!(refused, "failed.terminal_size");
    }
    let request = json!({ "op": op(2), "id": "../volumes/content" });
    let refused = key(server.image_remove(&asked(request)));
    assert_eq!(refused, "failed.image_id");
}

#[test]
fn a_name_that_is_taken_is_never_cleared_for_a_new_container() {
    let room = shop();
    let own = own(&room);
    let server = room.server();
    let taken = |number: usize| {
        let name = format!("magazine-{}", op(number).as_str().to_ascii_lowercase());
        room.fake.world().put(&name, hold_the_socket)
    };
    let kept = [taken(2), taken(3), taken(4)];
    assert_eq!(key(server.create(&create(2))), "failed.exists");
    let update = json!({ "op": op(3), "id": own, "digest": DIGESTS[1] });
    assert_eq!(key(server.update_start(&asked(update))), "failed.exists");
    let foreign = room.fake.world().put("blog", alone);
    let adopt = json!({ "op": op(4), "id": foreign, "spec": plain("magazine") });
    assert_eq!(key(server.adopt(&asked(adopt))), "failed.exists");
    let world = room.fake.world();
    assert!(kept.iter().all(|id| world.containers.contains_key(id)));
}

#[test]
fn a_lost_folder_of_a_foreign_container_does_not_stop_another_one() {
    let room = shop();
    room.fake.world().put("lost", |inspect| {
        alone(inspect);
        let gone = json!({ "Type": "bind", "Source": "/opt/gone/data", "Target": "/data" });
        inspect["Mounts"] = json!([mounted(&gone)]);
    });
    own(&room);
}

#[test]
fn a_network_that_was_made_anew_is_a_reason_of_its_own() {
    let room = shop();
    let own = own(&room);
    let server = room.server();
    let stop = json!({ "op": op(2), "id": own });
    assert_eq!(key(server.stop(&asked(stop))), "yes");
    let mut world = room.fake.world();
    world.networks.insert("shop".to_owned(), "d".repeat(64));
    drop(world);
    let start = json!({ "op": op(3), "id": own });
    let refused = server.start(&asked(start)).unwrap_err();
    assert_eq!(refused.key(), "containers.failed.network_gone");
    assert_eq!(refused.params()["network"], "shop");
}

#[test]
fn an_image_is_pulled_only_when_the_engine_names_its_insecure_registries() {
    let room = shop();
    room.listens_as("dockerd", 7);
    let server = room.server_with(json!({ "engine": "docker", "min_free": "1MiB" }));
    let pull = |number| {
        let credentials = json!({ "username": "shop", "password": SECRET });
        let reference = format!("{REPOSITORY}:6");
        let request = json!({
            "op": op(number), "reference": reference, "credentials": credentials,
        });
        let request: ImagePull = asked(request);
        server.image_pull(&request, &mut |_| ControlFlow::Continue(()))
    };
    let known = |insecure: serde_json::Value| {
        json!({
            "IndexConfigs": { "docker.io": { "Secure": true } },
            "InsecureRegistryCIDRs": insecure, "Mirrors": [],
        })
    };
    assert_eq!(key(pull(1)), "failed.registries_unknown");
    room.fake.world().registries = Some(known(json!(["192.0.2.0/24"])));
    let refused = pull(2).unwrap_err();
    let refusal = refused.refusals()[0].key;
    assert_eq!(refusal, "containers.refusal.registry_without_tls");
    assert!(room.fake.calls().is_empty());

    room.fake.world().registries = Some(known(json!(["127.0.0.0/8"])));
    let message = format!("no access with {SECRET}");
    room.fake.world().pull = vec![json!({ "error": message })];
    let refused = pull(3).unwrap_err();
    assert!(!format!("{refused:?}").contains(SECRET), "{refused:?}");
    room.fake.world().pull = vec![json!({ "status": "Download complete" })];
    let done = pull(4).unwrap();
    assert!(DIGESTS.contains(&done.image.unwrap().as_str()));
    assert!(!room.kept().contains(SECRET));
}

#[test]
fn the_lock_is_held_until_the_engine_has_started_the_container() {
    let room = shop();
    let own = own(&room);
    let server = room.server();
    let stop = json!({ "op": op(2), "id": own });
    assert_eq!(key(server.stop(&asked(stop))), "yes");
    let (say, heard) = channel();
    let state = room.state();
    let act = move || {
        let store = Store::open(&state, geteuid().as_raw()).unwrap();
        let is_busy = matches!(store.lock(Instant::now()), Err(Error::Busy));
        say.send(is_busy).unwrap();
    };
    room.fake.world().on_call = Some(("/start", Box::new(act)));
    let start = json!({ "op": op(3), "id": own });
    assert_eq!(key(server.start(&asked(start))), "yes");
    assert!(heard.recv().unwrap());
}

#[test]
fn a_new_process_closes_what_was_cut_off_and_forgets_the_folders_that_are_gone() {
    let room = shop();
    let own = own(&room);
    let server = room.server();
    let update = json!({ "op": op(2), "id": own, "digest": DIGESTS[1] });
    let begun = server.update_start(&asked(update)).unwrap();
    assert!(matches!(begun, Progress::Going { .. }), "{begun:?}");
    let store = Store::open(&room.state(), geteuid().as_raw()).unwrap();
    let now = SystemTime::now();
    room.make(&format!("{STACKS}/shop"), 0o700);
    room.make(&format!("{STACKS}/shop/kept"), 0o750);
    let folder = |name: &str| HostPath::parse(&format!("{STACKS}/shop/{name}")).unwrap();
    {
        let lock = store.lock(Instant::now()).unwrap();
        let (kind, args) = (Name::new("remove").unwrap(), store.mark(b"args").unwrap());
        store
            .operations()
            .begin(&lock, &op(3), &kind, &args, now)
            .unwrap();
        let mut uses = Uses::default();
        uses.folders.extend([folder("kept"), folder("gone")]);
        store.touched().add(&lock, &uses).unwrap();
    }
    let server = room.server();
    server.recover(now).unwrap();
    let Some(Outcome::Failed(failure)) = server.op_state(&op(3)).unwrap().outcome else {
        panic!("the operation is left open");
    };
    assert_eq!(failure.key(), "containers.failed.interrupted");
    assert_eq!(server.op_state(&op(2)).unwrap().outcome, None);
    assert_eq!(server.unfinished_changes().unwrap(), [op(2)]);
    let touched = store.touched().get().unwrap();
    assert!(touched.folders.contains(&folder("kept")));
    assert!(!touched.folders.contains(&folder("gone")));
    assert!(touched.volumes.contains("content"));
    fs::remove_dir(room.base().join("srv/containers/shop/kept")).unwrap();
    server.recover(now).unwrap();
    assert!(store.touched().get().unwrap().folders.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn a_shell_the_image_does_not_have_is_told_from_one_that_did_not_start_in_time() {
    let room = shop();
    let own = own(&room);
    let size = json!({ "columns": 80, "rows": 24 });
    let request = json!({ "id": own, "shell": "bash", "size": size });
    for (is_running, code, pid, refused) in [
        (false, json!(127), 0, "failed.no_shell"),
        (true, Value::Null, std::process::id(), "failed.shell_late"),
        (true, Value::Null, 0, "failed.shell_late"),
    ] {
        room.fake.world().shell = Some(json!({
            "Running": is_running, "ExitCode": code, "ContainerID": own, "Pid": pid,
        }));
        let said = key(room.server().terminal(&asked(request.clone())));
        assert_eq!(said, refused, "{pid}");
    }
}
