use std::sync::mpsc::channel;
use std::time::{Duration, SystemTime};

use keel_containers_agent::{
    Adopt, Create, Outcome, Progress, Recreate, Refused, Server, Step, UpdateRevert, UpdateStart,
    Want,
};
use keel_containers_rules::names::{ContainerId, OperationId};
use keel_containers_rules::ports::{Protocol, Taken};
use serde_json::{Value, json};

use super::change::stands_at;
use super::fake::{Cut, DIGESTS, bare_name, image_id, mounted, set_running};
use super::{
    Room, STACKS, alone, asked, create, id, key, listens, op, own, plain, shop, shop_on_podman,
    spec,
};

pub(super) const OLD: &str = "magazine-01jfz3qk5v8n2m4r6t7w9xy001";
pub(super) const NEW: &str = "magazine-01jfz3qk5v8n2m4r6t7w9xy002";

pub(super) fn finish(
    server: &Server,
    op: &OperationId,
    begun: Result<Progress, Refused>,
) -> Result<Outcome, Refused> {
    let mut progress = begun?;
    for minute in 2..32 {
        if let Progress::Finished(outcome) = progress {
            return Ok(outcome);
        }
        let now = SystemTime::now() + Duration::from_secs(minute * 60);
        progress = server.advance(op, now)?;
    }
    panic!("the change never ends: {progress:?}");
}

pub(super) fn update(server: &Server, number: usize, id: &ContainerId) -> Result<Outcome, Refused> {
    let request: UpdateStart = asked(json!({ "op": op(number), "id": id, "digest": DIGESTS[1] }));
    finish(server, &op(number), server.update_start(&request))
}

pub(super) fn new_id(outcome: Outcome) -> ContainerId {
    match outcome {
        Outcome::Done(done) => done.id.unwrap(),
        Outcome::Failed(failure) => panic!("{failure:?}"),
    }
}

pub(super) fn failed(outcome: Outcome) -> String {
    match outcome {
        Outcome::Done(done) => panic!("{done:?}"),
        Outcome::Failed(failure) => failure.key().to_owned(),
    }
}

pub(super) fn only_running(room: &Room) -> String {
    let running = room.fake.world().running();
    assert_eq!(running.len(), 1, "{running:?}");
    let listed = room.server().list().unwrap();
    assert!(listed.missing.is_empty(), "{:?}", listed.missing);
    for one in &listed.containers {
        let record = one.record.as_ref().unwrap_or_else(|| panic!("{one:?}"));
        assert_eq!(record.operation, None);
    }
    running[0].clone()
}

pub(super) fn cut(room: &Room, after: usize, performed: bool) {
    room.fake.world().cut = Some(Cut {
        after,
        performed,
        has_come: false,
    });
}

pub(super) fn cut_at_the_stop(room: &Room) {
    let fake = room.fake.clone();
    let die = move || {
        fake.world().cut = Some(Cut {
            after: 0,
            performed: false,
            has_come: false,
        });
    };
    room.fake.world().on_call = Some(("/stop", Box::new(die)));
}

pub(super) fn cut_has_come(room: &Room) -> bool {
    room.fake.world().cut.take().unwrap().has_come
}

#[test]
fn an_update_keeps_the_old_container_and_a_return_brings_it_back() {
    let room = shop();
    let old = own(&room);
    let server = room.server();
    let new = new_id(update(&server, 2, &old).unwrap());
    assert_eq!(only_running(&room), NEW);
    assert_eq!(room.fake.world().containers.len(), 2);
    let request: UpdateRevert = asked(json!({ "op": op(3), "id": new }));
    let begun = server.update_revert(&request);
    assert_eq!(new_id(finish(&server, &op(3), begun).unwrap()), old);
    assert!(room.fake.world().is_running(old.as_str()));
    only_running(&room);
    let third = new_id(update(&server, 4, &old).unwrap());
    assert!(room.fake.world().is_running(third.as_str()));
    assert_eq!(room.fake.world().containers.len(), 2);
    only_running(&room);
    let remove = json!({ "op": op(5), "container": { "id": old } });
    assert_eq!(key(server.remove(&asked(remove))), "yes");
    assert_eq!(room.fake.world().containers.len(), 1);
    only_running(&room);
}

fn standing_alone(number: usize, aliases: &[&str]) -> Create {
    let mut spec = plain("magazine");
    spec["networks"] = json!([{ "name": "shop", "aliases": aliases }]);
    asked(json!({ "op": op(number), "spec": spec, "start": true }))
}

fn aliases_of(room: &Room, id: &ContainerId) -> Vec<String> {
    let world = room.fake.world();
    let inspect = &world.containers[id.as_str()];
    let aliases = inspect["NetworkSettings"]["Networks"]["shop"]["Aliases"].as_array();
    let aliases = aliases.unwrap().iter().filter_map(Value::as_str);
    let is_given = |alias: &&str| !id.as_str().starts_with(*alias);
    aliases.filter(is_given).map(str::to_owned).collect()
}

fn in_the_shop(room: &Room, name: &str, list: &str, names: &[&str]) {
    let mut world = room.fake.world();
    let mut networks = json!({ "shop": { "NetworkID": world.networks["shop"] } });
    networks["shop"][list] = json!(names);
    world.put(name, |inspect| {
        inspect["HostConfig"]["NetworkMode"] = json!("shop");
        inspect["NetworkSettings"]["Networks"] = networks;
    });
}

#[test]
fn an_update_gives_a_container_without_a_stack_its_name_in_the_network() {
    for room in [shop(), shop_on_podman()] {
        let server = room.server();
        let first = server.create(&standing_alone(1, &[])).unwrap().id.unwrap();
        assert!(aliases_of(&room, &first).is_empty());
        only_running(&room);
        let second = new_id(update(&server, 2, &first).unwrap());
        assert_eq!(aliases_of(&room, &second), ["magazine"]);
        let detail = server.get(&asked(json!({ "id": second }))).unwrap();
        assert_eq!(
            detail.spec.unwrap().networks[0].aliases[0].as_str(),
            "magazine"
        );
        let request: UpdateRevert = asked(json!({ "op": op(3), "id": second }));
        let begun = server.update_revert(&request);
        assert_eq!(new_id(finish(&server, &op(3), begun).unwrap()), first);
        assert!(aliases_of(&room, &first).is_empty());

        let mut spec = plain("magazine");
        spec["networks"] = json!([{ "name": "shop" }]);
        let request: Recreate = asked(json!({ "op": op(4), "id": first, "spec": spec }));
        let begun = server.recreate(&request);
        let changed = new_id(finish(&server, &op(4), begun).unwrap());
        assert_eq!(aliases_of(&room, &changed), ["magazine"]);
        only_running(&room);
    }
}

#[test]
fn an_update_leaves_the_names_of_a_stack_alone() {
    let room = shop();
    let old = own(&room);
    let new = new_id(update(&room.server(), 2, &old).unwrap());
    assert_eq!(aliases_of(&room, &new), ["blog"]);
}

#[test]
fn a_name_another_container_has_in_the_network_refuses_a_creation_and_not_an_update() {
    for (name, list, called) in [
        ("shop-magazine-1", "Aliases", "Magazine"),
        ("shop-magazine-1", "DNSNames", "magazine"),
        ("magazine", "Aliases", "blog"),
    ] {
        let room = shop();
        let server = room.server();
        let old = server.create(&standing_alone(1, &[])).unwrap().id.unwrap();
        in_the_shop(&room, name, list, &[called]);
        let refused = server
            .create(&standing_alone(2, &["magazine"]))
            .unwrap_err();
        let refusal = &refused.refusals()[0];
        assert_eq!(refusal.key, "containers.refusal.name_taken");
        assert_eq!(refusal.field, "name");
        assert_eq!(refusal.params["name"], "magazine");
        assert_eq!(refusal.params["network"], "shop");
        assert_eq!(room.fake.world().containers.len(), 2);
        let new = new_id(update(&server, 3, &old).unwrap());
        assert!(aliases_of(&room, &new).is_empty());
        assert!(room.fake.world().is_running(new.as_str()));
    }
    let room = shop();
    let server = room.server();
    in_the_shop(&room, "blog", "DNSNames", &["blog"]);
    let made = server.create(&standing_alone(1, &["magazine"])).unwrap();
    assert_eq!(aliases_of(&room, &made.id.unwrap()), ["magazine"]);
}

#[test]
fn an_update_in_a_network_of_podman_without_names_goes_on_without_one() {
    let room = shop_on_podman();
    let server = room.server();
    let old = server.create(&standing_alone(1, &[])).unwrap().id.unwrap();
    room.fake.world().without_names = true;
    let new = new_id(update(&server, 2, &old).unwrap());
    assert!(aliases_of(&room, &new).is_empty());
}

#[test]
fn a_stop_that_waited_for_an_update_stops_neither_version_by_the_former_number() {
    let room = shop();
    let old = own(&room);
    let server = room.server();
    let new = new_id(update(&server, 2, &old).unwrap());
    let stop = |number, id| server.stop(&asked(json!({ "op": op(number), "id": id })));
    let wanted = || {
        let listed = server.list().unwrap();
        let mut records = listed.containers.into_iter().filter_map(|one| one.record);
        records.next().unwrap().want
    };
    assert_eq!(key(stop(3, &old)), "failed.previous_container");
    assert_eq!(only_running(&room), NEW);
    assert_eq!(wanted(), Want::Running);
    assert_eq!(key(stop(4, &new)), "yes");
    assert!(room.fake.world().running().is_empty());
    assert_eq!(wanted(), Want::Stopped);
}

#[test]
fn an_update_cut_at_any_call_of_the_engine_is_ended_by_another_process() {
    for performed in [false, true] {
        for after in 0.. {
            assert!(after < 400, "the update never ends");
            let room = shop();
            let first = own(&room);
            let second = new_id(update(&room.server(), 2, &first).unwrap());
            cut(&room, after, performed);
            let answer = update(&room.server(), 3, &second);
            if !cut_has_come(&room) {
                new_id(answer.unwrap());
                break;
            }
            let third = new_id(update(&room.server(), 3, &second).unwrap());
            let place = format!("cut after {after}, performed: {performed}");
            let world = room.fake.world();
            assert!(world.is_running(third.as_str()), "{place}");
            assert!(world.containers.contains_key(second.as_str()), "{place}");
            assert_eq!(world.containers.len(), 2, "{place}");
            drop(world);
            only_running(&room);
        }
    }
}

#[test]
fn an_update_that_does_not_come_up_leaves_the_old_container_as_it_was() {
    let room = shop();
    let old = own(&room);
    room.fake.world().crashing = Some(image_id(1));
    let server = room.server();
    let refused = failed(update(&server, 2, &old).unwrap());
    assert_eq!(refused, "containers.failed.exited");
    assert_eq!(only_running(&room), OLD);
    assert_eq!(room.fake.world().names(), [OLD]);
    room.fake.world().crashing = None;
    new_id(update(&server, 3, &old).unwrap());
}

#[test]
fn the_old_container_stays_down_until_the_new_one_is_stopped_and_gone() {
    let room = shop();
    let old = own(&room);
    let server = room.server();
    let mut spec = spec();
    spec["health"] = json!({ "test": ["CMD", "true"] });
    let request: Recreate = asked(json!({ "op": op(2), "id": old, "spec": spec }));
    let begun = server.recreate(&request).unwrap();
    assert_eq!(begun, Progress::Going { step: Step::Check });
    {
        let mut world = room.fake.world();
        let new = world.id_of(NEW);
        let state = &mut world.containers.get_mut(&new).unwrap()["State"];
        state["Health"] = json!({ "Status": "unhealthy" });
        world.refusing = Some(("stop", NEW.to_owned()));
    }
    let advance = || server.advance(&op(2), SystemTime::now());
    let stuck = || {
        let why = server.update_state(&op(2)).unwrap().stuck;
        why.map(|why| why.key().to_owned())
    };
    let refused = Some("containers.failed.engine_refused".to_owned());
    let step = Step::UndoStop;
    assert_eq!(advance().unwrap(), Progress::Going { step });
    assert_eq!(stuck(), None);
    for _ in 0..2 {
        assert_eq!(key(advance()), "failed.new_left");
        assert_eq!(stuck().as_deref(), Some("containers.failed.new_left"));
        assert_eq!(room.fake.world().running(), [NEW]);
        assert!(room.ports.closed.lock().unwrap().is_empty());
    }
    room.fake.world().refusing = Some(("remove", NEW.to_owned()));
    let step = Step::UndoRemove;
    assert_eq!(advance().unwrap(), Progress::Going { step });
    assert_eq!(stuck(), None);
    assert_eq!(key(advance()), "failed.engine_refused");
    assert_eq!(stuck(), refused);
    server.settle().unwrap();
    assert!(room.fake.world().running().is_empty());
    assert_eq!(server.unfinished_changes().unwrap(), [op(2)]);
    room.fake.world().refusing = None;
    let refused = failed(finish(&server, &op(2), advance()).unwrap());
    assert_eq!(refused, "containers.failed.unhealthy");
    assert_eq!(stuck(), None);
    assert_eq!(only_running(&room), OLD);
    assert_eq!(room.fake.world().names(), [OLD]);
}

#[test]
fn a_new_container_somebody_paused_is_resumed_and_stopped_on_the_way_back() {
    let room = shop_on_podman();
    let old = own(&room);
    let server = room.server();
    let request: UpdateStart = asked(json!({ "op": op(2), "id": old, "digest": DIGESTS[1] }));
    let begun = server.update_start(&request).unwrap();
    assert_eq!(begun, Progress::Going { step: Step::Check });
    {
        let mut world = room.fake.world();
        let new = world.id_of(NEW);
        let state = &mut world.containers.get_mut(&new).unwrap()["State"];
        state["Running"] = json!(false);
        state["Paused"] = json!(true);
        state["Status"] = json!("paused");
    }
    let refused = failed(finish(&server, &op(2), Ok(begun)).unwrap());
    assert_eq!(refused, "containers.failed.exited");
    assert_eq!(only_running(&room), OLD);
    assert_eq!(room.fake.world().names(), [OLD]);
}

#[test]
fn a_way_back_to_a_container_that_cannot_start_is_refused_before_anything_stops() {
    let room = shop();
    let at = |site: &str| -> Server {
        room.server_with(json!({
            "engine": "docker", "site_address": site, "panel_addresses": ["10.20.0.1"],
        }))
    };
    let first = at("10.20.0.5").create(&create(1)).unwrap().id.unwrap();
    let server = at("10.20.0.6");
    let second = new_id(update(&server, 2, &first).unwrap());
    let refused = |number: usize| {
        room.fake.calls();
        let request: UpdateRevert = asked(json!({ "op": op(number), "id": second }));
        let refused = server.update_revert(&request).unwrap_err();
        assert!(room.fake.calls().is_empty());
        assert_eq!(only_running(&room), NEW);
        refused.key().to_owned()
    };
    assert_eq!(refused(3), "containers.failed.address_changed");
    room.fake.world().networks.remove("shop");
    assert_eq!(refused(4), "containers.failed.network_gone");
}

pub(super) fn hold_beside(room: &Room, own: &[Taken], others: &[Taken]) {
    *room.ports.busy.lock().unwrap() = [own, others].concat();
    let (busy, left) = (room.ports.busy.clone(), others.to_vec());
    let let_go = move || {
        *busy.lock().unwrap() = left;
    };
    room.fake.world().on_call = Some(("/stop", Box::new(let_go)));
}

#[test]
fn a_listener_on_another_address_stops_a_replacement_only_when_it_is_in_the_way() {
    for room in [shop(), shop_on_podman()] {
        let server = room.server();
        let mut current = own(&room);
        let mine = [listens("127.0.0.1", 18080)];
        let beside = ["192.0.2.10", "::1"].map(|address| listens(address, 18080));
        for (number, others) in [(2, &beside[..0]), (3, &beside[..])] {
            hold_beside(&room, &mine, others);
            current = new_id(update(&server, number, &current).unwrap());
            assert!(room.fake.world().is_running(current.as_str()));
        }
        only_running(&room);
        room.fake.calls();
        let mut moved = spec();
        moved["ports"][0]["server_port"] = json!(18081);
        for (number, address) in [(4, "::"), (7, "0.0.0.0")] {
            hold_beside(&room, &mine, &[listens(address, 18080)]);
            let again = json!({ "op": op(number), "id": current, "digest": DIGESTS[1] });
            let revert = json!({ "op": op(number + 1), "id": current });
            for begun in [
                server.update_start(&asked(again)),
                server.update_revert(&asked(revert)),
            ] {
                let refused = begun.unwrap_err();
                assert_eq!(refused.refusals()[0].key, "containers.refusal.port_taken");
            }
            let elsewhere = json!({ "op": op(number + 2), "id": current, "spec": moved });
            let refused = server.recreate(&asked(elsewhere)).unwrap_err();
            assert_eq!(refused.key(), "containers.failed.port_taken");
            assert_eq!(refused.params()["port"], "18080");
            assert!(room.fake.calls().is_empty(), "{address}");
            assert!(room.fake.world().is_running(current.as_str()));
        }
    }
}

#[test]
fn a_udp_port_and_an_ipv6_address_are_told_from_their_neighbours() {
    for room in [shop(), shop_on_podman()] {
        let server = room.server();
        let port = |address: &str, protocol: &str| {
            json!({
                "address": address, "server_port": 18080, "container_port": 80,
                "protocol": protocol,
            })
        };
        let mut spec = spec();
        spec["ports"] = json!([port("127.0.0.1", "udp"), port("::1", "tcp")]);
        let request = json!({ "op": op(1), "spec": spec, "start": true });
        let old = server.create(&asked(request)).unwrap().id.unwrap();
        let udp = |address: &str| Taken {
            protocol: Protocol::Udp,
            ..listens(address, 18080)
        };
        let mine = [udp("127.0.0.1"), listens("::1", 18080)];
        hold_beside(&room, &mine, &[udp("0.0.0.0")]);
        let refused = update(&server, 2, &old).unwrap_err();
        let refusal = &refused.refusals()[0];
        assert_eq!(refusal.key, "containers.refusal.port_taken");
        assert_eq!(refusal.params["protocol"], "udp");
        let beside = [udp("192.0.2.10"), listens("0.0.0.0", 18080)];
        hold_beside(&room, &mine, &beside);
        new_id(update(&server, 3, &old).unwrap());
        only_running(&room);
    }
}

#[test]
fn two_containers_have_the_same_number_on_different_addresses() {
    for room in [shop(), shop_on_podman()] {
        stands_at(&room, &["192.0.2.10"]);
        let server = room.server();
        let made = |number, name: &str, address: &str| {
            let mut spec = plain(name);
            spec["networks"] = json!([{ "name": "shop" }]);
            spec["ports"] = json!([{
                "address": address, "server_port": 18080, "container_port": 80, "protocol": "tcp",
            }]);
            let request = json!({ "op": op(number), "spec": spec, "start": true });
            server.create(&asked(request)).unwrap().id.unwrap()
        };
        let places = ["127.0.0.1", "192.0.2.10"].map(|address| listens(address, 18080));
        let first = made(1, "magazine", "127.0.0.1");
        *room.ports.busy.lock().unwrap() = places[..1].to_vec();
        let second = made(2, "blog", "192.0.2.10");
        hold_beside(&room, &places[..1], &places[1..]);
        let new = new_id(update(&server, 3, &first).unwrap());
        let world = room.fake.world();
        assert_eq!(world.running().len(), 2);
        assert!(world.is_running(new.as_str()) && world.is_running(second.as_str()));
    }
}

#[test]
fn a_port_taken_before_the_service_comes_back_leaves_the_old_container_running() {
    let room = shop();
    let old = own(&room);
    cut_at_the_stop(&room);
    update(&room.server(), 2, &old).unwrap_err();
    assert!(cut_has_come(&room));
    let listening = ["127.0.0.1", "::"].map(|address| listens(address, 18080));
    *room.ports.busy.lock().unwrap() = listening.to_vec();
    room.fake.calls();
    let server = room.server();
    server.recover(SystemTime::now()).unwrap();
    let begun = server.advance(&op(2), SystemTime::now());
    let refused = failed(finish(&server, &op(2), begun).unwrap());
    assert_eq!(refused, "containers.failed.port_taken");
    assert!(room.fake.calls().is_empty());
    assert_eq!(only_running(&room), OLD);
}

fn leave_prepared_at_the_start(room: &Room, id: &ContainerId) {
    let (fake, busy, held) = (room.fake.clone(), room.ports.busy.clone(), id.clone());
    let prepare = move || {
        let mut world = fake.world();
        let inspect = world.containers.get_mut(held.as_str()).unwrap();
        inspect["State"]["Status"] = json!("initialized");
        busy.lock().unwrap().push(listens("127.0.0.1", 18080));
        if !world.keeps_prepared {
            let let_go = move || busy.lock().unwrap().clear();
            world.on_call = Some(("/stop", Box::new(let_go)));
        }
    };
    let mut world = room.fake.world();
    let name = bare_name(&world.containers[id.as_str()]).to_owned();
    world.refusing = Some(("start", name));
    world.on_call = Some(("/start", Box::new(prepare)));
}

#[test]
fn a_previous_container_podman_only_prepared_lets_its_ports_go() {
    let room = shop_on_podman();
    let server = room.server();
    let old = own(&room);
    let new = new_id(update(&server, 2, &old).unwrap());
    let revert = |number| {
        let request: UpdateRevert = asked(json!({ "op": op(number), "id": new }));
        finish(&server, &op(number), server.update_revert(&request))
    };
    leave_prepared_at_the_start(&room, &old);
    let refused = failed(revert(3).unwrap());
    assert_eq!(refused, "containers.failed.engine_refused");
    assert_eq!(only_running(&room), NEW);

    let stop = json!({ "op": op(4), "id": new });
    server.stop(&asked(stop)).unwrap();
    {
        let mut world = room.fake.world();
        world.refusing = None;
        let inspect = world.containers.get_mut(old.as_str()).unwrap();
        inspect["State"]["Status"] = json!("initialized");
    }
    *room.ports.busy.lock().unwrap() = vec![listens("127.0.0.1", 18080)];
    assert_eq!(new_id(revert(5).unwrap()), old);
    only_running(&room);
}

#[test]
fn a_prepared_container_is_stopped_again_until_the_outcome_of_its_stop_is_known() {
    let room = shop_on_podman();
    let server = room.server();
    let old = own(&room);
    let new = new_id(update(&server, 2, &old).unwrap());
    {
        let mut world = room.fake.world();
        world.keeps_prepared = true;
        world.silent = Some(format!("containers/{old}/stop"));
    }
    leave_prepared_at_the_start(&room, &old);
    let request: UpdateRevert = asked(json!({ "op": op(3), "id": new }));
    let step = Step::UndoStop;
    let begun = server.update_revert(&request).unwrap();
    assert_eq!(begun, Progress::Going { step });
    for _ in 0..2 {
        let refused = server.advance(&op(3), SystemTime::now()).unwrap_err();
        assert!(refused.is_passing(), "{refused}");
        let state = server.update_state(&op(3)).unwrap();
        assert_eq!(state.step.as_deref(), Some("undo-stop"));
        assert!(room.fake.world().running().is_empty());
        for one in server.list().unwrap().containers {
            assert_eq!(one.record.unwrap().operation, Some(op(3)));
        }
    }
    {
        let mut world = room.fake.world();
        world.keeps_prepared = false;
        world.silent = None;
    }
    hold_beside(&room, &[listens("127.0.0.1", 18080)], &[]);
    let begun = server.advance(&op(3), SystemTime::now());
    let refused = failed(finish(&server, &op(3), begun).unwrap());
    assert_eq!(refused, "containers.failed.engine_refused");
    assert_eq!(only_running(&room), NEW);
}

#[test]
fn a_return_ends_with_an_error_when_the_previous_container_keeps_its_ports() {
    for (port, ending, left) in [
        (18081, "containers.failed.engine_refused", vec![NEW]),
        (18080, "containers.failed.not_returned", vec![]),
    ] {
        let room = shop_on_podman();
        let server = room.server();
        let old = own(&room);
        let mut spec = spec();
        spec["ports"][0]["server_port"] = json!(port);
        let request: Recreate = asked(json!({ "op": op(2), "id": old, "spec": spec }));
        let new = new_id(finish(&server, &op(2), server.recreate(&request)).unwrap());
        room.fake.world().keeps_prepared = true;
        leave_prepared_at_the_start(&room, &old);
        let request: UpdateRevert = asked(json!({ "op": op(3), "id": new }));
        let begun = server.update_revert(&request);
        let refused = failed(finish(&server, &op(3), begun).unwrap());
        assert_eq!(refused, ending);
        assert_eq!(room.fake.world().running(), left);
    }
}

#[test]
fn a_container_the_engine_opens_on_every_address_is_not_in_its_own_way() {
    let at = |address: &str| json!({ "HostIp": address, "HostPort": "18080" });
    for places in [json!([at("0.0.0.0"), at("::")]), json!([at("")])] {
        let room = shop();
        let old = own(&room);
        {
            let mut world = room.fake.world();
            let inspect = world.containers.get_mut(old.as_str()).unwrap();
            inspect["NetworkSettings"]["Ports"]["80/tcp"] = places;
        }
        let mine = ["0.0.0.0", "::"].map(|address| listens(address, 18080));
        hold_beside(&room, &mine, &[]);
        new_id(update(&room.server(), 2, &old).unwrap());
        assert_eq!(only_running(&room), NEW);
    }
}

#[test]
fn a_container_podman_only_prepared_gives_its_ports_to_the_new_one() {
    let room = shop_on_podman();
    let server = room.server();
    let request = Create {
        start: false,
        ..create(1)
    };
    let old = server.create(&request).unwrap().id.unwrap();
    room.fake.world().refusing = Some(("start", NEW.to_owned()));
    let Outcome::Failed(failure) = update(&server, 2, &old).unwrap() else {
        panic!("a container that does not start is an update");
    };
    assert_eq!(failure.params()["message"], "start is not done");
    assert!(room.fake.world().running().is_empty());
    assert_eq!(room.fake.world().names(), [OLD]);

    let again = Create {
        start: false,
        ..create(3)
    };
    room.server()
        .remove(&asked(json!({ "op": op(4), "container": { "id": old } })))
        .unwrap();
    let old = server.create(&again).unwrap().id.unwrap();
    let new = new_id(update(&server, 5, &old).unwrap());
    assert!(room.fake.world().is_running(new.as_str()));
    let revert: UpdateRevert = asked(json!({ "op": op(6), "id": new }));
    let returned = finish(&server, &op(6), server.update_revert(&revert));
    assert_eq!(new_id(returned.unwrap()), old);
    only_running(&room);
    assert!(room.fake.world().is_running(old.as_str()));
}

#[test]
fn a_container_that_is_gone_once_it_stops_is_not_taken_over() {
    let room = shop();
    let foreign = room.fake.world().put("blog", |inspect| {
        alone(inspect);
        inspect["HostConfig"]["AutoRemove"] = json!(true);
        set_running(inspect, true, 0);
    });
    let request = json!({ "op": op(1), "id": foreign, "spec": plain("blog") });
    let refused = room.server().adopt(&asked(request)).unwrap_err();
    assert_eq!(refused.key(), "containers.failed.auto_remove");
    assert_eq!(refused.params()["container"], "blog");
    assert!(room.fake.calls().is_empty());
}

#[test]
fn an_operation_somebody_leads_goes_on_for_everybody_else() {
    let room = shop();
    let old = own(&room);
    room.fake.calls();
    let request: Recreate = asked(json!({ "op": op(2), "id": old, "spec": spec() }));
    let (say, heard) = channel();
    let (beside, again) = (room.server(), request.clone());
    let act = move || {
        let late = SystemTime::now() + Duration::from_secs(3600);
        say.send([beside.advance(&op(2), late), beside.recreate(&again)])
            .unwrap();
    };
    room.fake.world().on_call = Some(("/start", Box::new(act)));
    let server = room.server();
    new_id(finish(&server, &op(2), server.recreate(&request)).unwrap());
    for answer in heard.recv().unwrap() {
        assert_eq!(answer.unwrap(), Progress::Going { step: Step::Start });
    }
    let calls = room.fake.calls().into_iter();
    let made = calls.filter(|call| call.ends_with("containers/create"));
    assert_eq!(made.count(), 1);
    assert_eq!(only_running(&room), NEW);
}

#[test]
fn a_volume_that_is_not_a_plain_local_one_is_refused_before_anything_stops() {
    let room = shop();
    let old = own(&room);
    let server = room.server();
    let options = json!({ "type": "nfs", "o": "addr=192.0.2.1", "device": ":/x" });
    for (place, field, value) in [(0, "Driver", json!("nfs")), (1, "Options", options)] {
        {
            let mut world = room.fake.world();
            world.put_volume("pictures");
            world.volumes.get_mut("pictures").unwrap()[field] = value;
            world.calls.clear();
        }
        let mut spec = spec();
        let volumes = spec["volumes"].as_array_mut().unwrap();
        volumes.push(json!({ "name": "pictures", "target": "/pictures" }));
        let request = json!({ "op": op(2 + place), "id": old, "spec": spec });
        let refused = key(server.recreate(&asked(request)));
        assert_eq!(refused, "failed.volume_not_local", "{field}");
        let request = json!({ "op": op(4 + place), "spec": spec });
        let refused = key(server.create(&asked(request)));
        assert_eq!(refused, "failed.volume_not_local", "{field}");
        assert!(room.fake.calls().is_empty(), "{field}");
    }
}

#[test]
fn a_replacement_that_lost_its_secrets_with_its_process_goes_back() {
    let mut ends = [0, 0];
    for after in 0.. {
        assert!(after < 400, "the replacement never ends");
        let room = shop();
        let old = own(&room);
        cut(&room, after, false);
        let mut spec = spec();
        spec["variables"][0]["value"] = json!("staging");
        let request: Recreate = asked(json!({ "op": op(2), "id": old, "spec": spec }));
        let server = room.server();
        let answer = finish(&server, &op(2), server.recreate(&request));
        if !cut_has_come(&room) {
            new_id(answer.unwrap());
            break;
        }
        let server = room.server();
        server.recover(SystemTime::now()).unwrap();
        server.settle().unwrap();
        for op in server.unfinished_changes().unwrap() {
            let begun = server.advance(&op, SystemTime::now());
            match finish(&server, &op, begun).unwrap() {
                Outcome::Done(_) => ends[0] += 1,
                Outcome::Failed(failure) => {
                    assert_eq!(failure.key(), "containers.failed.no_secret");
                    assert_eq!(room.fake.world().names(), [OLD]);
                    ends[1] += 1;
                }
            }
        }
        only_running(&room);
    }
    assert!(ends.iter().all(|count| *count > 0), "{ends:?}");
}

#[test]
fn a_foreign_container_is_replaced_by_an_own_one_over_the_same_volume() {
    let room = shop();
    let foreign = {
        let mut world = room.fake.world();
        world.put_volume("data");
        id(&world.put("blog", |inspect| {
            let data = json!({ "Type": "volume", "Source": "data", "Target": "/data" });
            inspect["Mounts"] = json!([mounted(&data)]);
            set_running(inspect, true, 0);
        }))
    };
    let mut spec = plain("blog");
    spec["volumes"] = json!([
        { "name": "data", "target": "/data" },
        { "name": "content", "target": "/content" },
    ]);
    let request =
        |number| -> Adopt { asked(json!({ "op": op(number), "id": foreign, "spec": spec })) };
    let server = room.server();
    room.fake.world().crashing = Some(image_id(0));
    let begun = server.adopt(&request(1));
    failed(finish(&server, &op(1), begun).unwrap());
    assert_eq!(room.fake.world().running(), ["blog"]);
    assert!(server.list().unwrap().missing.is_empty());

    room.fake.world().crashing = None;
    let begun = server.adopt(&request(2));
    let remove = json!({ "op": op(3), "container": { "id": foreign } });
    assert_eq!(key(server.remove(&asked(remove))), "failed.in_progress");
    let new = new_id(finish(&server, &op(2), begun).unwrap());
    assert_eq!(only_running(&room), "blog-01jfz3qk5v8n2m4r6t7w9xy002");
    assert_eq!(
        room.fake.world().id_of("blog-01jfz3qk5v8n2m4r6t7w9xy002"),
        new.as_str()
    );
    assert_eq!(room.fake.world().containers.len(), 1);
    let volumes = server.volume_list().unwrap().into_iter();
    let ours = volumes.filter(|volume| volume.is_ours);
    let ours: Vec<String> = ours.map(|volume| volume.name).collect();
    assert_eq!(ours, ["data"]);
}

#[test]
fn a_port_in_the_way_refuses_an_adoption_before_the_foreign_container_stops() {
    let room = shop();
    let at = |address: &str| json!({ "HostIp": address, "HostPort": "18080" });
    let foreign = room.fake.world().put("blog", |inspect| {
        inspect["NetworkSettings"]["Ports"]["80/tcp"] = json!([at("192.0.2.10")]);
        set_running(inspect, true, 0);
    });
    let server = room.server();
    let adopt = |number, port: u16| {
        let mut spec = plain("blog");
        spec["networks"] = json!([{ "name": "shop" }]);
        spec["ports"] = json!([{ "server_port": port, "container_port": 80, "protocol": "tcp" }]);
        server.adopt(&asked(
            json!({ "op": op(number), "id": foreign, "spec": spec }),
        ))
    };
    let mine = [listens("192.0.2.10", 18080)];
    hold_beside(&room, &mine, &[listens("127.0.0.1", 18081)]);
    let refused = adopt(1, 18081).unwrap_err();
    assert_eq!(refused.refusals()[0].key, "containers.refusal.port_taken");
    hold_beside(&room, &mine, &[listens("::", 18080)]);
    let refused = adopt(2, 18081).unwrap_err();
    assert_eq!(refused.key(), "containers.failed.port_taken");
    assert_eq!(refused.params()["port"], "18080");
    assert!(room.fake.calls().is_empty());
    assert_eq!(room.fake.world().running(), ["blog"]);

    let every = json!([at("0.0.0.0"), at("::")]);
    let mut world = room.fake.world();
    let inspect = world.containers.get_mut(&foreign).unwrap();
    inspect["NetworkSettings"]["Ports"]["80/tcp"] = every;
    drop(world);
    let mine = ["0.0.0.0", "::"].map(|address| listens(address, 18080));
    hold_beside(&room, &mine, &[]);
    new_id(finish(&server, &op(3), adopt(3, 18080)).unwrap());
    assert_eq!(only_running(&room), "blog-01jfz3qk5v8n2m4r6t7w9xy003");
}

#[test]
fn a_description_that_leaves_a_mount_of_a_foreign_container_behind_is_refused() {
    let room = shop();
    for path in ["blog", "blog/pictures"] {
        room.make(&format!("{STACKS}/{path}"), 0o700);
    }
    let foreign = room.fake.world().put("blog", |inspect| {
        alone(inspect);
        set_running(inspect, true, 0);
        let pictures = format!("{STACKS}/blog/pictures");
        inspect["Mounts"] = json!([
            mounted(&json!({ "Type": "volume", "Source": "content", "Target": "/data" })),
            mounted(&json!({ "Type": "bind", "Source": pictures, "Target": "/pictures" })),
        ]);
    });
    room.fake.calls();
    let server = room.server();
    let shown = server.get(&asked(json!({ "id": foreign }))).unwrap().mounts;
    let folder = json!({ "stack": "blog", "folder": "pictures" });
    assert_eq!((&*shown[0].source, &*shown[0].path), ("content", "/data"));
    assert_eq!(json!(shown[1].folder), folder);

    let volume = |target: &str| json!([{ "name": "content", "target": target }]);
    let folders = json!([{ "source": folder, "target": "/pictures" }]);
    let adopt = |number, volumes: Value, folders: Value| {
        let mut spec = plain("blog");
        (spec["volumes"], spec["folders"]) = (volumes, folders);
        server.adopt(&asked(
            json!({ "op": op(number), "id": foreign, "spec": spec }),
        ))
    };
    for (number, volumes, folders, path) in [
        (1, json!([]), folders.clone(), "/data"),
        (2, volume("/elsewhere"), folders.clone(), "/data"),
        (3, volume("/data"), json!([]), "/pictures"),
    ] {
        let refused = adopt(number, volumes, folders).unwrap_err();
        assert_eq!(refused.key(), "containers.failed.mount_left");
        assert_eq!(refused.params()["path"], path);
    }
    assert!(room.fake.calls().is_empty());
    let begun = adopt(4, volume("/data"), folders);
    new_id(finish(&server, &op(4), begun).unwrap());
}

#[test]
fn a_container_that_ran_when_it_was_taken_over_has_to_go_on_running() {
    let room = shop();
    let foreign = room.fake.world().put("blog", |inspect| {
        alone(inspect);
        set_running(inspect, true, 0);
    });
    let mut spec = plain("blog");
    spec["restart"] = json!("no");
    let server = room.server();
    let request = json!({ "op": op(1), "id": foreign, "spec": spec });
    let begun = server.adopt(&asked(request)).unwrap();
    assert_eq!(begun, Progress::Going { step: Step::Check });
    {
        let mut world = room.fake.world();
        let new = world.id_of("blog-01jfz3qk5v8n2m4r6t7w9xy001");
        set_running(world.containers.get_mut(&new).unwrap(), false, 0);
    }
    let refused = failed(finish(&server, &op(1), Ok(begun)).unwrap());
    assert_eq!(refused, "containers.failed.exited");
    assert_eq!(room.fake.world().running(), ["blog"]);
}

pub(super) const TAKEN: &str = "blog-01jfz3qk5v8n2m4r6t7w9xy001";
pub(super) const PARKED: &str = "blog-previous-01jfz3qk5v8n2m4r6t7w9xy001";

pub(super) fn take_over(room: &Room) -> ContainerId {
    take_over_as(room, "always")
}

fn take_over_as(room: &Room, restart: &str) -> ContainerId {
    let foreign = room.fake.world().put("blog", |inspect| {
        alone(inspect);
        inspect["HostConfig"]["RestartPolicy"] = json!({ "Name": "always" });
        set_running(inspect, true, 0);
    });
    let mut spec = plain("blog");
    spec["restart"] = json!(restart);
    let request = json!({ "op": op(1), "id": foreign, "spec": spec });
    let begun = room.server().adopt(&asked(request)).unwrap();
    assert_eq!(begun, Progress::Going { step: Step::Check });
    assert_eq!(room.fake.world().names(), [TAKEN, PARKED]);
    assert_eq!(room.fake.world().running(), [TAKEN]);
    id(&foreign)
}

pub(super) fn set_state(room: &Room, name: &str, running: bool) {
    let mut world = room.fake.world();
    let id = world.id_of(name);
    set_running(world.containers.get_mut(&id).unwrap(), running, 0);
}

fn is_back_as_it_was(room: &Room, foreign: &ContainerId) {
    let world = room.fake.world();
    assert_eq!(world.names(), ["blog"]);
    assert_eq!(world.running(), ["blog"]);
    let host = &world.containers[foreign.as_str()]["HostConfig"];
    assert_eq!(host["RestartPolicy"]["Name"], "always");
    drop(world);
    assert!(room.server().list().unwrap().missing.is_empty());
}

#[test]
fn a_previous_container_started_during_the_check_gets_its_place_back() {
    for new_runs in [true, false] {
        let room = shop();
        let foreign = take_over(&room);
        set_state(&room, TAKEN, new_runs);
        set_state(&room, PARKED, true);
        room.fake.calls();
        let server = room.server();
        let begun = server.advance(&op(1), SystemTime::now());
        let step = Step::UndoStop;
        assert_eq!(begun.as_ref().unwrap(), &Progress::Going { step });
        let Outcome::Failed(failure) = finish(&server, &op(1), begun).unwrap() else {
            panic!("two containers ran, and the change is done");
        };
        assert_eq!(failure.key(), "containers.failed.previous_runs");
        assert_eq!(failure.params()["container"], "blog");
        let stop = format!("POST containers/{foreign}/stop");
        assert!(!room.fake.calls().contains(&stop));
        is_back_as_it_was(&room, &foreign);
    }
}

#[test]
fn a_new_container_does_not_start_while_the_previous_one_cannot_be_stopped() {
    for (is_refused, why) in [
        (true, "containers.failed.engine_refused"),
        (false, "containers.failed.previous_runs"),
    ] {
        let room = shop();
        let foreign = take_over(&room);
        set_state(&room, TAKEN, false);
        set_state(&room, PARKED, true);
        {
            let mut world = room.fake.world();
            match is_refused {
                true => world.refusing = Some(("stop", PARKED.to_owned())),
                false => world.keeps_running = Some(foreign.to_string()),
            }
            world.calls.clear();
        }
        let server = room.server();
        server.recover(SystemTime::now()).unwrap();
        let begun = server.advance(&op(1), SystemTime::now());
        assert_eq!(failed(finish(&server, &op(1), begun).unwrap()), why);
        let calls = room.fake.calls();
        assert!(calls.contains(&format!("POST containers/{foreign}/stop")));
        assert!(
            !calls.iter().any(|call| call.ends_with("/start")),
            "{calls:?}"
        );
        is_back_as_it_was(&room, &foreign);
    }
}

#[test]
fn a_container_is_taken_over_only_when_the_previous_one_is_gone() {
    let room = shop();
    take_over(&room);
    room.fake.world().refusing = Some(("remove", PARKED.to_owned()));
    let server = room.server();
    let late = SystemTime::now() + Duration::from_secs(120);
    let step = Step::Commit;
    assert_eq!(
        server.advance(&op(1), late).unwrap(),
        Progress::Going { step }
    );
    for comes_back in [false, true] {
        set_state(&room, PARKED, comes_back);
        assert_eq!(key(server.advance(&op(1), late)), "failed.previous_left");
        let state = server.update_state(&op(1)).unwrap();
        assert_eq!(state.step.as_deref(), Some("commit"));
        let why = state.stuck.unwrap();
        assert_eq!(why.key(), "containers.failed.previous_left");
        assert_eq!(why.params()["container"], PARKED);
        assert_eq!(why.params()["why"], "containers.failed.engine_refused");
        assert_eq!(room.fake.world().running(), [TAKEN]);
        assert_eq!(server.unfinished_changes().unwrap(), [op(1)]);
    }
    set_state(&room, PARKED, true);
    room.fake.world().refusing = None;
    new_id(server.advance(&op(1), late).map(ended).unwrap());
    assert_eq!(only_running(&room), TAKEN);
    assert_eq!(room.fake.world().names(), [TAKEN]);
}

fn ended(progress: Progress) -> Outcome {
    match progress {
        Progress::Finished(outcome) => outcome,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_paused_or_a_stopping_container_is_stopped_before_the_new_one_starts() {
    let fails = || Some(("start", NEW.to_owned()));
    for (status, refusing, left) in [
        ("paused", None, NEW),
        ("paused", fails(), OLD),
        ("stopping", None, NEW),
    ] {
        let room = shop_on_podman();
        let old = own(&room);
        {
            let mut world = room.fake.world();
            world.refusing = refusing;
            let state = &mut world.containers.get_mut(old.as_str()).unwrap()["State"];
            state["Running"] = json!(false);
            state["Paused"] = json!(status == "paused");
            state["Status"] = json!(status);
            world.calls.clear();
        }
        update(&room.server(), 2, &old).unwrap();
        let wanted: &[&str] = match status {
            "paused" => &["unpause", "stop"],
            _ => &["stop"],
        };
        let wanted = wanted.iter();
        let wanted: Vec<String> = wanted
            .map(|call| format!("POST containers/{old}/{call}"))
            .collect();
        assert!(room.fake.calls().starts_with(&wanted), "{status}");
        assert_eq!(only_running(&room), left);
    }
}

#[test]
fn a_previous_container_paused_or_stopping_runs_again_after_the_way_back() {
    for (room, status) in [
        (shop(), "paused"),
        (shop_on_podman(), "paused"),
        (shop_on_podman(), "stopping"),
    ] {
        let old = own(&room);
        let server = room.server();
        let request: UpdateStart = asked(json!({ "op": op(2), "id": old, "digest": DIGESTS[1] }));
        let begun = server.update_start(&request).unwrap();
        assert_eq!(begun, Progress::Going { step: Step::Check });
        {
            let mut world = room.fake.world();
            let is_docker = !world.is_podman;
            let state = &mut world.containers.get_mut(old.as_str()).unwrap()["State"];
            state["Running"] = json!(is_docker);
            state["Paused"] = json!(status == "paused");
            state["Status"] = json!(status);
        }
        let refused = failed(finish(&server, &op(2), Ok(begun)).unwrap());
        assert_eq!(refused, "containers.failed.previous_runs");
        assert_eq!(only_running(&room), OLD);
        let world = room.fake.world();
        assert_eq!(world.containers[old.as_str()]["State"]["Paused"], false);
    }
}

#[test]
fn the_previous_container_is_stopped_while_the_new_one_cannot_be() {
    let room = shop();
    let foreign = take_over(&room);
    set_state(&room, PARKED, true);
    room.fake.world().refusing = Some(("stop", TAKEN.to_owned()));
    let server = room.server();
    let advance = || server.advance(&op(1), SystemTime::now());
    let step = Step::UndoStop;
    assert_eq!(advance().unwrap(), Progress::Going { step });
    for _ in 0..2 {
        assert_eq!(key(advance()), "failed.new_left");
        assert_eq!(room.fake.world().running(), [TAKEN]);
        let why = server.update_state(&op(1)).unwrap().stuck.unwrap();
        assert_eq!(why.key(), "containers.failed.new_left");
        assert_eq!(why.params()["container"], TAKEN);
    }
    room.fake.world().refusing = None;
    let refused = failed(finish(&server, &op(1), advance()).unwrap());
    assert_eq!(refused, "containers.failed.previous_runs");
    is_back_as_it_was(&room, &foreign);
}

#[test]
fn a_previous_container_is_removed_only_while_the_new_one_runs_or_has_ended_well() {
    for (restart, code, is_removed) in [("always", 0, false), ("no", 1, false), ("no", 0, true)] {
        let room = shop();
        let foreign = take_over_as(&room, restart);
        let server = room.server();
        let late = SystemTime::now() + Duration::from_secs(120);
        let step = Step::Commit;
        assert_eq!(
            server.advance(&op(1), late).unwrap(),
            Progress::Going { step }
        );
        {
            let mut world = room.fake.world();
            let new = world.id_of(TAKEN);
            set_running(world.containers.get_mut(&new).unwrap(), false, code);
            world.crashing = Some(image_id(0));
        }
        let begun = server.advance(&op(1), late);
        if is_removed {
            new_id(ended(begun.unwrap()));
            assert_eq!(room.fake.world().names(), [TAKEN]);
            continue;
        }
        let step = Step::Start;
        assert_eq!(begun.as_ref().unwrap(), &Progress::Going { step });
        let refused = failed(finish(&server, &op(1), begun).unwrap());
        assert_eq!(refused, "containers.failed.exited");
        is_back_as_it_was(&room, &foreign);
    }
}

#[test]
fn a_new_container_is_never_removed_when_the_previous_one_is_gone() {
    let room = shop();
    take_over(&room);
    {
        let mut world = room.fake.world();
        let former = world.id_of(PARKED);
        world.containers.remove(&former).unwrap();
        let new = world.id_of(TAKEN);
        set_running(world.containers.get_mut(&new).unwrap(), false, 1);
    }
    let server = room.server();
    let begun = server.advance(&op(1), SystemTime::now());
    new_id(finish(&server, &op(1), begun).unwrap());
    assert_eq!(room.fake.world().names(), [TAKEN]);
}
