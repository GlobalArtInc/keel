use std::time::{Duration, SystemTime};

use keel_containers_agent::{
    Adopt, Outcome, Progress, Recreate, Refused, Server, UpdateRevert, UpdateStart,
};
use keel_containers_rules::names::{ContainerId, OperationId};
use serde_json::json;

use super::fake::{Cut, DIGESTS, image_id, mounted, set_running};
use super::{Room, asked, id, op, own, plain, shop, spec};

const OLD: &str = "magazine-01jfz3qk5v8n2m4r6t7w9xy001";

fn finish(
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

fn update(server: &Server, number: usize, id: &ContainerId) -> Result<Outcome, Refused> {
    let request: UpdateStart = asked(json!({ "op": op(number), "id": id, "digest": DIGESTS[1] }));
    finish(server, &op(number), server.update_start(&request))
}

fn new_id(outcome: Outcome) -> ContainerId {
    match outcome {
        Outcome::Done(done) => done.id.unwrap(),
        Outcome::Failed(failure) => panic!("{failure:?}"),
    }
}

fn failed(outcome: Outcome) -> String {
    match outcome {
        Outcome::Done(done) => panic!("{done:?}"),
        Outcome::Failed(failure) => failure.key().to_owned(),
    }
}

fn only_running(room: &Room) -> String {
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

fn cut(room: &Room, after: usize, performed: bool) {
    room.fake.world().cut = Some(Cut {
        after,
        performed,
        has_come: false,
    });
}

fn cut_has_come(room: &Room) -> bool {
    room.fake.world().cut.take().unwrap().has_come
}

#[test]
fn an_update_keeps_the_old_container_and_a_return_brings_it_back() {
    let room = shop();
    let old = own(&room);
    let server = room.server();
    let new = new_id(update(&server, 2, &old).unwrap());
    assert_eq!(only_running(&room), "magazine-01jfz3qk5v8n2m4r6t7w9xy002");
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
    spec["volumes"] = json!([{ "name": "data", "target": "/data" }]);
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
    let new = new_id(finish(&server, &op(2), begun).unwrap());
    assert_eq!(only_running(&room), "blog-01jfz3qk5v8n2m4r6t7w9xy002");
    assert_eq!(
        room.fake.world().id_of("blog-01jfz3qk5v8n2m4r6t7w9xy002"),
        new.as_str()
    );
    assert_eq!(room.fake.world().containers.len(), 1);
    let volumes = server.volume_list().unwrap();
    assert!(
        volumes
            .iter()
            .any(|volume| volume.name == "data" && volume.is_ours)
    );
}
