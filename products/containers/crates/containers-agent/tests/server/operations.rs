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
    Room, SECRET, STACKS, alone, asked, create, hold_the_socket, id, key, op, own, plain, shop,
};

type Call = fn(&Server, usize, &ContainerId) -> String;

const CALLS: [(&str, Call); 11] = [
    ("get", |server, _, id| {
        key(server.get(&asked(json!({ "id": id }))))
    }),
    ("env.read", |server, _, id| {
        key(server.env_read(&asked(json!({ "id": id }))))
    }),
    ("samples", |server, _, id| {
        key(server.samples(&asked(json!({ "ids": [id] }))))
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
            ("update.revert", "failed.no_previous"),
            ("adopt", "denied.already_keel"),
        ]
    );
    assert_eq!(
        refused(&row(running(|_| {}))),
        [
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
    let runner = room.fake.world().put("runner", |inspect| {
        hold_the_socket(inspect);
        let shared = json!({ "Type": "volume", "Source": "content", "Target": "/x" });
        let mounts = inspect["Mounts"].as_array_mut().unwrap();
        mounts.push(mounted(&shared));
    });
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
    room.fake.world().on_start = Some(Box::new(move || {
        let store = Store::open(&state, geteuid().as_raw()).unwrap();
        let is_busy = matches!(store.lock(Instant::now()), Err(Error::Busy));
        say.send(is_busy).unwrap();
    }));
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
