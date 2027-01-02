use std::fs::{self, OpenOptions};
use std::net::IpAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::Ordering;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use keel_containers_agent::Want::{self, Running, Stopped};
use keel_containers_agent::{
    Clock, Driver, Entry, Keeper, Moment, Outcome, Pending, Progress, Recreate, Refused, Server,
    Step, Store, UpdateStart,
};
use keel_containers_rules::kind::Kind;
use keel_containers_rules::names::Name;
use keel_containers_rules::policy::Span;
use nix::unistd::geteuid;
use serde_json::{Value, json};

use super::fake::{Cut, DIGESTS, REMAP, image_id, set_running};
use super::steps::{PARKED, TAKEN, set_state, take_over};
use super::{Room, asked, create, key, op, own, plain, shop, shop_on_podman, spec};

const FIRST: &str = "magazine-01jfz3qk5v8n2m4r6t7w9xy001";
const SECOND: &str = "magazine-01jfz3qk5v8n2m4r6t7w9xy002";
pub(super) const HALF_A_MINUTE: Duration = Duration::from_secs(30);

#[derive(Clone, Default)]
pub(super) struct Time(Arc<Mutex<Duration>>);

impl Time {
    fn clock(&self) -> Clock {
        let (time, started) = (self.0.clone(), SystemTime::now());
        Arc::new(move || {
            let passed = *time.lock().unwrap();
            Moment {
                wall: started + passed,
                passed,
            }
        })
    }

    pub(super) fn pass(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

pub(super) fn boot(room: &Room, id: &str) {
    room.make("/proc/sys/kernel/random", 0o755);
    let path = room.base().join("proc/sys/kernel/random/boot_id");
    fs::write(path, format!("{id}\n")).unwrap();
}

pub(super) fn begin(room: &Room, time: &Time) -> Result<Keeper, Refused> {
    Keeper::begin(Arc::new(room.server()), time.clock())
}

pub(super) fn fall(room: &Room, name: &str, code: i64) {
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

fn lead(room: &Room, number: usize) -> fs::File {
    let lead = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(room.state().join("leads").join(op(number).to_string()))
        .unwrap();
    lead.lock().unwrap();
    lead
}

fn left_at(wanted: &str) -> Room {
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
        if answer.is_err() && matches!(step(&room, 2), Some((Some(step), None)) if step == wanted) {
            return room;
        }
    }
    panic!("no cut leaves an update at {wanted}");
}

#[test]
fn a_change_is_taken_over_only_when_nobody_leads_it_and_at_once() {
    let room = left_at("create");
    boot(&room, "one");
    let time = Time::default();
    let keeper = begin(&room, &time).unwrap();
    let mut driver = keeper.driver();
    let lead = lead(&room, 2);
    for _ in 0..2 {
        driver.round();
        time.pass(Duration::from_secs(3600));
        assert_eq!(step(&room, 2).unwrap().0.as_deref(), Some("create"));
    }
    drop(lead);
    driver.round();
    time.pass(Duration::from_secs(70));
    driver.round();
    let (_, outcome) = step(&room, 2).unwrap();
    assert!(outcome.is_some());
}

#[test]
fn a_restart_whose_agent_was_killed_is_closed_and_the_container_comes_up() {
    let room = shop();
    one_more(&room, 1, "magazine", "on-failure");
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    keeper.pass();
    fall(&room, FIRST, 0);
    let store = Store::open(&room.state(), geteuid().as_raw()).unwrap();
    {
        let guard = store.lock(Instant::now()).unwrap();
        let (kind, args) = (Name::new("restart").unwrap(), store.mark(b"args").unwrap());
        let begun = store
            .operations()
            .begin(&guard, &op(2), &kind, &args, SystemTime::now());
        begun.unwrap();
        let Some(Entry::Whole(mut one)) = store.containers().list().unwrap().pop() else {
            panic!("the container has no record");
        };
        one.container.pending = Some(Pending {
            operation: op(2),
            next: None,
            former: None,
            was_running: true,
        });
        let containers = store.containers();
        containers.save(&guard, one.number, &one.container).unwrap();
    }
    let lead = lead(&room, 2);
    keeper.pass();
    assert_eq!(step(&room, 2).unwrap(), (None, None));
    assert!(room.fake.world().running().is_empty());

    drop(lead);
    keeper.pass();
    let Some((None, Some(Outcome::Failed(failure)))) = step(&room, 2) else {
        panic!("the restart is left open");
    };
    assert_eq!(failure.key(), "containers.failed.interrupted");
    assert_eq!(room.fake.world().running(), [FIRST]);
    assert_eq!(room.server().problems().unwrap(), []);
}

#[test]
fn the_fallen_are_started_while_a_change_waits_for_a_stop() {
    let room = left_at("stop");
    let failing = one_more(&room, 5, "failing", "on-failure");
    fall(&room, &failing, 137);
    boot(&room, "two");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    let mut driver = keeper.driver();
    let (say, heard) = channel();
    let fake = room.fake.clone();
    let act = move || {
        keeper.pass();
        say.send(fake.world().running()).unwrap();
    };
    room.fake.world().on_call = Some(("/stop", Box::new(act)));
    driver.round();
    assert_eq!(heard.recv().unwrap(), [failing.as_str(), FIRST]);
    time.pass(Duration::from_secs(70));
    driver.round();
    let (_, outcome) = step(&room, 2).unwrap();
    assert!(matches!(outcome, Some(Outcome::Done(_))), "{outcome:?}");
    assert_eq!(room.fake.world().running(), [failing.as_str(), SECOND]);
}

#[test]
fn an_update_checked_during_a_reboot_is_started_and_checked_from_the_beginning() {
    let room = shop();
    let first = one_more(&room, 1, "magazine", "on-failure");
    let id = room.fake.world().id_of(&first);
    let request: UpdateStart = asked(json!({ "op": op(2), "id": id, "digest": DIGESTS[1] }));
    let begun = room.server().update_start(&request).unwrap();
    assert_eq!(begun, Progress::Going { step: Step::Check });
    fall(&room, SECOND, 0);
    room.ports.is_ending.store(true, Ordering::SeqCst);
    let late = SystemTime::now() + Duration::from_secs(3600);
    let waits = room.server().advance(&op(2), late).unwrap();
    assert!(matches!(waits, Progress::Waiting { .. }), "{waits:?}");
    room.ports.is_ending.store(false, Ordering::SeqCst);

    boot(&room, "two");
    let time = Time::default();
    time.pass(Duration::from_secs(3600));
    let mut driver = begin(&room, &time).unwrap().driver();
    driver.round();
    assert_eq!(room.fake.world().running(), [SECOND]);
    time.pass(Duration::from_secs(50));
    driver.round();
    assert_eq!(step(&room, 2).unwrap(), (Some("check".to_owned()), None));
    time.pass(Duration::from_secs(10));
    driver.round();
    let (_, outcome) = step(&room, 2).unwrap();
    assert!(matches!(outcome, Some(Outcome::Done(_))), "{outcome:?}");
}

#[test]
fn a_reboot_during_an_adoption_never_leaves_the_two_containers_running_together() {
    let room = shop();
    let foreign = take_over(&room);
    set_state(&room, TAKEN, false);
    set_state(&room, PARKED, true);
    room.fake.calls();
    boot(&room, "two");
    let time = Time::default();
    let mut driver = begin(&room, &time).unwrap().driver();
    let (say, heard) = channel();
    let fake = room.fake.clone();
    let look = move || say.send(fake.world().running()).unwrap();
    room.fake.world().on_call = Some(("/start", Box::new(look)));
    driver.round();
    assert!(heard.recv().unwrap().is_empty());
    let first = room.fake.calls().into_iter().next();
    assert_eq!(first, Some(format!("POST containers/{foreign}/stop")));
    assert_eq!(room.fake.world().running(), [TAKEN]);
    assert_eq!(step(&room, 1).unwrap(), (Some("check".to_owned()), None));
    time.pass(Duration::from_secs(70));
    driver.round();
    let (_, outcome) = step(&room, 1).unwrap();
    assert!(matches!(outcome, Some(Outcome::Done(_))), "{outcome:?}");
    assert_eq!(room.fake.world().names(), [TAKEN]);
}

#[test]
fn a_new_container_waits_until_podman_has_raised_the_others_and_no_longer_than_its_limit() {
    for (engine, ends) in [("podman", true), ("podman", false), ("docker", false)] {
        let room = match engine {
            "podman" => shop_on_podman(),
            _ => shop(),
        };
        let first = one_more(&room, 1, "magazine", "always");
        let id = room.fake.world().id_of(&first);
        let request: UpdateStart = asked(json!({ "op": op(2), "id": id, "digest": DIGESTS[1] }));
        room.server().update_start(&request).unwrap();
        fall(&room, SECOND, 0);
        let (parked, policy) = (&id, json!({ "Name": "always", "MaximumRetryCount": 0 }));
        room.fake.world().containers.get_mut(parked).unwrap()["HostConfig"]["RestartPolicy"] =
            policy;
        room.ports.is_raising.store(true, Ordering::SeqCst);
        boot(&room, "two");
        let time = Time::default();
        let mut driver = begin(&room, &time).unwrap().driver();
        driver.round();
        if engine == "docker" {
            assert_eq!(room.fake.world().running(), [SECOND]);
            continue;
        }
        assert!(room.fake.world().running().is_empty());
        assert_eq!(step(&room, 2).unwrap(), (Some("start".to_owned()), None));
        if ends {
            room.ports.is_raising.store(false, Ordering::SeqCst);
            set_running(
                room.fake.world().containers.get_mut(parked).unwrap(),
                true,
                0,
            );
            time.pass(Duration::from_secs(5));
        } else {
            time.pass(Duration::from_secs(85));
            driver.round();
            assert!(room.fake.world().running().is_empty());
            time.pass(Duration::from_secs(5));
        }
        driver.round();
        assert_eq!(room.fake.world().running(), [SECOND], "{engine} {ends}");
        assert_eq!(step(&room, 2).unwrap(), (Some("check".to_owned()), None));
    }
}

#[test]
fn one_of_the_two_runs_while_the_previous_one_cannot_be_removed() {
    let room = shop();
    take_over(&room);
    room.fake.world().refusing = Some(("remove", PARKED.to_owned()));
    boot(&room, "one");
    let time = Time::default();
    let mut driver = begin(&room, &time).unwrap().driver();
    let is_at = |name: &str| {
        assert_eq!(step(&room, 1).unwrap(), (Some(name.to_owned()), None));
        assert_eq!(room.fake.world().running(), [TAKEN]);
    };
    let pass_the_check = |driver: &mut Driver| {
        time.pass(Duration::from_secs(70));
        driver.round();
        is_at("commit");
    };
    driver.round();
    pass_the_check(&mut driver);

    fall(&room, TAKEN, 1);
    driver.round();
    is_at("check");
    pass_the_check(&mut driver);

    fall(&room, TAKEN, 0);
    set_state(&room, PARKED, true);
    boot(&room, "two");
    let mut driver = begin(&room, &time).unwrap().driver();
    driver.round();
    is_at("check");
    pass_the_check(&mut driver);

    fall(&room, TAKEN, 1);
    room.fake.world().crashing = Some(image_id(0));
    driver.round();
    let (_, outcome) = step(&room, 1).unwrap();
    assert!(matches!(outcome, Some(Outcome::Failed(_))), "{outcome:?}");
    assert_eq!(room.fake.world().running(), ["blog"]);
}

#[test]
fn a_way_back_that_is_stuck_is_tried_again_and_becomes_a_problem() {
    let room = shop();
    let id = own(&room);
    let mut spec = spec();
    spec["health"] = json!({ "test": ["CMD", "true"] });
    let request: Recreate = asked(json!({ "op": op(2), "id": id, "spec": spec }));
    room.server().recreate(&request).unwrap();
    {
        let mut world = room.fake.world();
        let new = world.id_of(SECOND);
        let state = &mut world.containers.get_mut(&new).unwrap()["State"];
        state["Health"] = json!({ "Status": "unhealthy" });
        world.refusing = Some(("stop", SECOND.to_owned()));
    }
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    let mut driver = keeper.driver();
    for place in 1..=5 {
        driver.round();
        keeper.pass();
        let problems = room.server().problems().unwrap();
        assert_eq!(problems.len(), place / 5, "{place}: {problems:?}");
        time.pass(HALF_A_MINUTE);
    }
    let problems = room.server().problems().unwrap();
    assert!(problems[0].container.is_some());
    assert_eq!(problems[0].failure.key(), "containers.failed.new_left");
    room.fake.world().refusing = None;
    driver.round();
    keeper.pass();
    assert_eq!(room.server().problems().unwrap(), []);
    assert_eq!(room.fake.world().running(), [FIRST]);
}

#[test]
fn a_port_stays_closed_at_its_old_address_until_the_container_is_made_again() {
    let room = shop();
    let at = |site: &str| -> Server {
        room.server_with(json!({
            "engine": "docker", "site_address": site, "panel_addresses": ["10.20.0.1"],
        }))
    };
    let guarded = || -> Vec<(IpAddr, bool)> {
        let guarded = room.ports.guarded.lock().unwrap();
        let ports = guarded.iter();
        ports.map(|port| (port.address, port.panel_only)).collect()
    };
    let (old, new) = (IpAddr::from([10, 20, 0, 5]), IpAddr::from([10, 20, 0, 6]));
    let id = at("10.20.0.5").create(&create(1)).unwrap().id.unwrap();
    fall(&room, FIRST, 137);
    boot(&room, "one");
    room.fake.calls();
    let time = Time::default();
    let server = Arc::new(at("10.20.0.6"));
    let mut keeper = Keeper::begin(Arc::clone(&server), time.clock()).unwrap();
    for _ in 0..5 {
        keeper.pass();
        assert_eq!(guarded(), [(old, true)]);
        time.pass(HALF_A_MINUTE);
    }
    assert!(room.fake.calls().is_empty());
    let problems = server.problems().unwrap();
    let failure = &problems[0].failure;
    assert_eq!(failure.key(), "containers.failed.address_changed");
    assert_eq!(failure.params()["address"], "10.20.0.5");

    let request: Recreate = asked(json!({ "op": op(2), "id": id, "spec": spec() }));
    server.recreate(&request).unwrap();
    assert_eq!(guarded(), [(old, true), (new, true)]);
    assert_eq!(room.fake.world().running(), [SECOND]);
}

#[test]
fn one_container_the_engine_says_nothing_about_does_not_hold_the_others() {
    let room = shop();
    own(&room);
    let failing = one_more(&room, 5, "failing", "on-failure");
    for name in [FIRST, &failing] {
        fall(&room, name, 137);
    }
    let start = format!("containers/{}/start", room.fake.world().id_of(FIRST));
    room.fake.world().silent = Some(start);
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    assert!(keeper.pass() <= Duration::from_secs(1));
    assert_eq!(room.fake.world().running(), [failing.as_str()]);
    room.fake.world().silent = None;
    time.pass(Duration::from_secs(1));
    keeper.pass();
    assert_eq!(room.fake.world().running(), [failing.as_str(), FIRST]);
}

#[test]
fn a_stopped_engine_is_a_problem_and_is_not_woken() {
    let room = shop();
    own(&room);
    fall(&room, FIRST, 0);
    boot(&room, "one");
    let time = Time::default();
    room.ports.is_off.store(true, Ordering::SeqCst);
    room.fake.world().cut = Some(Cut {
        after: 0,
        performed: false,
        has_come: false,
    });
    let mut keeper = begin(&room, &time).unwrap();
    keeper.pass();
    keeper.driver().round();
    assert!(!room.fake.world().cut.take().unwrap().has_come);
    let problems = room.server().problems().unwrap();
    assert_eq!(
        problems[0].failure.key(),
        "containers.failed.engine_stopped"
    );

    room.ports.is_off.store(false, Ordering::SeqCst);
    keeper.pass();
    assert_eq!(room.fake.world().running(), [FIRST]);
    assert_eq!(room.server().problems().unwrap(), []);
}

#[test]
fn an_open_storage_and_moved_site_users_are_problems_of_the_server() {
    let room = shop();
    own(&room);
    fall(&room, FIRST, 137);
    boot(&room, "one");
    let storage = format!("/var/lib/docker/{REMAP}.{REMAP}");
    room.make(&storage, 0o755);
    room.fake.calls();
    let policy = json!({
        "engine": "docker", "site_users": { "from": 200_000, "to": 265_535 },
    });
    let time = Time::default();
    let server = Arc::new(room.server_on(policy, Span::new(REMAP, REMAP + 65_535)));
    let mut keeper = Keeper::begin(server, time.clock()).unwrap();
    keeper.pass();
    assert!(room.fake.calls().is_empty());
    let problems = room.server().problems().unwrap();
    let keys: Vec<_> = problems.iter().map(|one| one.failure.key()).collect();
    let expected = [
        "containers.failed.open_folder",
        "containers.failed.site_users",
    ];
    assert_eq!(keys, expected);
    assert!(problems.iter().all(|problem| problem.container.is_none()));
    let message = &problems[0].failure.params()["message"];
    let (_, command) = message.split_once("; run: chmod ").unwrap();
    assert!(command.ends_with(&storage), "{message}");
    assert_eq!(
        problems[1].failure.params()["command"],
        "keel containers setup"
    );

    room.make(&storage, 0o700);
    let mut keeper = begin(&room, &time).unwrap();
    keeper.pass();
    assert_eq!(room.fake.world().running(), [FIRST]);
    assert_eq!(room.server().problems().unwrap(), []);
}

#[test]
fn a_removal_cut_after_the_stop_does_not_bring_the_container_back() {
    let room = shop();
    let id = own(&room);
    room.fake.world().refusing = Some(("remove", FIRST.to_owned()));
    let remove = json!({ "op": op(2), "container": { "id": id } });
    let refused = key(room.server().remove(&asked(remove)));
    assert_eq!(refused, "failed.engine_refused");
    assert_eq!(wants(&room), [Stopped]);
    boot(&room, "one");
    begin(&room, &Time::default()).unwrap().pass();
    assert!(room.fake.world().running().is_empty());
}

#[test]
fn the_profile_is_loaded_before_the_first_container_and_again_when_the_policy_has_changed() {
    let room = shop_on_podman();
    own(&room);
    fall(&room, FIRST, 137);
    boot(&room, "one");
    room.fake.calls();
    let revision = |now: u64| *room.ports.revision.lock().unwrap() = Some(now);
    let loaded = || room.ports.loaded.lock().unwrap().len();
    revision(7);
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    assert_eq!(loaded(), 1);
    assert!(room.fake.calls().is_empty());
    keeper.pass();
    keeper.pass();
    assert_eq!(loaded(), 1);
    assert_eq!(room.fake.world().running(), [FIRST]);

    revision(20);
    room.ports.is_meddled_with.store(true, Ordering::SeqCst);
    keeper.pass();
    assert_eq!(loaded(), 2);
    room.ports.is_meddled_with.store(false, Ordering::SeqCst);
    keeper.pass();
    keeper.pass();
    assert_eq!(loaded(), 3);
}

#[test]
fn no_profile_is_loaded_for_docker_or_where_apparmor_is_off() {
    for (room, revision) in [(shop(), Some(7)), (shop_on_podman(), None)] {
        *room.ports.revision.lock().unwrap() = revision;
        begin(&room, &Time::default()).unwrap().pass();
        assert!(room.ports.loaded.lock().unwrap().is_empty());
    }
}

#[test]
fn a_profile_that_is_not_loaded_holds_no_container_and_is_tried_again() {
    let room = shop_on_podman();
    own(&room);
    fall(&room, FIRST, 137);
    boot(&room, "one");
    *room.ports.revision.lock().unwrap() = Some(7);
    room.ports.is_unloadable.store(true, Ordering::SeqCst);
    let mut keeper = begin(&room, &Time::default()).unwrap();
    keeper.pass();
    assert_eq!(room.fake.world().running(), [FIRST]);
    assert_eq!(room.server().problems().unwrap(), []);
    room.ports.is_unloadable.store(false, Ordering::SeqCst);
    keeper.pass();
    assert_eq!(room.ports.loaded.lock().unwrap().len(), 1);
}

#[test]
fn the_name_in_the_profile_is_one_a_container_of_podman_may_run_under() {
    let room = shop_on_podman();
    own(&room);
    *room.ports.revision.lock().unwrap() = Some(7);
    begin(&room, &Time::default()).unwrap();
    let text = room.ports.loaded.lock().unwrap()[0].clone();
    let named = text.lines().find_map(|line| line.strip_prefix("profile "));
    let (name, _) = named.unwrap().split_once(' ').unwrap();
    for (name, expected) in [
        (name, Kind::Own),
        ("containers-default-mine", Kind::Violator),
    ] {
        let config = {
            let mut world = room.fake.world();
            let id = world.id_of(FIRST);
            let inspect = world.containers.get_mut(&id).unwrap();
            inspect["AppArmorProfile"] = json!(name);
            let path = inspect["OCIConfigPath"].as_str().unwrap();
            room.base().join(path.trim_start_matches('/'))
        };
        let read = fs::read_to_string(&config).unwrap();
        let mut runtime: Value = serde_json::from_str(&read).unwrap();
        runtime["process"]["apparmorProfile"] = json!(name);
        fs::write(&config, runtime.to_string()).unwrap();
        let listed = room.server().list().unwrap().containers;
        assert_eq!(listed[0].kind, expected, "{name}: {:?}", listed[0].reasons);
    }
}
