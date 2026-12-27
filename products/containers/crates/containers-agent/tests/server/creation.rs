use std::fs;
use std::time::SystemTime;

use keel_containers_agent::{Create, Store};
use keel_containers_rules::kind::Kind;
use keel_containers_rules::names::Digest;
use serde_json::{Value, json};

use super::change::stands_at;
use super::fake::Cut;
use super::{
    Room, SECRET, asked, create, hold_the_socket_and_the_volume, key, listens, op, plain, shop,
    shop_on_podman, spec,
};

const NEW: &str = "magazine-01jfz3qk5v8n2m4r6t7w9xy001";

fn create_with_a_file() -> Create {
    let mut spec = spec();
    spec["secrets"] = json!([{ "name": "key.pem", "target": "/etc/magazine/key.pem" }]);
    let files = json!([{ "name": "key.pem", "content": "a key", "secret": true }]);
    asked(json!({
        "op": op(1), "stack": "shop", "spec": spec, "files": files, "start": true,
    }))
}

fn owners_of_files(room: &Room) -> usize {
    fs::read_dir(room.state().join("files")).unwrap().count()
}

#[test]
fn a_container_is_made_and_started_and_the_same_call_gives_the_same_answer() {
    let room = shop();
    let server = room.server();
    let done = server.create(&create(1)).unwrap();
    let made = done.id.clone().unwrap();
    assert!(room.fake.world().is_running(made.as_str()));
    assert_eq!(room.ports.guarded.lock().unwrap().len(), 1);
    room.fake.calls();
    assert_eq!(server.create(&create(1)).unwrap(), done);
    assert!(room.fake.calls().is_empty());
    let other = asked(json!({ "op": op(1), "id": made }));
    assert_eq!(key(server.start(&other)), "failed.other_arguments");
    let listed = server.list().unwrap();
    assert_eq!((listed.containers.len(), listed.missing.len()), (1, 0));
}

#[test]
fn the_state_and_the_answers_name_a_secret_and_never_hold_it() {
    let room = shop();
    let server = room.server();
    let made = server.create(&create(1)).unwrap().id.unwrap();
    let kept = room.kept();
    let hash = Digest::of(SECRET.as_bytes());
    assert!(!kept.contains(SECRET) && !kept.contains(hash.hex()));
    let record = fs::read(room.state().join("containers/1.json")).unwrap();
    let record: Value = serde_json::from_slice(&record).unwrap();
    let described = &record["content"]["current"]["bound"]["record"]["described"];
    assert_eq!(
        described["/Config/Env"],
        json!(["NODE_ENV=production", "PASSWORD"])
    );
    let one = asked(json!({ "id": made }));
    let shown = serde_json::to_string(&server.get(&one).unwrap()).unwrap();
    assert!(shown.contains("PASSWORD") && !shown.contains(SECRET));
    let values = server.env_read(&one).unwrap();
    assert!(values.iter().any(|one| one.secret && one.value == SECRET));
    assert!(!format!("{values:?}").contains(SECRET));
}

#[test]
fn a_lost_answer_makes_neither_a_second_container_nor_a_lost_one() {
    for lost in ["volumes/create", "containers/create", "start"] {
        let room = shop();
        room.fake.world().image_volumes = vec!["/cache"];
        room.fake.world().lost = Some(lost);
        let server = room.server();
        let mut answer = server.create(&create(1));
        if answer.is_err() {
            answer = server.create(&create(1));
        }
        let made = answer.unwrap().id.unwrap();
        let volumes = server.volume_list().unwrap();
        let ours = volumes.iter().filter(|volume| volume.is_ours);
        assert_eq!((volumes.len(), ours.count()), (2, 1), "{lost}");
        let world = room.fake.world();
        assert_eq!(world.containers.len(), 1, "{lost}");
        assert!(world.is_running(made.as_str()), "{lost}");
    }
}

#[test]
fn a_creation_cut_at_any_call_of_the_engine_goes_on_or_is_cleaned_up() {
    for performed in [false, true] {
        for after in 0.. {
            assert!(after < 200, "the creation never ends");
            let cut_off = || {
                let room = shop();
                room.fake.world().cut = Some(Cut {
                    after,
                    performed,
                    has_come: false,
                });
                let answer = room.server().create(&create_with_a_file());
                let cut = room.fake.world().cut.take().unwrap();
                (room, answer, cut.has_come)
            };
            let (room, answer, has_come) = cut_off();
            if !has_come {
                answer.unwrap();
                break;
            }
            let place = format!("cut after {after}, performed: {performed}");
            let made = room.server().create(&create_with_a_file());
            let made = made.unwrap().id.unwrap();
            assert_eq!(owners_of_files(&room), 1, "{place}");
            {
                let world = room.fake.world();
                assert_eq!(world.containers.len(), 1, "{place}");
                assert_eq!(world.volumes.len(), 1, "{place}");
                assert!(world.is_running(made.as_str()), "{place}");
            }
            let listed = room.server().list().unwrap();
            assert_eq!(listed.containers.len(), 1, "{place}");
            assert_eq!(listed.missing.len(), 0, "{place}");
            assert!(listed.containers[0].record.is_some(), "{place}");

            let (room, answer, _) = cut_off();
            let server = room.server();
            server.recover(SystemTime::now()).unwrap();
            server.settle().unwrap();
            let listed = server.list().unwrap();
            assert_eq!(listed.missing.len(), 0, "{place}");
            assert!(
                listed.containers.iter().all(|one| one.record.is_some()),
                "{place}"
            );
            assert_eq!(owners_of_files(&room), listed.containers.len(), "{place}");
            if answer.is_err() {
                let again = key(server.create(&create_with_a_file()));
                assert!(["yes", "failed.interrupted"].contains(&&*again), "{place}");
            }
        }
    }
}

#[test]
fn a_container_is_not_made_on_the_port_of_a_listener_even_when_it_is_not_started() {
    let room = shop();
    let server = room.server();
    let request = |number| Create {
        start: false,
        ..create(number)
    };
    let mine = vec![listens("127.0.0.1", 18080)];
    *room.ports.busy.lock().unwrap() = mine.clone();
    assert_eq!(key(server.create(&request(1))), "failed.refused");
    assert!(room.fake.world().containers.is_empty());
    room.ports.busy.lock().unwrap().clear();
    assert_eq!(key(server.create(&create(2))), "yes");
    *room.ports.busy.lock().unwrap() = mine;
    assert_eq!(key(server.create(&request(3))), "yes");
}

#[test]
fn a_container_is_not_made_on_an_address_the_server_does_not_have() {
    let room = shop();
    let server = room.server();
    let request = |number| -> Create {
        let mut spec = spec();
        spec["ports"][0]["address"] = json!("192.0.2.10");
        asked(json!({ "op": op(number), "stack": "shop", "spec": spec, "start": true }))
    };
    assert_eq!(key(server.create(&request(1))), "failed.addresses");
    stands_at(&room, &["192.0.2.11"]);
    let refused = server.create(&request(2)).unwrap_err();
    assert_eq!(refused.key(), "containers.failed.address_gone");
    assert_eq!(refused.params()["address"], "192.0.2.10");
    assert!(room.fake.world().containers.is_empty());
    assert!(server.list().unwrap().missing.is_empty());
    stands_at(&room, &["192.0.2.10"]);
    assert_eq!(key(server.create(&request(3))), "yes");
}

#[test]
fn a_container_that_is_not_as_described_never_starts() {
    let room = shop();
    let server = room.server();
    for (number, place, value, refused) in [
        (1, "/HostConfig/Privileged", json!(true), "not_as_described"),
        (2, "/Config/Env", json!(["PASSWORD=x"]), "not_as_described"),
        (3, "/State/Running", json!(true), "started_elsewhere"),
    ] {
        room.fake.world().spoil = Some((place, value));
        room.fake.calls();
        let answer = key(server.create(&create(number)));
        assert_eq!(answer, format!("failed.{refused}"), "{place}");
        let calls = room.fake.calls();
        assert!(
            calls.iter().all(|call| !call.ends_with("/start")),
            "{calls:?}"
        );
        assert!(room.fake.world().containers.is_empty());
        assert!(server.list().unwrap().missing.is_empty());
    }
}

#[test]
fn a_refused_container_the_engine_keeps_stays_in_the_state_until_it_is_gone() {
    let room = shop();
    let server = room.server();
    {
        let mut world = room.fake.world();
        world.spoil = Some(("/HostConfig/Privileged", json!(true)));
        world.refusing = Some(("remove", NEW.to_owned()));
    }
    let refused = key(server.create(&create(1)));
    assert_eq!(refused, "failed.not_as_described");
    let calls = room.fake.calls();
    assert!(
        calls.iter().all(|call| !call.ends_with("/stop")),
        "{calls:?}"
    );
    server.settle().unwrap();
    assert_eq!(room.fake.world().names(), [NEW]);
    room.fake.world().refusing = None;
    server.settle().unwrap();
    assert!(room.fake.world().containers.is_empty());
    assert!(server.list().unwrap().missing.is_empty());
}

#[test]
fn a_remove_ends_the_cleanup_a_refused_creation_left() {
    let room = shop();
    let server = room.server();
    {
        let mut world = room.fake.world();
        world.spoil = Some(("/HostConfig/Privileged", json!(true)));
        world.refusing = Some(("remove", NEW.to_owned()));
    }
    let refused = key(server.create(&create(1)));
    assert_eq!(refused, "failed.not_as_described");
    let remove = |number| {
        let request = json!({ "op": op(number), "container": { "number": 1 } });
        key(server.remove(&asked(request)))
    };
    assert_eq!(remove(2), "failed.engine_refused");
    room.fake.world().refusing = None;
    assert_eq!(remove(3), "yes");
    assert!(room.fake.world().containers.is_empty());
    assert!(server.list().unwrap().missing.is_empty());
}

#[test]
fn what_a_cut_creation_left_does_not_refuse_the_next_try() {
    let room = (0..).find_map(|after| {
        let room = shop();
        room.fake.world().cut = Some(Cut {
            after,
            performed: false,
            has_come: false,
        });
        assert_ne!(key(room.server().create(&create(1))), "yes");
        let calls = room.fake.calls();
        let last = calls.last().map(String::as_str);
        (last == Some("POST containers/create")).then_some(room)
    });
    let room = room.unwrap();
    {
        let mut world = room.fake.world();
        world.cut = None;
        world.put(NEW, hold_the_socket_and_the_volume);
    }
    assert_eq!(key(room.server().create(&create(1))), "yes");
    assert_eq!(room.fake.world().running(), [NEW]);
}

#[test]
fn a_nameless_volume_of_an_image_gets_a_name_of_its_own() {
    let room = shop();
    room.fake.world().image_volumes = vec!["/var/lib/content", "/cache"];
    let server = room.server();
    server.create(&create(1)).unwrap();
    server.create(&create(2)).unwrap();
    let volumes = server.volume_list().unwrap();
    let ours: Vec<_> = volumes.iter().filter(|volume| volume.is_ours).collect();
    assert_eq!((volumes.len(), ours.len()), (3, 2));
    assert!(ours.iter().all(|volume| volume.used_by.len() == 1));
}

#[test]
fn what_is_taken_or_missing_refuses_a_creation_and_leaves_nothing() {
    let room = shop();
    let server = room.server();
    let field = |number, refused: &str| {
        let answer = server.create(&create(number)).unwrap_err();
        assert_eq!(answer.refusals()[0].key, refused);
    };
    let taken = listens("127.0.0.1", 18080);
    room.ports.busy.lock().unwrap().push(taken);
    field(1, "containers.refusal.port_taken");
    room.ports.busy.lock().unwrap().clear();
    room.fake.world().networks.remove("shop");
    field(2, "containers.refusal.network_missing");
    room.fake.world().volumes.clear();
    assert_eq!(key(server.create(&create(3))), "failed.no_volume");
    assert!(room.fake.world().containers.is_empty());
    assert!(server.list().unwrap().missing.is_empty());
}

#[test]
fn user_numbers_of_an_account_refuse_every_creation_on_podman() {
    let room = shop();
    room.fake.world().is_podman = true;
    let from = 700_000_000;
    let range = json!({ "from": from, "to": from + 10 * 65_536 - 1 });
    let server = room.server_with(json!({ "engine": "podman", "id_range": range }));
    let accounts = format!(
        "root:x:0:0::/:/bin/sh\nmag:x:{0}:{0}::/:/bin/sh\n",
        from + 5
    );
    fs::write(room.base().join("etc/passwd"), accounts).unwrap();
    let request: Create = asked(json!({ "op": op(1), "spec": plain("magazine") }));
    assert_eq!(key(server.create(&request)), "failed.user_numbers");
    let calls = room.fake.calls();
    assert!(calls.is_empty(), "{calls:?}");
    let store = Store::open(&room.state(), nix::unistd::geteuid().as_raw()).unwrap();
    assert!(store.containers().list().unwrap().is_empty());
}

#[test]
fn a_container_of_podman_is_checked_prepared_started_and_stopped() {
    let room = shop_on_podman();
    let server = room.server();
    let made = server.create(&create_with_a_file()).unwrap().id.unwrap();
    let calls = room.fake.calls();
    let calls: Vec<&str> = calls
        .iter()
        .filter_map(|call| call.rsplit('/').next())
        .collect();
    assert_eq!(calls, ["create", "init", "start"]);
    let listed = server.list().unwrap().containers;
    assert_eq!((listed[0].kind, listed[0].running), (Kind::Own, true));
    let change = |number| json!({ "op": op(number), "id": made });
    assert_eq!(key(server.stop(&asked(change(2)))), "yes");
    assert!(room.fake.world().running().is_empty());
    assert_eq!(key(server.start(&asked(change(3)))), "yes");
    assert_eq!(room.fake.world().running(), [NEW]);
}

#[test]
fn podman_takes_the_ports_when_it_prepares_a_container() {
    let prepared_on_a_busy_port = |start: bool, is_foreign: bool| {
        let room = shop_on_podman();
        let busy = room.ports.busy.clone();
        let listen = move || {
            let taken = listens("127.0.0.1", 18080);
            busy.lock().unwrap().push(taken);
        };
        {
            let mut world = room.fake.world();
            world.on_call = Some(("/init", Box::new(listen)));
            world.refusing = is_foreign.then(|| ("init", NEW.to_owned()));
        }
        let answer = room.server().create(&Create { start, ..create(1) });
        (room, answer)
    };
    let (room, answer) = prepared_on_a_busy_port(true, false);
    answer.unwrap();
    assert_eq!(room.fake.world().running(), [NEW]);

    let (room, answer) = prepared_on_a_busy_port(false, false);
    let start = json!({ "op": op(2), "id": answer.unwrap().id });
    room.server().start(&asked(start)).unwrap();
    assert_eq!(room.fake.world().running(), [NEW]);

    let (room, answer) = prepared_on_a_busy_port(true, true);
    let refused = answer.unwrap_err();
    assert_eq!(refused.key(), "containers.failed.port_taken");
    assert_eq!(refused.params()["port"], "18080");
    assert!(room.fake.world().containers.is_empty());
    assert!(room.server().list().unwrap().missing.is_empty());
}

#[test]
fn an_annotation_nobody_asked_for_is_refused_before_podman_prepares_the_container() {
    let room = shop_on_podman();
    let annotations = json!({ "run.oci.handler": "wasm" });
    room.fake.world().spoil = Some(("/Config/Annotations", annotations));
    let refused = room.server().create(&create(1)).unwrap_err();
    assert_eq!(refused.key(), "containers.failed.not_as_described");
    assert_eq!(refused.params()["why"], "containers.violation.annotation");
    let calls = room.fake.calls();
    assert!(
        calls.iter().all(|call| !call.ends_with("/init")),
        "{calls:?}"
    );
    assert!(room.fake.world().containers.is_empty());
}

#[test]
fn numbers_shared_with_the_server_need_the_word_of_the_policy() {
    let room = Room::new();
    room.make("/var/lib/docker", 0o700);
    room.fake.world().shares_ids = true;
    for (number, policy, said) in [(1, "refuse", "denied.shared_ids"), (2, "accept", "yes")] {
        let server = room.server_with(json!({ "engine": "docker", "shared_ids": policy }));
        let request = json!({ "op": op(number), "spec": plain("magazine"), "start": true });
        assert_eq!(key(server.create(&asked(request))), said);
        assert_eq!(room.fake.world().running().len(), number - 1);
    }
}

#[test]
fn a_container_of_podman_that_somebody_started_is_removed() {
    let room = shop_on_podman();
    room.fake.world().started_early = true;
    let request: Create = asked(json!({ "op": op(1), "spec": plain("magazine"), "start": true }));
    let refused = key(room.server().create(&request));
    assert_eq!(refused, "failed.started_elsewhere");
    let calls = room.fake.calls();
    assert!(
        calls.iter().any(|call| call.ends_with("/init")),
        "{calls:?}"
    );
    assert!(
        calls.iter().all(|call| !call.ends_with("/start")),
        "{calls:?}"
    );
    assert!(room.fake.world().containers.is_empty());
}

#[test]
fn an_unknown_field_is_refused_at_every_level_of_a_request() {
    fn objects(value: &Value, at: &str, found: &mut Vec<String>) {
        match value {
            Value::Object(fields) => {
                found.push(at.to_owned());
                for (name, inner) in fields {
                    objects(inner, &format!("{at}/{name}"), found);
                }
            }
            Value::Array(items) => {
                for (place, inner) in items.iter().enumerate() {
                    objects(inner, &format!("{at}/{place}"), found);
                }
            }
            _ => {}
        }
    }
    let mut spec = spec();
    let file = json!([{ "name": "Caddyfile", "target": "/etc/caddy/Caddyfile" }]);
    let folder = json!({ "stack": "shop", "folder": "pictures" });
    for (field, value) in [
        ("files", file.clone()),
        ("secrets", file),
        (
            "folders",
            json!([{ "source": folder, "target": "/pictures" }]),
        ),
        ("tmpfs", json!([{ "target": "/tmp" }])),
        ("health", json!({ "test": ["CMD", "true"] })),
        (
            "ulimits",
            json!([{ "name": "nofile", "soft": 1, "hard": 1 }]),
        ),
        ("labels", json!([{ "name": "a", "value": "b" }])),
    ] {
        spec[field] = value;
    }
    let files = json!([{ "name": "Caddyfile", "content": "a" }]);
    let whole = json!({ "op": op(1), "spec": spec, "files": files });
    let read = |request: Value| serde_json::from_value::<Create>(request);
    read(whole.clone()).unwrap();
    let mut places = Vec::new();
    objects(&whole, "", &mut places);
    assert_eq!(places.len(), 17);
    for place in places {
        let mut spoiled = whole.clone();
        spoiled.pointer_mut(&place).unwrap()["extra"] = json!(1);
        assert!(read(spoiled).is_err(), "{place}");
    }
}
