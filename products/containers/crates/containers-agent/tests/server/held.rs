use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

use keel_containers_agent::{Create, Paths, reasons_to_hold};
use keel_containers_engine::Kind;
use keel_containers_rules::policy::EngineChoice;
use nix::unistd::geteuid;
use serde_json::json;

use super::{Room, asked, key, op, own, plain, shop};

const PATIENCE: Duration = Duration::from_secs(60);
const NOTHING: [&str; 0] = [];
const OWN: &str = "containers of Keel: 1 (magazine)";
const DATA: &str = "volumes of Keel: 1 (data)";
const DOCKER_IS_OFF: &str = "docker.service is not active, so what docker keeps for Keel is not known; systemctl start docker.service";

fn paths(room: &Room, docker: &str) -> Paths {
    Paths {
        state: room.state(),
        base: room.base(),
        docker: room.top().join(docker),
        podman: room.top().join("no-podman.sock"),
        owner: geteuid().as_raw(),
    }
}

fn held(room: &Room, engine: Option<EngineChoice>) -> Vec<String> {
    reasons_to_hold(&paths(room, "engine.sock"), engine, |_| Ok(true), PATIENCE)
}

fn held_while_off(room: &Room, engine: Option<EngineChoice>) -> Vec<String> {
    reasons_to_hold(&paths(room, "engine.sock"), engine, |_| Ok(false), PATIENCE)
}

fn make_data(room: &Room) {
    let request = asked(json!({ "op": op(1), "name": "data" }));
    assert_eq!(key(room.server().volume_create(&request)), "yes");
}

#[test]
fn a_server_without_a_trace_of_keel_is_not_held_and_stays_as_it_was() {
    let room = shop();
    for engine in [Some(EngineChoice::Auto), None] {
        assert_eq!(held(&room, engine), NOTHING);
    }
    assert!(!room.state().exists());
}

#[test]
fn without_a_section_and_a_state_no_engine_is_asked() {
    let room = shop();
    let in_the_slice = |inspect: &mut serde_json::Value| {
        inspect["HostConfig"]["CgroupParent"] = json!("keel-containers.slice");
    };
    room.fake.world().put("adrift", in_the_slice);
    let is_on = |_: Kind| -> Result<bool, String> { Err("systemd was asked".to_owned()) };
    let paths = paths(&room, "engine.sock");
    assert_eq!(reasons_to_hold(&paths, None, is_on, PATIENCE), NOTHING);
    assert_eq!(room.fake.world().reads, NOTHING);
}

#[test]
fn records_hold_without_an_engine_and_the_names_after_the_fifth_are_counted() {
    let room = Room::new();
    let server = room.server();
    for (number, name) in ["g", "f", "e", "d", "c", "b", "a"].into_iter().enumerate() {
        let request = json!({ "op": op(number), "spec": plain(name), "start": true });
        let request: Create = asked(request);
        assert_eq!(key(server.create(&request)), "yes", "{name}");
    }
    let paths = paths(&room, "no-docker.sock");
    for engine in [Some(EngineChoice::Docker), None] {
        assert_eq!(
            reasons_to_hold(&paths, engine, |_| Ok(true), PATIENCE),
            ["containers of Keel: 7 (a, b, c, d, e and 2 more)"]
        );
    }
}

#[test]
fn a_container_in_the_slice_holds_once_and_a_foreign_one_does_not() {
    let room = shop();
    own(&room);
    let mut world = room.fake.world();
    world.put("foreign", |_| {});
    world.put("adrift", |inspect| {
        inspect["HostConfig"]["CgroupParent"] = json!("keel-containers.slice");
    });
    drop(world);
    assert_eq!(
        held(&room, Some(EngineChoice::Docker)),
        ["containers of Keel: 2 (adrift, magazine)"]
    );
}

#[test]
fn a_volume_keel_made_holds_until_every_engine_says_it_is_gone() {
    let room = shop();
    make_data(&room);
    assert_eq!(held(&room, None), [DATA]);
    room.fake.world().volumes.remove("data");
    assert_eq!(held_while_off(&room, None), [DATA, DOCKER_IS_OFF]);
    assert_eq!(held(&room, None), NOTHING);
    room.fake.world().put_volume("data");
    assert_eq!(held(&room, None), NOTHING);
}

#[test]
fn a_volume_removed_through_keel_holds_no_more_though_no_engine_answers() {
    let room = shop();
    make_data(&room);
    let request = asked(json!({ "op": op(2), "name": "data" }));
    assert_eq!(key(room.server().volume_remove(&request)), "yes");
    assert_eq!(held_while_off(&room, None), NOTHING);
}

#[test]
fn podman_is_asked_beside_docker_only_when_keel_has_set_it_up() {
    let room = shop();
    make_data(&room);
    room.fake.world().volumes.remove("data");
    room.make("/usr/bin", 0o755);
    fs::write(room.base().join("usr/bin/podman"), "").unwrap();
    let paths = paths(&room, "engine.sock");
    let held = || {
        let is_on = |kind: Kind| Ok(kind == Kind::Docker);
        reasons_to_hold(&paths, Some(EngineChoice::Docker), is_on, PATIENCE)
    };
    assert_eq!(held(), NOTHING);
    room.make("/etc/systemd/system", 0o755);
    let unit = "etc/systemd/system/keel-podman.service";
    fs::write(room.base().join(unit), "").unwrap();
    assert_eq!(
        held(),
        [
            DATA,
            "keel-podman.service is not active, so what podman keeps for Keel is not known; systemctl start keel-podman.service",
        ]
    );
}

#[test]
fn an_engine_that_does_not_answer_holds_in_time_beside_the_records() {
    let room = shop();
    own(&room);
    let choice = Some(EngineChoice::Docker);
    drop(UnixListener::bind(room.top().join("deaf.sock")).unwrap());
    let deaf = paths(&room, "deaf.sock");
    assert_eq!(
        reasons_to_hold(&deaf, choice, |_| Ok(true), PATIENCE),
        [
            OWN,
            "docker does not answer, so what it keeps for Keel is not known: the container engine is not running",
        ]
    );
    let _silent = UnixListener::bind(room.top().join("silent.sock")).unwrap();
    let silent = paths(&room, "silent.sock");
    let began = Instant::now();
    assert_eq!(
        reasons_to_hold(&silent, choice, |_| Ok(true), Duration::from_millis(200)),
        [
            OWN,
            "docker did not answer within 200ms, so what it keeps for Keel is not known",
        ]
    );
    assert!(began.elapsed() < Duration::from_secs(4));
}

#[test]
fn only_the_engine_of_keel_holds_while_it_is_off_and_it_is_not_woken() {
    let room = shop();
    for engine in [EngineChoice::Docker, EngineChoice::Auto] {
        assert_eq!(held_while_off(&room, Some(engine)), [DOCKER_IS_OFF]);
    }
    assert_eq!(held_while_off(&room, Some(EngineChoice::Podman)), NOTHING);
    let unknown = |_: Kind| -> Result<bool, String> { Err("no\nbus".to_owned()) };
    let paths = paths(&room, "engine.sock");
    assert_eq!(
        reasons_to_hold(&paths, Some(EngineChoice::Podman), unknown, PATIENCE),
        [
            "systemd does not tell whether docker.service is active, so what docker keeps for Keel is not known: no bus"
        ]
    );
    assert_eq!(room.fake.world().reads, NOTHING);
}

#[test]
fn a_record_or_a_state_that_cannot_be_read_holds() {
    let room = shop();
    drop(room.server());
    fs::write(room.state().join("containers/7.json"), "{").unwrap();
    assert_eq!(
        held(&room, None),
        ["records of containers that cannot be read: 1 (7.json)"]
    );
    let state = room.state().display().to_string();
    fs::remove_file(room.state().join("ours.json")).unwrap();
    assert_eq!(
        held(&room, None),
        [
            "records of containers that cannot be read: 1 (7.json)".to_owned(),
            format!("what Keel keeps in {state} cannot be read: {state}/ours.json does not exist"),
        ]
    );
    fs::set_permissions(room.state(), Permissions::from_mode(0o755)).unwrap();
    let unread = held(&room, None);
    assert_eq!(unread.len(), 1, "{unread:?}");
    let expected = format!("what Keel keeps in {state} cannot be read: {state} belongs to the uid");
    assert!(unread[0].starts_with(&expected), "{unread:?}");
}
