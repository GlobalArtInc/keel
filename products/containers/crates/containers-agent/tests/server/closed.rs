use std::fs;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, SystemTime};

use keel_containers_agent::UpdateRevert;
use keel_containers_rules::names::ContainerId;
use serde_json::{Value, json};

use super::change::{change, port, standing};
use super::fake::{DIGESTS, Fake, set_running};
use super::keeper::{HALF_A_MINUTE, Time, begin, boot, fall};
use super::steps::{NEW, OLD, failed, finish, new_id, update};
use super::{
    Ports, Room, alone, asked, create, key, listens, op, own, plain, shop, shop_on_podman,
};

const NOTHING: [u16; 0] = [];
const PORT_HELD: &str = "containers.failed.port_held";
const PORT_ANSWERED: &str = "containers.failed.port_answered";

fn closed(ports: &Ports) -> Vec<u16> {
    let closed = ports.closed.lock().unwrap();
    let mut closed: Vec<u16> = closed.iter().map(|one| one.port).collect();
    closed.sort_unstable();
    closed.dedup();
    closed
}

fn seen_at(room: &Room, calls: &'static [&'static str]) -> Receiver<Vec<u16>> {
    let (say, heard) = channel();
    tell_at(&room.fake, room.ports.clone(), calls, say);
    heard
}

fn tell_at(fake: &Fake, ports: Ports, calls: &'static [&'static str], say: Sender<Vec<u16>>) {
    let Some((call, rest)) = calls.split_first() else {
        return;
    };
    let next = fake.clone();
    let act = move || {
        say.send(closed(&ports)).unwrap();
        tell_at(&next, ports, rest, say);
    };
    fake.world().on_call = Some((*call, Box::new(act)));
}

fn told(room: &Room) -> Vec<String> {
    let problems = room.server().problems().unwrap().into_iter();
    let told = problems.map(|one| {
        assert!(one.container.is_some());
        let params = one.failure.params();
        assert_eq!(params["name"], OLD);
        assert_eq!(params["address"], "127.0.0.1:18080");
        one.failure.key().to_owned()
    });
    told.collect()
}

fn about(number: usize, id: &ContainerId) -> Value {
    json!({ "op": op(number), "id": id })
}

fn removal(number: usize, id: &ContainerId) -> Value {
    json!({ "op": op(number), "container": { "id": id } })
}

fn beside(room: &Room, number: usize, name: &str, server_port: u16) -> ContainerId {
    let mut spec = plain(name);
    spec["networks"] = json!([{ "name": "shop" }]);
    spec["ports"] = json!([port(server_port)]);
    let request = json!({ "op": op(number), "stack": "shop", "spec": spec, "start": true });
    room.server().create(&asked(request)).unwrap().id.unwrap()
}

fn run(room: &Room, id: &ContainerId, runs: bool) {
    let mut world = room.fake.world();
    set_running(world.containers.get_mut(id.as_str()).unwrap(), runs, 0);
}

#[test]
fn a_port_is_closed_before_the_container_stops_and_opened_once_it_runs() {
    let room = shop();
    let id = own(&room);
    let server = room.server();
    assert_eq!(closed(&room.ports), NOTHING);
    let seen = seen_at(&room, &["/stop", "/start"]);
    assert_eq!(key(server.stop(&asked(about(2, &id)))), "yes");
    assert_eq!(closed(&room.ports), [18080]);
    assert_eq!(key(server.start(&asked(about(3, &id)))), "yes");
    assert_eq!(closed(&room.ports), NOTHING);
    assert_eq!(seen.iter().collect::<Vec<_>>(), [[18080], [18080]]);

    room.ports.is_broken.store(true, Ordering::SeqCst);
    assert_eq!(key(server.stop(&asked(about(4, &id)))), "yes");
    assert!(room.fake.world().running().is_empty());
}

#[test]
fn a_restart_an_update_and_a_return_close_the_port_only_while_nobody_answers() {
    let room = shop();
    let server = room.server();
    let old = own(&room);
    let restart = |number| key(server.restart(&asked(about(number, &old))));
    let seen = seen_at(&room, &["/stop", "/start"]);
    assert_eq!(restart(2), "yes");
    assert_eq!(seen.iter().collect::<Vec<_>>(), [[18080], [18080]]);
    assert_eq!(closed(&room.ports), NOTHING);

    room.fake.world().refusing = Some(("stop", OLD.to_owned()));
    let seen = seen_at(&room, &["/stop"]);
    assert_eq!(restart(3), "failed.engine_refused");
    assert_eq!(seen.recv().unwrap(), [18080]);
    assert_eq!(closed(&room.ports), NOTHING);
    room.fake.world().refusing = None;

    let seen = seen_at(&room, &["/stop", "/start"]);
    let new = new_id(update(&server, 4, &old).unwrap());
    assert_eq!(seen.iter().collect::<Vec<_>>(), [[18080], [18080]]);
    assert_eq!(closed(&room.ports), NOTHING);

    let seen = seen_at(&room, &["/stop", "/start"]);
    let revert: UpdateRevert = asked(about(5, &new));
    new_id(finish(&server, &op(5), server.update_revert(&revert)).unwrap());
    assert_eq!(seen.iter().collect::<Vec<_>>(), [[18080], [18080]]);
    assert_eq!(closed(&room.ports), NOTHING);
}

#[test]
fn a_container_the_engine_refuses_to_stop_has_its_port_back_at_once() {
    let room = shop();
    let id = own(&room);
    let server = room.server();
    room.fake.world().refusing = Some(("stop", OLD.to_owned()));

    let seen = seen_at(&room, &["/stop"]);
    let update = json!({ "op": op(2), "id": id, "digest": DIGESTS[1] });
    server.update_start(&asked(update)).unwrap();
    let at_the_stop = (0..5).find_map(|_| {
        server.advance(&op(2), SystemTime::now()).unwrap();
        seen.try_recv().ok()
    });
    assert_eq!(at_the_stop, Some(vec![18080]));
    assert_eq!(closed(&room.ports), NOTHING);
    let rest = server.advance(&op(2), SystemTime::now());
    let refused = failed(finish(&server, &op(2), rest).unwrap());
    assert_eq!(refused, "containers.failed.engine_refused");

    let seen = seen_at(&room, &["/stop", "/stop"]);
    let stop = server.stop(&asked(about(3, &id)));
    assert_eq!(key(stop), "failed.engine_refused");
    assert_eq!(closed(&room.ports), NOTHING);
    let remove = server.remove(&asked(removal(4, &id)));
    assert_eq!(key(remove), "failed.engine_refused");
    assert_eq!(closed(&room.ports), NOTHING);
    assert_eq!(seen.iter().collect::<Vec<_>>(), [[18080], [18080]]);
}

#[test]
fn a_pass_leaves_the_port_closed_during_a_stop_and_opens_it_after_a_start_by_hand() {
    let room = shop();
    let id = own(&room);
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    let (say, heard) = channel();
    let (ports, later) = (room.ports.clone(), time.clone());
    let act = move || {
        later.pass(HALF_A_MINUTE);
        keeper.pass();
        say.send(closed(&ports)).unwrap();
    };
    room.fake.world().on_call = Some(("/stop", Box::new(act)));
    assert_eq!(key(room.server().stop(&asked(about(2, &id)))), "yes");
    assert_eq!(heard.recv().unwrap(), [18080]);

    let mut keeper = begin(&room, &time).unwrap();
    for (runs, expected) in [(true, vec![]), (false, vec![18080])] {
        run(&room, &id, runs);
        time.pass(HALF_A_MINUTE);
        keeper.pass();
        assert_eq!(closed(&room.ports), expected);
    }

    room.fake.world().put("other", |inspect| {
        alone(inspect);
        let places = json!([{ "HostIp": "", "HostPort": "18080" }]);
        inspect["NetworkSettings"]["Ports"] = json!({ "80/tcp": places });
        set_running(inspect, true, 0);
    });
    time.pass(HALF_A_MINUTE);
    keeper.pass();
    assert_eq!(closed(&room.ports), NOTHING);
}

#[test]
fn the_port_of_a_removed_container_is_closed_for_ten_minutes_or_until_another_has_it() {
    let room = shop();
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    let server = room.server();
    let remove = |number, id: &ContainerId| {
        assert_eq!(key(server.remove(&asked(removal(number, id)))), "yes");
        assert_eq!(closed(&room.ports), [18080]);
    };
    remove(2, &own(&room));
    let seen = seen_at(&room, &["/start"]);
    let again = server.create(&create(3)).unwrap().id.unwrap();
    assert_eq!(seen.recv().unwrap(), [18080]);
    assert_eq!(closed(&room.ports), NOTHING);
    remove(4, &again);
    for (minutes, expected) in [(9, vec![18080]), (2, vec![])] {
        time.pass(Duration::from_secs(minutes * 60));
        keeper.pass();
        assert_eq!(closed(&room.ports), expected);
    }
}

#[test]
fn a_former_port_is_closed_after_a_change_and_a_failed_change_closes_nothing_more() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    let what = |number| json!({ "ports": [port(number)] });
    let new = new_id(change(&server, 2, &old, what(18081)).unwrap());
    assert_eq!(closed(&room.ports), [18080]);
    let third = NEW.replace("xy002", "xy003");
    room.fake.world().refusing = Some(("start", third));
    let refused = failed(change(&server, 3, &new, what(18082)).unwrap());
    assert_eq!(refused, "containers.failed.engine_refused");
    assert_eq!(room.fake.world().running(), [NEW]);
    assert_eq!(closed(&room.ports), [18080]);
}

#[test]
fn before_the_engine_is_up_the_records_decide_and_then_every_port_is_closed_before_a_start() {
    let room = shop();
    own(&room);
    let idle = beside(&room, 2, "idle", 18081);
    assert_eq!(key(room.server().stop(&asked(about(3, &idle)))), "yes");
    fall(&room, OLD, 137);
    room.ports.closed.lock().unwrap().clear();
    room.ports.is_off.store(true, Ordering::SeqCst);
    boot(&room, "one");
    let mut keeper = begin(&room, &Time::default()).unwrap();
    assert_eq!(closed(&room.ports), [18081]);

    room.ports.is_off.store(false, Ordering::SeqCst);
    let seen = seen_at(&room, &["/start"]);
    keeper.pass();
    assert_eq!(seen.recv().unwrap(), [18080, 18081]);
    assert_eq!(room.fake.world().running(), [OLD]);
    assert_eq!(closed(&room.ports), [18081]);
}

#[test]
fn the_port_of_a_fallen_container_is_closed_until_the_service_has_started_it() {
    let room = shop();
    own(&room);
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    keeper.pass();
    assert_eq!(closed(&room.ports), NOTHING);
    let seen = seen_at(&room, &["/start"]);
    fall(&room, OLD, 137);
    keeper.pass();
    assert_eq!(closed(&room.ports), [18080]);
    time.pass(Duration::from_secs(1));
    keeper.pass();
    assert_eq!(seen.recv().unwrap(), [18080]);
    assert_eq!(closed(&room.ports), NOTHING);

    fall(&room, OLD, 137);
    *room.ports.busy.lock().unwrap() = vec![listens("127.0.0.1", 18080)];
    for _ in 0..2 {
        time.pass(HALF_A_MINUTE);
        keeper.pass();
        assert_eq!(closed(&room.ports), [18080]);
        assert_eq!(told(&room), [PORT_HELD]);
    }
    room.ports.busy.lock().unwrap().clear();
    time.pass(HALF_A_MINUTE);
    keeper.pass();
    assert_eq!(room.fake.world().running(), [OLD]);
    assert_eq!(closed(&room.ports), NOTHING);
    assert!(told(&room).is_empty());
}

#[test]
fn only_the_first_pass_leaves_a_port_to_the_program_that_already_has_it() {
    let room = shop();
    let id = own(&room);
    boot(&room, "one");
    assert_eq!(key(room.server().stop(&asked(about(2, &id)))), "yes");
    let stranger = |is_there: bool| {
        let taken = is_there.then(|| listens("127.0.0.1", 18080));
        *room.ports.busy.lock().unwrap() = Vec::from_iter(taken);
    };
    let spared = room.state().join("spared.json");
    let time = Time::default();
    stranger(true);

    fs::remove_file(&spared).unwrap();
    room.ports.is_off.store(true, Ordering::SeqCst);
    begin(&room, &time).unwrap();
    assert_eq!(closed(&room.ports), NOTHING);
    assert!(!spared.exists());
    room.ports.is_off.store(false, Ordering::SeqCst);

    room.ports.is_broken.store(true, Ordering::SeqCst);
    assert_eq!(key(begin(&room, &time)), "failed.port_rules");
    assert!(spared.exists());
    room.ports.is_broken.store(false, Ordering::SeqCst);
    let mut keeper = begin(&room, &time).unwrap();
    keeper.pass();
    assert_eq!(closed(&room.ports), NOTHING);
    assert_eq!(told(&room), [PORT_ANSWERED]);
    room.ports.is_deaf.store(true, Ordering::SeqCst);
    keeper.pass();
    assert_eq!(closed(&room.ports), NOTHING);
    room.ports.is_deaf.store(false, Ordering::SeqCst);

    stranger(false);
    keeper.pass();
    assert_eq!(closed(&room.ports), [18080]);
    assert!(told(&room).is_empty());
    stranger(true);
    keeper.pass();
    assert_eq!(closed(&room.ports), [18080]);
    assert_eq!(told(&room), [PORT_HELD]);

    fs::write(&spared, "{").unwrap();
    begin(&room, &time).unwrap();
    assert_eq!(closed(&room.ports), [18080]);

    fs::remove_file(&spared).unwrap();
    let mut keeper = begin(&room, &time).unwrap();
    assert_eq!(closed(&room.ports), NOTHING);
    let remove = asked(removal(3, &id));
    assert_eq!(key(room.server().remove(&remove)), "yes");
    keeper.pass();
    assert_eq!(closed(&room.ports), NOTHING);
    assert!(told(&room).is_empty());
}

#[test]
fn a_failure_beside_the_table_keeps_neither_the_table_nor_the_service_back() {
    let room = shop();
    own(&room);
    boot(&room, "one");
    fall(&room, OLD, 137);
    let spared = room.state().join("spared.json");
    let time = Time::default();
    *room.ports.busy.lock().unwrap() = vec![listens("127.0.0.1", 18080)];
    room.ports.is_deaf.store(true, Ordering::SeqCst);
    begin(&room, &time).unwrap();
    assert_eq!(closed(&room.ports), [18080]);
    fs::remove_file(&spared).unwrap();
    begin(&room, &time).unwrap();
    assert_eq!(closed(&room.ports), NOTHING);
    assert!(!spared.exists());

    room.ports.is_deaf.store(false, Ordering::SeqCst);
    fs::create_dir(&spared).unwrap();
    let mut keeper = begin(&room, &time).unwrap();
    assert_eq!(closed(&room.ports), [18080]);
    room.ports.busy.lock().unwrap().clear();
    keeper.pass();
    time.pass(HALF_A_MINUTE);
    keeper.pass();
    assert_eq!(room.fake.world().running(), [OLD]);
    assert_eq!(closed(&room.ports), NOTHING);
}

#[test]
fn a_record_that_cannot_be_read_keeps_its_own_port_and_no_other_one() {
    let room = shop();
    let removed = own(&room);
    let broken = beside(&room, 2, "broken", 18081);
    let falling = beside(&room, 3, "falling", 18082);
    let server = room.server();
    assert_eq!(key(server.remove(&asked(removal(4, &removed)))), "yes");
    assert_eq!(key(server.stop(&asked(about(5, &broken)))), "yes");
    boot(&room, "one");
    let time = Time::default();
    let mut keeper = begin(&room, &time).unwrap();
    fs::write(room.state().join("containers/2.json"), "{").unwrap();
    for (runs, minutes, expected) in [
        (true, 0, vec![18080, 18081]),
        (false, 0, vec![18080, 18081, 18082]),
        (true, 11, vec![18081]),
        (false, 0, vec![18081, 18082]),
    ] {
        run(&room, &falling, runs);
        time.pass(Duration::from_secs(minutes * 60));
        keeper.pass();
        assert_eq!(closed(&room.ports), expected);
    }
}

#[test]
fn the_first_pass_is_not_over_while_a_record_cannot_be_read() {
    let room = shop();
    let id = own(&room);
    beside(&room, 2, "broken", 18081);
    assert_eq!(key(room.server().stop(&asked(about(3, &id)))), "yes");
    boot(&room, "one");
    let record = room.state().join("containers/2.json");
    let whole = fs::read(&record).unwrap();
    let spared = room.state().join("spared.json");
    fs::remove_file(&spared).unwrap();
    *room.ports.busy.lock().unwrap() = vec![listens("127.0.0.1", 18080)];
    let time = Time::default();
    for (content, is_over) in [("{".as_bytes(), false), (whole.as_slice(), true)] {
        fs::write(&record, content).unwrap();
        begin(&room, &time).unwrap();
        assert_eq!(closed(&room.ports), NOTHING);
        assert_eq!(spared.exists(), is_over);
    }
}

fn put_a_range_beside(room: &Room, id: &ContainerId) -> String {
    let mut world = room.fake.world();
    let (far, mut other) = ("d".repeat(64), world.containers[id.as_str()].clone());
    other["Id"] = json!(far);
    other["Name"] = json!("other");
    other["Config"]["Labels"] = json!({});
    other["NetworkSettings"]["Ports"] = json!({
        "79/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "18079" }],
        "80/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "18080" }],
    });
    world.containers.insert(far.clone(), other);
    far
}

#[test]
fn a_foreign_container_keeps_the_whole_range_of_which_podman_lists_the_first_port() {
    let room = shop_on_podman();
    let id = own(&room);
    let far = put_a_range_beside(&room, &id);
    assert_eq!(key(room.server().stop(&asked(about(2, &id)))), "yes");
    assert_eq!(closed(&room.ports), NOTHING);

    boot(&room, "one");
    let time = Time::default();
    let spared = room.state().join("spared.json");
    fs::remove_file(&spared).unwrap();
    room.fake.world().silent = Some(format!("libpod/containers/{far}/json"));
    begin(&room, &time).unwrap();
    assert_eq!(closed(&room.ports), NOTHING);
    assert!(!spared.exists());
    room.fake.world().silent = None;

    fs::write(room.state().join("containers/1.json"), "{").unwrap();
    *room.ports.closed.lock().unwrap() = vec![listens("127.0.0.1", 18080)];
    begin(&room, &time).unwrap();
    assert_eq!(closed(&room.ports), NOTHING);
}
