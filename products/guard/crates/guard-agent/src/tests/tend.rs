use std::collections::BTreeSet;
use std::fs;

use keel_guard_rules::rules::{Protocol, Published};
use keel_guard_rules::table::VersionId;

use super::{Room, everyone, id, interface, listener, narrow, port, release, wide};
use crate::faults::planned::steps_of;
use crate::{Added, Listener, Refused, Tended, Why};

fn current(room: &Room) -> VersionId {
    let target = fs::read_link(room.root.join("current")).unwrap();
    id(target.file_name().unwrap().to_str().unwrap())
}

fn new_ports_and_a_bridge(room: &Room) {
    room.facts(|facts| {
        facts.ssh.ports.insert(port(2222));
        facts.panel.insert(port(9443));
        facts.nodes.insert(port(9501));
        facts.bridges.uplinks.insert("br0".to_owned());
        facts.interfaces.push(interface("br0", "203.0.113.1/24"));
    });
}

#[test]
fn a_flushed_table_comes_back() {
    let room = Room::on();
    room.with(|world| world.kernel = None);
    assert!(!room.guard.look(None).unwrap().is_loaded);
    let tended = room.guard.tend();
    assert!(tended.was_restored && tended.is_on);
    assert_eq!(room.state(), "current=a | kept a");
    let (tended, steps) = steps_of(|| room.guard.tend());
    assert!(!tended.was_restored && tended.problems.is_empty());
    assert!(steps.is_empty(), "{steps:?}");
}

#[test]
fn a_live_trial_is_only_watched() {
    let room = Room::trying();
    new_ports_and_a_bridge(&room);
    let (tended, steps) = steps_of(|| room.guard.tend());
    assert!(steps.is_empty(), "{steps:?}");
    assert!(tended.is_trial && tended.problems.is_empty());
    assert_eq!(room.state(), "current=a next=b | trial b");
    room.pass(120);
    let tended = room.guard.tend();
    assert_eq!(tended.rolled_back, Some(Why::Expired));
    assert_eq!(room.guard.tend().rolled_back, None, "it is told once");
    let look = room.guard.look(None).unwrap();
    assert_eq!(look.rolled_back.unwrap().why, Why::Expired);
}

#[test]
fn a_reboot_in_a_trial_is_told_from_the_end_of_its_time() {
    let room = Room::trying();
    room.reboot();
    let look = room.guard.look(None).unwrap();
    assert_eq!(look.rolled_back.unwrap().why, Why::Rebooted);
    assert_eq!(room.guard.tend().rolled_back, Some(Why::Rebooted));
    room.reboot();
    room.guard.tend();
    assert_eq!(room.state(), "current=a rebooted=b | kept a");
}

#[test]
fn new_ports_and_bridges_are_added_and_stay_when_the_programs_stop() {
    let room = Room::on();
    new_ports_and_a_bridge(&room);
    let added = room.guard.tend().added;
    assert_eq!(Vec::from_iter(added.ssh), [port(2222)]);
    assert_eq!(Vec::from_iter(added.panel), [port(9443)]);
    assert_eq!(Vec::from_iter(added.nodes), [port(9501)]);
    assert_eq!(Vec::from_iter(added.uplinks), ["br0"]);
    let grown = current(&room);
    assert_eq!(room.versions(), [grown.as_str()]);
    let ready = fs::read_to_string(room.root.join("current/rules.nft")).unwrap();
    for text in ["2222", "9443", "9501", "\"br0\""] {
        assert!(ready.contains(text), "{text}");
    }
    room.facts(|facts| {
        facts.ssh.ports.clear();
        facts.panel.clear();
        facts.nodes.clear();
        facts.bridges.uplinks.clear();
    });
    let (tended, steps) = steps_of(|| room.guard.tend());
    assert!(tended.problems.is_empty() && steps.is_empty(), "{steps:?}");
    assert_eq!(current(&room), grown);
}

#[test]
fn the_port_for_other_servers_is_open_while_the_panel_listens_on_it() {
    let listens = |room: &Room| {
        room.facts(|facts| {
            facts.nodes.insert(port(1501));
        });
    };
    let is_open = |room: &Room| {
        let ready = fs::read_to_string(room.root.join("current/rules.nft")).unwrap();
        ready.contains("tcp dport { 1501 } accept")
    };
    let room = Room::new();
    room.facts(|facts| facts.nodes.clear());
    room.change("a", everyone(&["panel", "ssh", "web"], &[]))
        .unwrap();
    room.enter();
    room.keep("a").unwrap();
    assert!(!is_open(&room));

    room.change("b", everyone(&["panel", "ssh"], &[])).unwrap();
    listens(&room);
    let (tended, steps) = steps_of(|| room.guard.tend());
    assert!(tended.is_trial && steps.is_empty(), "{steps:?}");
    room.pass(120);
    let tended = room.guard.tend();
    assert_eq!(tended.rolled_back, Some(Why::Expired));
    assert_eq!(Vec::from_iter(tended.added.nodes), [port(1501)]);
    assert!(is_open(&room));

    room.facts(|facts| facts.nodes.clear());
    let tended = room.guard.tend();
    let of_nodes = Published {
        protocol: Protocol::Tcp,
        port: port(1501),
    };
    assert_eq!(Vec::from_iter(tended.removed), [of_nodes]);
    assert!(!is_open(&room));

    listens(&room);
    room.guard.tend();
    room.facts(|facts| {
        facts.nodes.clear();
        facts.panel.clear();
    });
    let (tended, steps) = steps_of(|| room.guard.tend());
    assert!(tended.problems.is_empty() && steps.is_empty(), "{steps:?}");
    assert!(is_open(&room));
}

#[test]
fn ready_rules_that_do_not_load_are_drawn_again() {
    let room = Room::on();
    let ready = room.root.join("current/rules.nft");
    let whole = fs::read_to_string(&ready).unwrap();
    for broken in ["", "table inet keel_guard { chain version_z { } }"] {
        fs::write(&ready, broken).unwrap();
        room.with(|world| world.kernel = None);
        let tended = room.guard.tend();
        assert!(
            tended.was_restored && tended.problems.is_empty(),
            "{tended:?}"
        );
        assert_eq!(fs::read_to_string(&ready).unwrap(), whole);
        assert_eq!(room.state(), "current=a | kept a");
    }
}

#[test]
fn ssh_that_is_stopped_is_no_way_in_until_it_starts() {
    let room = Room::on();
    room.facts(|facts| {
        facts.connections.retain(|one| one.port != 22);
        facts.listeners.retain(|one| one.port != port(22));
        facts.ssh.is_running = false;
        facts.ssh.ports.clear();
    });
    room.change("b", narrow()).unwrap();
    room.enter();
    room.keep("b").unwrap();
    let is_open = || {
        let ready = fs::read_to_string(room.root.join("current/rules.nft")).unwrap();
        ready.lines().any(|line| line.contains("tcp dport { 22 }"))
    };
    assert!(!is_open());
    room.facts(|facts| {
        facts.ssh.is_running = true;
        facts.ssh.ports.insert(port(22));
    });
    let tended = room.guard.tend();
    assert!(tended.problems.is_empty(), "{tended:?}");
    assert_eq!(Vec::from_iter(tended.added.ssh), [port(22)]);
    assert!(is_open());
}

#[test]
fn a_system_that_is_not_proven_keeps_its_rules_as_they_were_drawn() {
    let room = Room::on();
    room.with(|world| world.release = Ok(release("debian", "14")));
    new_ports_and_a_bridge(&room);
    room.with(|world| world.kernel = None);
    let tended = room.guard.tend();
    assert!(tended.was_restored);
    assert!(matches!(tended.problems[..], [Refused::System(_)]));
    assert_eq!(room.state(), "current=a | kept a");

    let ready = room.root.join("current/rules.nft");
    fs::write(&ready, "").unwrap();
    room.with(|world| world.kernel = None);
    let tended = room.guard.tend();
    assert!(matches!(tended.problems[0], Refused::NotLoaded(_)));
    assert_eq!(fs::read_to_string(&ready).unwrap(), "");
    assert_eq!(room.state(), "current=a | nothing");
}

#[test]
fn networks_of_root_are_added_and_ports_of_containers_are_followed() {
    let mut room = Room::on();
    room.guard.always_from = BTreeSet::from(["203.0.113.0/24".parse().unwrap()]);
    room.facts(|facts| {
        facts.listeners.push(Listener {
            is_container: true,
            ..listener("[::]:8080", Protocol::Tcp)
        });
    });
    let tended = room.guard.tend();
    assert_eq!(tended.added.always_from, room.guard.always_from);
    assert_eq!(tended.added.published.len(), 1);
    let ready = fs::read_to_string(room.root.join("current/rules.nft")).unwrap();
    assert!(ready.contains("203.0.113.0/24") && ready.contains("8080"));

    room.guard.always_from.clear();
    room.facts(|facts| facts.listeners.retain(|one| !one.is_container));
    let tended = room.guard.tend();
    assert_eq!(tended.removed.len(), 1);
    assert_eq!(tended.added, Added::default());
    let ready = fs::read_to_string(room.root.join("current/rules.nft")).unwrap();
    assert!(ready.contains("203.0.113.0/24"));
    let is_open = |line: &str| line.contains("dport") && line.contains("8080");
    assert!(!ready.lines().any(is_open));
}

#[test]
fn turning_off_does_not_wait_for_a_change_that_hangs() {
    for prepare in [Room::on, Room::trying] {
        let room = prepare();
        let held = room.guard.find().unwrap();
        let refused = room.change("c", wide()).unwrap_err();
        assert_eq!(refused.key(), "guard.refused.busy");
        room.guard.off().unwrap();
        assert_eq!(room.state(), "| nothing");
        drop(held);
        assert!(!room.guard.tend().is_on);
        assert!(room.versions().is_empty());
    }
}

fn assert_broken(tended: &Tended) {
    assert!(
        matches!(tended.problems[..], [Refused::Broken(_)]),
        "{tended:?}"
    );
}

#[test]
fn rules_a_newer_release_saved_stay_in_force_and_are_not_touched() {
    let room = Room::on();
    let saved = room.root.join("current/rules.json");
    let newer =
        fs::read_to_string(&saved)
            .unwrap()
            .replacen("\"rules\":", "\"later\":1,\"rules\":", 1);
    fs::write(&saved, &newer).unwrap();
    let ready = fs::read_to_string(room.root.join("current/rules.nft")).unwrap();
    new_ports_and_a_bridge(&room);

    let (tended, steps) = steps_of(|| room.guard.tend());
    assert_broken(&tended);
    assert!(tended.is_on && steps.is_empty(), "{steps:?}");
    let look = room.guard.look(None).unwrap();
    assert!(look.is_on && look.is_loaded && look.rules.is_none());
    assert!(matches!(look.problems[..], [Refused::Broken(_)]));
    for rules in [narrow(), wide()] {
        let refused = room.change("b", rules).unwrap_err();
        assert_eq!(refused.key(), "guard.refused.broken");
        assert_eq!(room.state(), "current=a | kept a");
    }

    room.with(|world| world.kernel = None);
    let (tended, steps) = steps_of(|| room.guard.tend());
    assert!(tended.was_restored);
    assert_broken(&tended);
    assert_eq!(steps, ["load kept a"]);
    room.reboot();
    assert_eq!(room.state(), "current=a | kept a");
    let left = |name: &str| fs::read_to_string(room.root.join("current").join(name)).unwrap();
    assert_eq!((left("rules.json"), left("rules.nft")), (newer, ready));

    room.guard.off().unwrap();
    assert_eq!(room.state(), "| nothing");
}

#[test]
fn a_foreign_or_broken_disk_turns_nothing_off() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let breaks: [fn(&Room); 4] = [
        |room| {
            fs::remove_file(room.root.join("current")).unwrap();
            fs::write(room.root.join("current"), "a").unwrap();
        },
        |room| {
            fs::remove_file(room.root.join("current")).unwrap();
            symlink("../elsewhere", room.root.join("current")).unwrap();
        },
        |room| {
            let open = fs::Permissions::from_mode(0o755);
            fs::set_permissions(&room.root, open).unwrap();
        },
        |room| fs::rename(&room.root, room.root.with_extension("away")).unwrap(),
    ];
    for (place, damage) in breaks.into_iter().enumerate() {
        let room = Room::on();
        damage(&room);
        let kernel = || room.with(|world| world.kernel.as_ref().map(|kernel| kernel.id.clone()));
        room.guard.tend();
        assert_eq!(kernel(), Some(id("a")), "{place}");
        let refused = room.change("b", wide()).unwrap_err();
        assert_eq!(refused.key(), "guard.refused.broken", "{place}");
        assert_eq!(kernel(), Some(id("a")), "{place}");
        room.guard.off().unwrap();
        room.reboot();
        assert_eq!(kernel(), None, "{place}");
    }
}
