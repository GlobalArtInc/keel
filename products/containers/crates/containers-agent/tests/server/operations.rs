use std::fs;
use std::ops::ControlFlow;
use std::sync::mpsc::channel;
use std::time::{Instant, SystemTime};

use keel_containers_agent::{Error, ImagePull, Outcome, Progress, Server, Store};
use keel_containers_rules::names::{ContainerId, Name};
use keel_containers_rules::taint::{HostPath, Uses};
use nix::unistd::geteuid;
use serde_json::json;

use super::fake::{DIGESTS, REPOSITORY, mounted, set_running};
use super::{
    Room, SECRET, STACKS, alone, asked, create, hold_the_socket, hold_the_socket_and_the_volume,
    id, key, op, own, plain, shop,
};

type Call = fn(&Server, usize, &ContainerId) -> String;

const CALLS: [(&str, Call); 13] = [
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
            ("adopt", "denied.violator"),
        ]
    );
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
