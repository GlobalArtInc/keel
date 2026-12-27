use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc::channel;
use std::time::SystemTime;

use keel_containers_agent::{Edit, FILE_LIMIT, Interface, Outcome, Refused, Server};
use keel_containers_rules::names::ContainerId;
use serde_json::{Value, json};

use super::fake::DIGESTS;
use super::keeper::{Time, begin, boot};
use super::steps::{
    NEW, OLD, cut, cut_at_the_stop, cut_has_come, failed, finish, hold_beside, new_id, only_running,
};
use super::{Room, SECRET, asked, key, listens, op, shop, shop_on_podman, spec};

const KEY: &str = "a key nobody sees";
const TOKEN: &str = "a token nobody sees";

#[derive(Debug, PartialEq)]
struct Shape {
    ports: Vec<String>,
    files: Vec<String>,
}

fn with_files() -> Value {
    let mut spec = spec();
    spec["files"] = json!([{ "name": "app.conf", "target": "/etc/app.conf" }]);
    spec["secrets"] = json!([{ "name": "key.pem", "target": "/etc/key.pem" }]);
    spec
}

pub(super) fn standing(server: &Server) -> ContainerId {
    let files = json!([
        { "name": "app.conf", "content": "first of them" },
        { "name": "key.pem", "content": KEY, "secret": true },
    ]);
    let request = json!({ "op": op(1), "spec": with_files(), "files": files, "start": true });
    server.create(&asked(request)).unwrap().id.unwrap()
}

fn shape(room: &Room, id: &str) -> Shape {
    let world = room.fake.world();
    let inspect = &world.containers[id];
    let password = json!(format!("PASSWORD={SECRET}"));
    let variables = inspect["Config"]["Env"].as_array().unwrap();
    assert!(variables.contains(&password), "{variables:?}");
    let bindings = inspect["HostConfig"]["PortBindings"].as_object().unwrap();
    let places = bindings
        .values()
        .flat_map(|places| places.as_array().unwrap());
    let mounts = inspect["Mounts"].as_array().unwrap().iter();
    let files = mounts.filter(|mount| mount["Type"] == "bind").map(|mount| {
        let path = mount["Source"].as_str().unwrap().trim_start_matches('/');
        let content = fs::read_to_string(room.base().join(path)).unwrap();
        format!("{} {content}", mount["Destination"].as_str().unwrap())
    });
    Shape {
        ports: places
            .map(|place| place["HostPort"].as_str().unwrap().to_owned())
            .collect(),
        files: files.collect(),
    }
}

pub(super) fn port(number: u16) -> Value {
    json!({ "server_port": number, "container_port": number - 18_000, "protocol": "tcp" })
}

fn file(content: &str) -> Value {
    json!({ "name": "app.conf", "target": "/etc/app.conf", "content": content })
}

fn key_file(content: Option<&str>) -> Value {
    json!({ "name": "key.pem", "target": "/etc/key.pem", "content": content, "secret": true })
}

fn read(server: &Server, id: &ContainerId, name: &str) -> Result<String, Refused> {
    let read = server.file_read(&asked(json!({ "id": id, "name": name })))?;
    assert_eq!(read.size, read.content.as_str().len() as u64);
    Ok(read.content.as_str().to_owned())
}

pub(super) fn change(
    server: &Server,
    number: usize,
    id: &ContainerId,
    mut what: Value,
) -> Result<Outcome, Refused> {
    what["op"] = json!(op(number));
    what["id"] = json!(id);
    let request: Edit = asked(what);
    finish(server, &op(number), server.change(&request))
}

pub(super) fn stands_at(room: &Room, addresses: &[&str]) {
    let found = addresses.iter().map(|address| Interface {
        name: "eth0".to_owned(),
        address: address.parse().unwrap(),
    });
    *room.ports.interfaces.lock().unwrap() = Some(found.collect());
}

fn recreate(
    server: &Server,
    number: usize,
    id: &ContainerId,
    files: &Value,
) -> Result<Outcome, Refused> {
    let request = json!({ "op": op(number), "id": id, "spec": with_files(), "files": files });
    finish(server, &op(number), server.recreate(&asked(request)))
}

#[test]
fn new_ports_leave_the_files_and_the_secrets_as_they_were() {
    for room in [shop(), shop_on_podman()] {
        let server = room.server();
        let old = standing(&server);
        let before = shape(&room, old.as_str());
        let what = json!({ "ports": [port(18081)] });
        let new = new_id(change(&server, 2, &old, what).unwrap());
        assert_eq!(only_running(&room), NEW);
        let after = shape(&room, new.as_str());
        assert_eq!(after.ports, ["18081"]);
        assert_eq!(after.files, before.files);
        let revert = json!({ "op": op(3), "id": new });
        let begun = server.update_revert(&asked(revert));
        assert_eq!(new_id(finish(&server, &op(3), begun).unwrap()), old);
        assert_eq!(shape(&room, old.as_str()), before);
    }
}

#[test]
fn new_files_take_the_place_of_the_whole_list_and_are_told_to_nobody() {
    let room = shop();
    let server = room.server();
    let first = standing(&server);
    let token = json!({
        "name": "token", "target": "/run/token", "content": TOKEN, "secret": true,
    });
    let what = json!({ "files": [file("second of them"), token] });
    let done = change(&server, 2, &first, what.clone()).unwrap();
    let second = new_id(done.clone());
    let after = shape(&room, second.as_str());
    assert_eq!(after.ports, ["18080"]);
    let token = format!("/run/token {TOKEN}");
    assert_eq!(
        after.files,
        ["/etc/app.conf second of them", token.as_str()]
    );
    let record = room.state().join(format!("ops/{}.json", op(2)));
    let record = fs::read_to_string(record).unwrap();
    for text in ["second of them", TOKEN, SECRET] {
        assert!(!record.contains(text), "{record}");
    }

    room.fake.calls();
    assert_eq!(change(&server, 2, &first, what).unwrap(), done);
    let other = change(&server, 2, &first, json!({ "files": [] }));
    assert_eq!(key(other), "failed.other_arguments");
    assert!(room.fake.calls().is_empty());

    let nothing = json!({ "files": [] });
    let third = new_id(change(&server, 3, &second, nothing).unwrap());
    assert!(shape(&room, third.as_str()).files.is_empty());
    let kept = room.kept();
    assert!(!kept.contains("first of them") && !kept.contains(KEY));
    server.recover(SystemTime::now()).unwrap();
    let kept = room.kept();
    assert!(kept.contains("second of them") && kept.contains(TOKEN));
}

#[test]
fn a_file_without_new_content_stays_as_the_container_has_it_and_only_an_open_one_is_read() {
    let room = shop();
    let server = room.server();
    let first = standing(&server);
    let before = shape(&room, first.as_str());
    let beside = json!({
        "op": op(2), "owner": { "container": 1 }, "name": "key.pem", "content": TOKEN,
        "secret": true,
    });
    assert_eq!(key(server.file_put(&asked(beside))), "yes");

    let what = json!({ "files": [file("second of them"), key_file(None)] });
    let second = new_id(change(&server, 3, &first, what).unwrap());
    let kept = format!("/etc/key.pem {KEY}");
    let after = shape(&room, second.as_str()).files;
    assert_eq!(after, ["/etc/app.conf second of them", kept.as_str()]);
    assert_eq!(
        read(&server, &second, "app.conf").unwrap(),
        "second of them"
    );
    let refused = read(&server, &second, "key.pem").unwrap_err();
    assert_eq!(refused.key(), "containers.denied.file_secret");
    assert_eq!(refused.params()["file"], "key.pem");
    let refused = read(&server, &second, "other.conf").unwrap_err();
    let refusal = &refused.refusals()[0];
    assert_eq!(refusal.key, "containers.refusal.file_missing");
    assert_eq!(refusal.field, "name");

    let revert = json!({ "op": op(4), "id": second });
    let begun = server.update_revert(&asked(revert));
    let back = new_id(finish(&server, &op(4), begun).unwrap());
    assert_eq!(shape(&room, back.as_str()), before);
    assert_eq!(read(&server, &back, "app.conf").unwrap(), "first of them");

    let mut hidden = file("");
    hidden["content"] = Value::Null;
    hidden["secret"] = json!(true);
    let what = json!({ "files": [hidden, key_file(None)] });
    let third = new_id(change(&server, 5, &back, what).unwrap());
    assert_eq!(shape(&room, third.as_str()).files, before.files);
    assert_eq!(key(read(&server, &third, "app.conf")), "denied.file_secret");
    {
        let mut world = room.fake.world();
        let inspect = world.containers.get_mut(third.as_str()).unwrap();
        inspect["HostConfig"]["Privileged"] = json!(true);
    }
    assert_eq!(key(read(&server, &third, "app.conf")), "denied.violator");
}

#[test]
fn a_file_that_cannot_stay_as_it_was_is_refused_before_anything_stops() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    room.fake.calls();
    let mut unknown = file("");
    unknown["name"] = json!("other.conf");
    unknown["content"] = Value::Null;
    let what = json!({ "files": [key_file(Some("unwanted")), unknown] });
    let refused = change(&server, 2, &old, what).unwrap_err();
    let refusal = &refused.refusals()[0];
    assert_eq!(refusal.key, "containers.refusal.file_missing");
    assert_eq!(refusal.field, "files[1].name");
    assert_eq!(refusal.params["file"], "other.conf");

    for (number, content) in [(3, None), (4, Some("unwanted"))] {
        let mut open = key_file(content);
        open["secret"] = json!(false);
        let refused = change(&server, number, &old, json!({ "files": [open] })).unwrap_err();
        assert_eq!(refused.key(), "containers.denied.file_secret");
        assert_eq!(refused.params()["file"], "key.pem");
    }

    let shelf = fs::read_dir(room.state().join("files/1")).unwrap();
    let mut paths = shelf.map(|file| file.unwrap().path());
    let place = paths
        .find(|path| fs::read(path).unwrap() == KEY.as_bytes())
        .unwrap();
    let what = || json!({ "files": [file("unwanted"), key_file(None)] });
    fs::remove_file(&place).unwrap();
    let lost = change(&server, 5, &old, what());
    assert_eq!(key(lost), "failed.settings_file");
    fs::write(&place, "changed by hand").unwrap();
    fs::set_permissions(&place, Permissions::from_mode(0o444)).unwrap();
    let changed = change(&server, 6, &old, what());
    assert_eq!(key(changed), "failed.settings_file");
    assert!(room.fake.calls().is_empty());
    assert_eq!(only_running(&room), OLD);
    assert!(!room.kept().contains("unwanted"));
}

#[test]
fn a_file_mounted_as_a_secret_is_not_given_out_even_when_its_record_calls_it_open() {
    let room = shop();
    let server = room.server();
    let files = json!([
        { "name": "app.conf", "content": "first of them" },
        { "name": "key.pem", "content": KEY },
    ]);
    let request = json!({ "op": op(1), "spec": with_files(), "files": files, "start": true });
    let old = server.create(&asked(request)).unwrap().id.unwrap();
    let detail = server.get(&asked(json!({ "id": old }))).unwrap();
    let mut kept = detail.files.iter();
    assert!(kept.any(|file| file.name == "key.pem" && !file.secret));
    room.fake.calls();

    let refused = read(&server, &old, "key.pem").unwrap_err();
    assert_eq!(refused.key(), "containers.denied.file_secret");
    for (number, content) in [(2, None), (3, Some("unwanted"))] {
        let mut open = key_file(content);
        open["secret"] = json!(false);
        let refused = change(&server, number, &old, json!({ "files": [open] }));
        assert_eq!(key(refused), "denied.file_secret");
    }
    assert!(room.fake.calls().is_empty());
    assert_eq!(only_running(&room), OLD);
}

#[test]
fn a_change_that_does_not_come_up_gives_the_old_ports_and_files_back() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    let before = shape(&room, old.as_str());
    room.fake.world().refusing = Some(("start", NEW.to_owned()));
    let what = json!({ "ports": [port(18081)], "files": [file("second of them")] });
    let refused = failed(change(&server, 2, &old, what).unwrap());
    assert_eq!(refused, "containers.failed.engine_refused");
    assert_eq!(only_running(&room), OLD);
    assert_eq!(room.fake.world().names(), [OLD]);
    assert_eq!(shape(&room, old.as_str()), before);
    assert!(!room.kept().contains("second of them"));

    let what = json!({ "ports": [port(18082)] });
    let new = new_id(change(&server, 3, &old, what).unwrap());
    let after = shape(&room, new.as_str());
    assert_eq!(after.ports, ["18082"]);
    assert_eq!(after.files, before.files);
}

#[test]
fn a_wrong_change_is_refused_before_anything_stops() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    let taken = [18080, 18090].map(|port| listens("127.0.0.1", port));
    *room.ports.busy.lock().unwrap() = taken.to_vec();
    room.fake.calls();
    let at = |address: &str| {
        let mut port = port(18081);
        port["address"] = json!(address);
        json!({ "ports": [port] })
    };
    let closed = json!({ "server_port": 1500, "container_port": 80, "protocol": "tcp" });
    let many = (0..65).map(|place| {
        let (name, target) = (format!("file-{place}"), format!("/etc/file-{place}"));
        json!({ "name": name, "target": target, "content": "unwanted" })
    });
    let many: Vec<Value> = many.collect();
    let over = json!({ "name": "a", "target": "/var/lib/content", "content": "unwanted" });
    let cases = [
        (json!({ "ports": [port(18081), port(18081)] }), "port_twice"),
        (json!({ "ports": [closed] }), "port_closed"),
        (at("0.0.0.0"), "port_address"),
        (at("::"), "port_address"),
        (json!({ "ports": [port(18090)] }), "port_taken"),
        (json!({ "files": many }), "too_many"),
        (json!({ "files": [over] }), "target_twice"),
    ];
    for (place, (what, refused)) in cases.into_iter().enumerate() {
        let answer = change(&server, place + 2, &old, what).unwrap_err();
        let refused = format!("containers.refusal.{refused}");
        assert_eq!(answer.refusals()[0].key, refused);
    }
    let nothing = change(&server, 20, &old, json!({}));
    assert_eq!(key(nothing), "denied.no_target");
    let long = "a".repeat(usize::try_from(FILE_LIMIT).unwrap() + 1);
    for (field, value) in [
        ("target", json!("/proc/version")),
        ("target", json!("etc/app.conf")),
        ("name", json!("../app.conf")),
        ("content", json!(long)),
        ("extra", json!(1)),
    ] {
        let mut file = file("unwanted");
        file[field] = value;
        let request = json!({ "op": op(21), "id": old, "files": [file] });
        assert!(serde_json::from_value::<Edit>(request).is_err(), "{field}");
    }
    assert!(room.fake.calls().is_empty());
    assert_eq!(only_running(&room), OLD);
    assert!(!room.kept().contains("unwanted"));
}

#[test]
fn a_listener_beside_the_old_port_stops_a_change_only_when_it_is_in_the_way() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    let mine = [listens("127.0.0.1", 18080)];
    hold_beside(&room, &mine, &[listens("::", 18080)]);
    room.fake.calls();
    let what = json!({ "files": [file("unwanted")] });
    let refused = change(&server, 2, &old, what).unwrap_err();
    assert_eq!(refused.refusals()[0].key, "containers.refusal.port_taken");
    let what = json!({ "ports": [port(18081)] });
    let refused = change(&server, 3, &old, what).unwrap_err();
    assert_eq!(refused.key(), "containers.failed.port_taken");
    assert_eq!(refused.params()["port"], "18080");
    assert!(room.fake.calls().is_empty());
    assert_eq!(only_running(&room), OLD);
    assert!(!room.kept().contains("unwanted"));

    hold_beside(&room, &mine, &[listens("192.0.2.10", 18080)]);
    let what = json!({ "ports": [port(18080), port(18081)] });
    let new = new_id(change(&server, 4, &old, what).unwrap());
    assert_eq!(shape(&room, new.as_str()).ports, ["18080", "18081"]);
}

#[test]
fn a_port_moves_to_another_address_and_back() {
    let room = shop();
    stands_at(&room, &["192.0.2.10"]);
    let server = room.server();
    let mut current = standing(&server);
    let addresses = ["127.0.0.1", "192.0.2.10", "127.0.0.1"];
    for (number, pair) in (2..).zip(addresses.windows(2)) {
        hold_beside(&room, &[listens(pair[0], 18080)], &[]);
        let mut moved = port(18080);
        moved["address"] = json!(pair[1]);
        let what = json!({ "ports": [moved] });
        current = new_id(change(&server, number, &current, what).unwrap());
        let world = room.fake.world();
        let bindings = &world.containers[current.as_str()]["HostConfig"]["PortBindings"];
        assert_eq!(bindings["80/tcp"][0]["HostIp"], pair[1]);
    }
    only_running(&room);
}

#[test]
fn a_port_on_an_address_the_server_has_lost_is_closed_before_anything_else_changes() {
    let room = shop();
    let server = room.server();
    let first = standing(&server);
    let mut open = port(18080);
    open["address"] = json!("192.0.2.10");
    stands_at(&room, &["192.0.2.10"]);
    let what = json!({ "ports": [open] });
    let old = new_id(change(&server, 2, &first, what).unwrap());
    room.fake.calls();

    let more = json!({ "ports": [open, port(18081)] });
    *room.ports.interfaces.lock().unwrap() = None;
    let unread = change(&server, 3, &old, more.clone());
    assert_eq!(key(unread), "failed.addresses");
    stands_at(&room, &["192.0.2.11"]);
    let refused = change(&server, 4, &old, more).unwrap_err();
    assert_eq!(refused.key(), "containers.failed.address_gone");
    assert_eq!(refused.params()["address"], "192.0.2.10");
    assert!(room.fake.calls().is_empty());
    assert_eq!(only_running(&room), NEW);

    let closed = json!({ "ports": [port(18080)] });
    let new = new_id(change(&server, 5, &old, closed).unwrap());
    room.fake.calls();
    let revert = json!({ "op": op(6), "id": new });
    let revert = server.update_revert(&asked(revert));
    assert_eq!(key(revert), "failed.address_gone");
    assert!(room.fake.calls().is_empty());
}

#[test]
fn a_change_of_a_stopped_container_starts_it_whoever_has_its_old_port() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    let stop = json!({ "op": op(2), "id": old });
    assert_eq!(key(server.stop(&asked(stop))), "yes");
    *room.ports.busy.lock().unwrap() = vec![listens("127.0.0.1", 18080)];
    let same = json!({ "files": [] });
    assert_eq!(key(change(&server, 3, &old, same)), "failed.refused");
    assert!(room.fake.world().running().is_empty());
    let what = json!({ "ports": [port(18081)] });
    let new = new_id(change(&server, 4, &old, what).unwrap());
    only_running(&room);
    assert_eq!(shape(&room, new.as_str()).ports, ["18081"]);
}

#[test]
fn a_change_without_its_image_is_refused_before_anything_stops() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    room.fake.world().without_images = true;
    room.fake.calls();
    let what = json!({ "files": [file("unwanted")] });
    assert_eq!(key(change(&server, 2, &old, what)), "failed.no_image");
    assert!(room.fake.calls().is_empty());
    assert_eq!(only_running(&room), OLD);
    assert!(!room.kept().contains("unwanted"));
}

#[test]
fn a_recreate_gives_its_files_to_the_container_only_when_it_has_come_up() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    let (none, before) = (json!([]), shape(&room, old.as_str()).files);
    let new = json!([{ "name": "key.pem", "content": TOKEN, "secret": true }]);
    room.fake.world().refusing = Some(("start", NEW.to_owned()));
    let refused = failed(recreate(&server, 2, &old, &new).unwrap());
    assert_eq!(refused, "containers.failed.engine_refused");
    assert!(!room.kept().contains(TOKEN));
    let mine = [listens("127.0.0.1", 18080)];
    hold_beside(&room, &mine, &[listens("::", 18080)]);
    assert_eq!(key(recreate(&server, 3, &old, &new)), "failed.refused");
    assert!(!room.kept().contains(TOKEN));

    hold_beside(&room, &mine, &[]);
    let second = new_id(recreate(&server, 4, &old, &none).unwrap());
    assert_eq!(shape(&room, second.as_str()).files, before);
    let third = new_id(recreate(&server, 5, &second, &new).unwrap());
    let fourth = new_id(recreate(&server, 6, &third, &none).unwrap());
    let token = format!("/etc/key.pem {TOKEN}");
    let after = shape(&room, fourth.as_str()).files;
    assert_eq!(after, [before[0].as_str(), token.as_str()]);
}

#[test]
fn a_running_container_is_recreated_on_the_new_address_of_the_server() {
    let room = shop();
    let at = |site: &str| -> Server {
        room.server_with(json!({
            "engine": "docker", "site_address": site, "panel_addresses": ["10.20.0.1"],
        }))
    };
    let old = standing(&at("10.20.0.5"));
    hold_beside(&room, &[listens("10.20.0.5", 18080)], &[]);
    let new = new_id(recreate(&at("10.20.0.6"), 2, &old, &json!([])).unwrap());
    assert_eq!(only_running(&room), NEW);
    let world = room.fake.world();
    let bindings = &world.containers[new.as_str()]["HostConfig"]["PortBindings"];
    assert_eq!(bindings["80/tcp"][0]["HostIp"], "10.20.0.6");
}

#[test]
fn a_change_without_its_first_step_holds_the_container_no_longer_than_its_service() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    boot(&room, "one");
    let time = Time::default();
    drop(begin(&room, &time).unwrap());
    let what = || json!({ "files": [file("second of them")] });
    let record = |number| room.state().join(format!("ops/{}.json", op(number)));

    cut_at_the_stop(&room);
    change(&server, 2, &old, what()).unwrap_err();
    assert!(cut_has_come(&room));
    let mut begun: Value = serde_json::from_slice(&fs::read(record(2)).unwrap()).unwrap();
    begun["content"]["step"] = Value::Null;
    fs::write(record(2), begun.to_string()).unwrap();
    assert_eq!(key(change(&server, 3, &old, what())), "failed.in_progress");
    assert!(room.kept().contains("second of them"));
    begin(&room, &time).unwrap().pass();
    let ended = finish(&server, &op(2), server.advance(&op(2), SystemTime::now()));
    assert_eq!(failed(ended.unwrap()), "containers.failed.interrupted");
    assert_eq!(only_running(&room), OLD);
    assert!(!room.kept().contains("second of them"));

    let lost = record(4);
    let image: &'static str = format!("{}/json", DIGESTS[0]).leak();
    let lose = move || fs::remove_file(&lost).unwrap();
    room.fake.world().on_call = Some((image, Box::new(lose)));
    change(&server, 4, &old, what()).unwrap_err();
    assert!(room.fake.world().on_call.is_none());
    assert_eq!(only_running(&room), OLD);
    assert!(!room.kept().contains("second of them"));
    new_id(change(&server, 5, &old, what()).unwrap());
    only_running(&room);
}

#[test]
fn a_change_whose_first_step_is_written_after_all_is_not_taken_back() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    let operations = room.state().join("ops");
    let (record, staged) = (
        operations.join(format!("{}.json", op(2))),
        operations.join(".new"),
    );
    let in_the_way = staged.join("in the way");
    let write = move || {
        let mut begun: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        begun["content"]["step"] = json!("stop");
        begun["content"]["container"] = json!(1);
        fs::write(&record, begun.to_string()).unwrap();
        fs::create_dir_all(&in_the_way).unwrap();
    };
    let image: &'static str = format!("{}/json", DIGESTS[0]).leak();
    room.fake.world().on_call = Some((image, Box::new(write)));
    let what = || json!({ "files": [file("second of them")] });
    let refused = change(&server, 2, &old, what()).unwrap_err();
    assert!(refused.is_passing(), "{refused}");
    fs::remove_dir_all(&staged).unwrap();

    assert_eq!(key(change(&server, 3, &old, what())), "failed.in_progress");
    let ended = finish(&server, &op(2), server.advance(&op(2), SystemTime::now()));
    let new = new_id(ended.unwrap());
    assert_eq!(only_running(&room), NEW);
    let files = shape(&room, new.as_str()).files;
    assert_eq!(files, ["/etc/app.conf second of them"]);
}

#[test]
fn a_file_is_neither_put_nor_removed_while_its_container_is_changed() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    let request = json!({ "op": op(2), "id": old, "files": [file("second of them")] });
    let request: Edit = asked(request);
    let begun = server.change(&request);
    let owner = json!({ "container": 1 });
    let put = |number| {
        let request = json!({
            "op": op(number), "owner": owner, "name": "app.conf", "content": "third of them",
        });
        key(server.file_put(&asked(request)))
    };
    assert_eq!(put(3), "failed.in_progress");
    let remove = json!({ "op": op(4), "owner": owner, "name": "app.conf" });
    assert_eq!(
        key(server.file_remove(&asked(remove))),
        "failed.in_progress"
    );
    new_id(finish(&server, &op(2), begun).unwrap());
    let kept = room.kept();
    assert!(kept.contains("second of them") && !kept.contains("third of them"));
    assert_eq!(put(5), "yes");
    assert!(room.kept().contains("third of them"));
}

#[test]
fn a_container_somebody_changed_by_hand_is_refused_and_no_file_is_written() {
    let room = shop();
    let server = room.server();
    let old = standing(&server);
    {
        let mut world = room.fake.world();
        let inspect = world.containers.get_mut(old.as_str()).unwrap();
        inspect["HostConfig"]["Privileged"] = json!(true);
        world.calls.clear();
    }
    for (number, what) in [
        (2, json!({ "ports": [port(18081)] })),
        (3, json!({ "files": [file("unwanted")] })),
    ] {
        let refused = key(change(&server, number, &old, what));
        assert_eq!(refused, "denied.violator");
    }
    assert!(room.fake.calls().is_empty());
    assert!(!room.kept().contains("unwanted"));
}

#[test]
fn a_new_port_is_guarded_beside_the_old_one_before_the_new_container_is_made() {
    let room = shop();
    let server = room.server_with(json!({
        "engine": "docker", "site_address": "10.20.0.5", "panel_addresses": ["10.20.0.1"],
    }));
    let old = standing(&server);
    let (say, heard) = channel();
    let guarded = room.ports.guarded.clone();
    let act = move || {
        let guarded = guarded.lock().unwrap();
        let ports = guarded.iter();
        let ports = ports.map(|port| (port.server_port.get(), port.panel_only));
        say.send(ports.collect::<Vec<_>>()).unwrap();
    };
    room.fake.world().on_call = Some(("containers/create", Box::new(act)));
    let what = json!({ "ports": [port(18081)] });
    new_id(change(&server, 2, &old, what).unwrap());
    assert_eq!(heard.recv().unwrap(), [(18080, true), (18081, true)]);
}

#[test]
fn a_change_cut_at_any_call_of_the_engine_is_ended_by_the_service() {
    let wanted = Shape {
        ports: vec!["18081".to_owned()],
        files: vec!["/etc/app.conf second of them".to_owned()],
    };
    for performed in [false, true] {
        let mut ends = [0, 0];
        for after in 0.. {
            assert!(after < 400, "the change never ends");
            let room = shop();
            let old = standing(&room.server());
            let before = shape(&room, old.as_str());
            cut(&room, after, performed);
            let what = json!({ "ports": [port(18081)], "files": [file("second of them")] });
            let answer = change(&room.server(), 2, &old, what);
            if !cut_has_come(&room) {
                new_id(answer.unwrap());
                break;
            }
            let server = room.server();
            server.recover(SystemTime::now()).unwrap();
            server.settle().unwrap();
            for op in server.unfinished_changes().unwrap() {
                let begun = server.advance(&op, SystemTime::now());
                new_id(finish(&server, &op, begun).unwrap());
            }
            let place = format!("cut after {after}, performed: {performed}");
            let running = only_running(&room);
            let id = room.fake.world().id_of(&running);
            if running == OLD {
                assert_eq!(room.fake.world().names(), [OLD], "{place}");
                assert_eq!(shape(&room, &id), before, "{place}");
                assert!(!room.kept().contains("second of them"), "{place}");
                ends[0] += 1;
            } else {
                assert_eq!(room.fake.world().containers.len(), 2, "{place}");
                assert_eq!(shape(&room, &id), wanted, "{place}");
                ends[1] += 1;
            }
        }
        assert!(ends.iter().all(|count| *count > 0), "{ends:?}");
    }
}
