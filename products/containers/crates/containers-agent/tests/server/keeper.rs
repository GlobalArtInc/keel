use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use keel_containers_agent::Want::{self, Running, Stopped};
use keel_containers_agent::{Clock, Entry, Keeper, Moment, Outcome, Refused, Store, UpdateStart};
use nix::unistd::geteuid;
use serde_json::json;

use super::fake::{Cut, DIGESTS, set_running};
use super::{Room, asked, key, op, own, plain, shop};

const FIRST: &str = "magazine-01jfz3qk5v8n2m4r6t7w9xy001";
const HALF_A_MINUTE: Duration = Duration::from_secs(30);

#[derive(Clone, Default)]
struct Time(Arc<Mutex<Duration>>);

impl Time {
    fn clock(&self) -> Clock {
        let (time, started) = (self.0.clone(), SystemTime::now());
        Box::new(move || {
            let passed = *time.lock().unwrap();
            Moment {
                wall: started + passed,
                passed,
            }
        })
    }

    fn pass(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

fn boot(room: &Room, id: &str) {
    room.make("/proc/sys/kernel/random", 0o755);
    let path = room.base().join("proc/sys/kernel/random/boot_id");
    fs::write(path, format!("{id}\n")).unwrap();
}

fn begin(room: &Room, time: &Time) -> Result<Keeper, Refused> {
    Keeper::begin(Arc::new(room.server()), time.clock())
}

fn fall(room: &Room, name: &str, code: i64) {
    let mut world = room.fake.world();
    let id = world.id_of(name);
    set_running(world.containers.get_mut(&id).unwrap(), false, code);
}

fn one_more(room: &Room, number: usize, name: &str, restart: &str) -> String {
    let mut spec = plain(name);
    spec["restart"] = json!(restart);
    let request = json!({ "op": op(number), "stack": "shop", "spec": spec, "start": true });
    room.server().create(&asked(request)).unwrap();
    format!("{name}-01jfz3qk5v8n2m4r6t7w9xy{number:03}")
}

fn wants(room: &Room) -> Vec<Want> {
    let store = Store::open(&room.state(), geteuid().as_raw()).unwrap();
    let entries = store.containers().list().unwrap().into_iter();
    let wants = entries.map(|entry| match entry {
        Entry::Whole(one) => one.container.want,
        Entry::Broken(broken) => panic!("{broken:?}"),
    });
    wants.collect()
}

#[test]
fn after_a_reboot_the_ports_are_closed_and_then_the_wanted_start_in_their_order() {
    let room = shop();
    own(&room);
    let once = one_more(&room, 2, "once", "no");
    let stopped = one_more(&room, 3, "stopped", "always");
    let id = room.fake.world().id_of(&stopped);
    let stop = json!({ "op": op(4), "id": id, "grace": null });
    room.server().stop(&asked(stop)).unwrap();
    let failing = one_more(&room, 5, "failing", "on-failure");
    for name in [FIRST, &once, &failing] {
        fall(&room, name, 137);
    }
    room.fake.calls();
    room.ports.guarded.lock().unwrap().clear();
    boot(&room, "one");

    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    let ports: Vec<u16> = room
        .ports
        .guarded
        .lock()
        .unwrap()
        .iter()
        .map(|port| port.server_port.get())
        .collect();
    assert_eq!(ports, [18080]);
    assert!(room.fake.calls().is_empty());
    keeper.pass();
    let start = |name: &str| format!("POST containers/{}/start", room.fake.world().id_of(name));
    assert_eq!(room.fake.calls(), [start(FIRST), start(&failing)]);
    assert_eq!(wants(&room), [Running, Stopped, Stopped, Running]);
    assert_eq!(room.server().problems().unwrap(), []);

    fall(&room, FIRST, 0);
    fall(&room, &failing, 0);
    let mut again = begin(&room, &time).unwrap();
    again.pass();
    assert_eq!(room.fake.world().running(), [FIRST]);
}

#[test]
fn a_container_that_is_never_restarted_ends_without_a_problem() {
    let room = shop();
    let once = one_more(&room, 1, "once", "no");
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    room.fake.calls();
    for _ in 0..6 {
        keeper.pass();
        fall(&room, &once, 1);
        keeper.pass();
        let mut world = room.fake.world();
        let id = world.id_of(&once);
        set_running(world.containers.get_mut(&id).unwrap(), true, 0);
    }
    assert!(room.fake.calls().is_empty());
    assert_eq!(room.server().problems().unwrap(), []);
}

#[test]
fn a_container_that_keeps_falling_waits_longer_and_becomes_a_problem() {
    let room = shop();
    own(&room);
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    assert_eq!(keeper.pass(), HALF_A_MINUTE);
    room.fake.calls();
    for (place, pause) in [1, 2, 5, 10, 30].into_iter().enumerate() {
        assert_eq!(room.server().problems().unwrap(), [], "{place}");
        fall(&room, FIRST, 1);
        let pause = Duration::from_secs(pause);
        assert!(keeper.pass() <= pause);
        time.pass(pause - Duration::from_millis(1));
        keeper.pass();
        assert!(room.fake.calls().is_empty(), "{place}");
        if place == 4 {
            let problems = room.server().problems().unwrap();
            assert_eq!(problems.len(), 1);
            assert!(problems[0].container.is_some());
            assert_eq!(problems[0].failure.key(), "containers.failed.falls");
        }
        time.pass(Duration::from_millis(1));
        keeper.pass();
        assert_eq!(room.fake.calls().len(), 1, "{place}");
    }
    time.pass(Duration::from_secs(600));
    keeper.pass();
    assert_eq!(room.server().problems().unwrap(), []);
}

#[test]
fn no_container_starts_without_the_rules_of_its_ports_or_while_the_server_goes_down() {
    let room = shop();
    own(&room);
    boot(&room, "one");
    let time = Time::default();
    room.ports.is_broken.store(true, Ordering::SeqCst);
    assert_eq!(key(begin(&room, &time)), "failed.port_rules");
    room.ports.is_broken.store(false, Ordering::SeqCst);
    let mut keeper = begin(&room, &time).unwrap();
    fall(&room, FIRST, 1);
    room.fake.calls();

    room.ports.is_ending.store(true, Ordering::SeqCst);
    keeper.pass();
    room.ports.is_ending.store(false, Ordering::SeqCst);
    room.ports.is_broken.store(true, Ordering::SeqCst);
    time.pass(HALF_A_MINUTE);
    keeper.pass();
    assert!(room.fake.calls().is_empty());
    let problems = room.server().problems().unwrap();
    assert_eq!(problems[0].failure.key(), "containers.failed.port_rules");

    room.ports.is_broken.store(false, Ordering::SeqCst);
    time.pass(HALF_A_MINUTE);
    keeper.pass();
    assert_eq!(room.fake.calls().len(), 1);
    assert_eq!(room.server().problems().unwrap(), []);
}

#[test]
fn an_unread_record_does_not_open_the_ports_of_its_container() {
    let room = shop();
    own(&room);
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    let guarded = room.ports.guarded.lock().unwrap().clone();
    fs::write(room.state().join("containers/1.json"), "{").unwrap();
    time.pass(HALF_A_MINUTE);
    keeper.pass();
    assert_eq!(*room.ports.guarded.lock().unwrap(), guarded);
    let problems = room.server().problems().unwrap();
    assert_eq!(problems[0].failure.key(), "containers.failed.broken_record");
}

fn step(room: &Room, number: usize) -> Option<(Option<String>, Option<Outcome>)> {
    let store = Store::open(&room.state(), geteuid().as_raw()).unwrap();
    let operation = store.operations().get(&op(number)).unwrap()?;
    let step = operation.step.map(|step| step.as_str().to_owned());
    Some((step, operation.outcome))
}

fn half_updated() -> Room {
    for after in 0..400 {
        let room = shop();
        let id = own(&room);
        room.fake.world().cut = Some(Cut {
            after,
            performed: false,
            has_come: false,
        });
        let request: UpdateStart = asked(json!({ "op": op(2), "id": id, "digest": DIGESTS[1] }));
        let answer = room.server().update_start(&request);
        room.fake.world().cut = None;
        if answer.is_err() && matches!(step(&room, 2), Some((Some(step), None)) if step == "create")
        {
            return room;
        }
    }
    panic!("no cut leaves an update before its new container");
}

#[test]
fn a_change_of_a_live_agent_is_left_alone_and_an_abandoned_one_is_ended() {
    let room = half_updated();
    boot(&room, "one");
    let time = Time::default();
    let stored = json!({
        "version": 1, "file": "watch.json",
        "content": { "boot": "one", "waiting": [], "problems": [] },
    });
    let path = room.state().join("watch.json");
    fs::write(&path, stored.to_string()).unwrap();
    fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
    let mut keeper = begin(&room, &time).unwrap();
    for seconds in [0, 59] {
        time.pass(Duration::from_secs(seconds));
        keeper.pass();
        assert_eq!(step(&room, 2).unwrap().0.as_deref(), Some("create"));
    }
    time.pass(Duration::from_secs(1));
    keeper.pass();
    assert_eq!(step(&room, 2).unwrap().0.as_deref(), Some("check"));
}

#[test]
fn a_change_cut_by_a_reboot_goes_on_at_once() {
    let room = half_updated();
    boot(&room, "two");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    for _ in 0..2 {
        keeper.pass();
        time.pass(Duration::from_secs(70));
    }
    let (_, outcome) = step(&room, 2).unwrap();
    assert!(matches!(outcome, Some(Outcome::Done(_))), "{outcome:?}");
    keeper.pass();
    let running = room.fake.world().running();
    assert_eq!(running, ["magazine-01jfz3qk5v8n2m4r6t7w9xy002"]);
}
