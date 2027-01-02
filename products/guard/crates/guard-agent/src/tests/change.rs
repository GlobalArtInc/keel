use std::collections::BTreeSet;

use keel_guard_rules::foreign::Signs;
use keel_guard_rules::rules::{Protocol, Rules};
use serde_json::json;

use super::{
    ADMIN, PERSON, Room, arrival, connection, everyone, id, interface, listener, narrow, only,
    open, port, release, route, socket, through_proxy, usual, wide,
};
use crate::faults::planned::fill_the_disk;
use crate::{Arrival, Changed, Facts, Listener, Party, Refused, Release, WayIn};

fn refused(room: &Room, rules: Rules) -> &'static str {
    let before = (room.state(), room.versions());
    let refused = room.change("b", rules).unwrap_err();
    assert_eq!((room.state(), room.versions()), before);
    refused.key()
}

fn refused_with(prepare: impl FnOnce(&mut Facts)) -> &'static str {
    let room = Room::on();
    room.facts(prepare);
    refused(&room, narrow())
}

fn losses(room: &Room, rules: Rules) -> Vec<(Party, Option<String>)> {
    match room.change("b", rules) {
        Err(Refused::LocksOut(losses)) => losses
            .into_iter()
            .map(|loss| (loss.who, loss.address.map(|address| address.to_string())))
            .collect(),
        other => panic!("{other:?}"),
    }
}

fn from_list(rules: Vec<serde_json::Value>) -> Rules {
    serde_json::from_value(json!(rules)).unwrap()
}

#[test]
fn what_only_opens_needs_no_trial_and_an_id_gives_one_answer() {
    let room = Room::on();
    for _ in 0..2 {
        assert_eq!(room.change("c", wide()).unwrap(), Changed::Applied);
        assert_eq!(room.state(), "current=c | kept c");
    }
    let taken = room.change("c", usual()).unwrap_err();
    assert_eq!(taken.key(), "guard.refused.id_taken");

    let trial = room.change("d", narrow()).unwrap();
    assert_eq!(trial, Changed::Trial { left: 120 });
    room.pass(50);
    let again = room.change("d", narrow()).unwrap();
    assert_eq!(again, Changed::Trial { left: 70 });
    let taken = room.change("d", usual()).unwrap_err();
    assert_eq!(taken.key(), "guard.refused.id_taken");
    let second = room.change("e", usual()).unwrap_err();
    assert_eq!(second.key(), "guard.refused.pending");
    assert_eq!(second.params()["left"], "70");

    room.pass(70);
    let late = room.change("d", narrow()).unwrap_err();
    assert_eq!(late.key(), "guard.refused.rolled_back");
    assert_eq!(room.state(), "current=c expired=d | kept c");
    assert!(room.change("e", narrow()).is_ok());
    assert_eq!(room.state(), "current=c next=e | trial e");
}

#[test]
fn a_change_drawn_from_rules_that_are_no_longer_in_force_is_refused() {
    let room = Room::on();
    let drawn = room.ask("c", wide());
    assert!(
        room.change(
            "b",
            everyone(&["panel", "ssh", "nodes", "web", "mail"], &[])
        )
        .is_ok()
    );
    let state = room.state();
    assert_eq!(state, "current=b | kept b");
    let late = room.guard.change(&drawn).unwrap_err();
    assert_eq!(late.key(), "guard.refused.changed");
    let mut unaware = room.ask("c", wide());
    unaware.over = None;
    let blind = room.guard.change(&unaware).unwrap_err();
    assert_eq!(blind.key(), "guard.refused.changed");
    assert_eq!(room.state(), state);
    let look = room.guard.look(None).unwrap();
    assert_eq!(look.current, Some(id("b")));
}

#[test]
fn a_full_disk_refuses_a_change_and_lets_a_confirmation_and_a_return_through() {
    let room = Room::on();
    fill_the_disk(true);
    let key = refused(&room, narrow());
    fill_the_disk(false);
    assert_eq!(key, "guard.refused.disk");

    let kept = Room::trying();
    let returned = Room::trying();
    let expired = Room::trying();
    expired.pass(120);
    fill_the_disk(true);
    let is_loaded = kept.keep("b").unwrap().is_loaded;
    returned.guard.revert(&id("b")).unwrap();
    let tended = expired.guard.tend();
    fill_the_disk(false);
    assert!(is_loaded && tended.problems.is_empty());
    assert_eq!(kept.state(), "current=b | kept b");
    assert_eq!(returned.state(), "current=a reverted=b | kept a");
    assert_eq!(expired.state(), "current=a expired=b | kept a");
}

#[test]
fn rules_the_kernel_does_not_take_change_nothing() {
    for refuses in [
        (|step| step == "check kept b") as fn(&str) -> bool,
        |step| step == "check trial b",
        |step| step == "load trial b",
    ] {
        let room = Room::on();
        room.with(|world| world.refuses = refuses);
        let refused = room.change("b", narrow()).unwrap_err();
        assert_eq!(refused.key(), "guard.refused.not_loaded");
        assert_eq!(room.state(), "current=a | kept a");
    }
    let room = Room::on();
    room.with(|world| world.refuses = |step| step == "load kept c");
    let refused = room.change("c", wide()).unwrap_err();
    assert_eq!(refused.key(), "guard.refused.not_loaded");
    assert_eq!(room.state(), "current=a | kept a");
}

#[test]
fn what_cannot_be_known_refuses_a_change() {
    let is = |key: &str| format!("guard.refused.{key}");
    let no_panel = refused_with(|facts| facts.panel.clear());
    assert_eq!(no_panel, is("panel_unknown"));
    let no_connection = refused_with(|facts| facts.connections.clear());
    assert_eq!(no_connection, is("panel_unknown"));
    let no_ssh = refused_with(|facts| facts.ssh.ports.clear());
    assert_eq!(no_ssh, is("ssh_unknown"));
    let unheard_ssh = refused_with(|facts| facts.ssh.is_unheard = true);
    assert_eq!(unheard_ssh, is("ssh_unknown"));

    let room = Room::on();
    let mut silent = room.ask("b", narrow());
    silent.arrival = None;
    let refused_silent = room.guard.change(&silent).unwrap_err();
    assert_eq!(refused_silent.key(), is("panel_unknown"));

    room.with(|world| world.facts = Err("/proc is not read".to_owned()));
    assert_eq!(refused(&room, narrow()), is("unknown"));
    let blind = Room::on();
    blind.with(|world| world.ruleset = Err("nft is silent".to_owned()));
    assert_eq!(refused(&blind, narrow()), is("unknown"));
    assert_eq!(blind.guard.look(None).unwrap_err().key(), is("unknown"));

    let without_ssh = Room::on();
    without_ssh.facts(|facts| {
        facts.ssh.ports.clear();
        facts.ssh.is_running = false;
        facts.ssh.is_installed = false;
    });
    assert!(without_ssh.change("b", narrow()).is_ok());
    assert!(!without_ssh.guard.look(None).unwrap().is_ssh_installed);
}

#[test]
fn a_change_is_refused_beside_another_firewall_and_turning_off_is_not() {
    let room = Room::on();
    room.with(|world| {
        world.signs = Signs {
            ufw: true,
            ..Signs::default()
        };
    });
    assert_eq!(refused(&room, wide()), "guard.refused.conflict");
    assert_eq!(room.guard.look(None).unwrap().conflicts.len(), 1);
    assert_eq!(room.guard.tend().conflicts.len(), 1);
    assert_eq!(room.state(), "current=a | kept a");
    room.guard.off().unwrap();
    assert_eq!(room.state(), "| nothing");
}

#[test]
fn a_change_needs_debian_13_and_going_back_does_not() {
    let others: [Result<Release, String>; 4] = [
        Ok(release("debian", "12")),
        Ok(release("ubuntu", "24.04")),
        Ok(Release::default()),
        Err("no os-release".to_owned()),
    ];
    for other in others {
        let on = Room::on();
        let trying = Room::trying();
        for room in [&on, &trying] {
            room.with(|world| world.release = other.clone());
            assert!(!room.guard.look(None).unwrap().is_proven);
        }
        assert_eq!(refused(&on, wide()), "guard.refused.system");
        on.guard.off().unwrap();
        assert_eq!(on.state(), "| nothing");
        trying.guard.revert(&id("b")).unwrap();
        assert_eq!(trying.state(), "current=a reverted=b | kept a");
    }
}

#[test]
fn whoever_is_inside_now_is_not_locked_out_without_a_word() {
    let room = Room::on();
    room.facts(|facts| {
        facts
            .connections
            .push(connection(1501, "198.51.100.30:41000"))
    });
    let nobody = from_list(vec![
        only("panel", "203.0.113.0/24"),
        only("ssh", "203.0.113.0/24"),
        only("nodes", "203.0.113.0/24"),
    ]);
    let address = |last: u8| Some(format!("198.51.100.{last}"));
    assert_eq!(
        losses(&room, nobody.clone()),
        [
            (Party::Panel, address(10)),
            (Party::Ssh, address(20)),
            (Party::Nodes, address(30)),
        ]
    );
    let mut change = room.ask("b", nobody);
    change.accept = BTreeSet::from([Party::Panel, Party::Ssh]);
    let refused = room.guard.change(&change).unwrap_err();
    assert_eq!(refused.params()["who"], "nodes");
    change.accept.insert(Party::Nodes);
    let trial = room.guard.change(&change).unwrap();
    assert_eq!(trial, Changed::Trial { left: 120 }, "consent is no proof");
}

#[test]
fn a_port_ssh_is_only_set_to_does_not_count_as_a_way_in() {
    let room = Room::on();
    room.facts(|facts| {
        facts.connections.retain(|one| one.port != 22);
        facts.ssh.ports.insert(port(2222));
    });
    let only_set = || everyone(&["panel"], &[2222]);
    assert_eq!(losses(&room, only_set()), [(Party::Ssh, None)]);
    room.facts(|facts| {
        facts
            .listeners
            .push(listener("0.0.0.0:2222", Protocol::Tcp))
    });
    assert!(room.change("b", only_set()).is_ok());
}

#[test]
fn who_comes_by_a_tunnel_of_the_server_may_lose_it_with_any_port_of_udp() {
    let both = [
        (Party::Panel, Some("198.51.100.10".to_owned())),
        (Party::Ssh, Some("198.51.100.20".to_owned())),
    ];
    let hidden: [Prepare; 3] = [
        |facts| facts.routes.push(route("198.51.100.0/24", false)),
        |facts| facts.routes.push(route("0.0.0.0/0", false)),
        |facts| facts.routes.clear(),
    ];
    for prepare in hidden {
        let room = Room::on();
        room.facts(prepare);
        room.facts(|facts| facts.connections.push(connection(22, "[::1]:41000")));
        assert_eq!(losses(&room, narrow()), both);
        let mut change = room.ask("b", narrow());
        change.accept = BTreeSet::from([Party::Panel, Party::Ssh]);
        assert!(room.guard.change(&change).is_ok());

        let room = Room::on();
        room.facts(prepare);
        let closes_tcp_alone = from_list(vec![
            open("panel"),
            open("ssh"),
            open("web"),
            only("nodes", "203.0.113.0/24"),
        ]);
        assert!(room.change("b", closes_tcp_alone).is_ok());

        let room = Room::new();
        room.facts(prepare);
        room.facts(|facts| {
            facts
                .listeners
                .push(listener("127.0.0.1:53", Protocol::Udp))
        });
        room.facts(|facts| facts.listeners.push(listener("0.0.0.0:443", Protocol::Udp)));
        assert!(room.change("a", usual()).is_ok());

        let room = Room::new();
        room.facts(prepare);
        room.facts(|facts| {
            facts
                .listeners
                .push(listener("0.0.0.0:51820", Protocol::Udp))
        });
        assert_eq!(losses(&room, usual()), both);
    }
}

#[test]
fn a_panel_or_ssh_closed_to_everyone_is_a_loss_even_with_nobody_inside() {
    let room = Room::on();
    room.facts(|facts| facts.connections.clear());
    let mut change = room.ask("b", everyone(&["web"], &[]));
    change.arrival = Some(arrival("127.0.0.1:60000"));
    match room.guard.change(&change).unwrap_err() {
        Refused::LocksOut(losses) => {
            let who: Vec<_> = losses.iter().map(|loss| (loss.who, loss.address)).collect();
            assert_eq!(who, [(Party::Panel, None), (Party::Ssh, None)]);
        }
        other => panic!("{other:?}"),
    }
    room.facts(|facts| {
        for listener in &mut facts.listeners {
            if [22, 1500].contains(&listener.port.get()) {
                listener.address = socket("127.0.0.1:0").ip();
            }
        }
    });
    assert!(
        room.guard.change(&change).is_ok(),
        "nobody came from outside"
    );
}

type Prepare = fn(&mut Facts);

#[test]
fn only_what_the_table_lets_through_is_not_a_loss() {
    let from_office = || {
        from_list(vec![
            only("panel", "198.51.100.0/24"),
            only("ssh", "198.51.100.0/24"),
        ])
    };
    let with_person = |peer: &str, prepare: Prepare| {
        let room = Room::on();
        room.facts(|facts| {
            facts.connections.push(connection(22, peer));
            prepare(facts);
        });
        room.change("b", from_office()).map(drop)
    };
    for own in ["127.0.0.1:41000", "192.0.2.1:41000", "172.17.0.5:41000"] {
        with_person(own, |_| {}).unwrap();
    }
    let outside: [(&str, Prepare); 4] = [
        ("192.0.2.77:41000", |_| {}),
        ("203.0.113.7:41000", |_| {}),
        ("172.17.0.5:41000", |facts| {
            facts.bridges.inner.clear();
            facts.bridges.uplinks.insert("docker0".to_owned());
        }),
        ("172.17.0.5:41000", |facts| {
            facts.interfaces.push(interface("eth1", "172.17.0.2/16"));
        }),
    ];
    for (peer, prepare) in outside {
        let refused = with_person(peer, prepare).unwrap_err();
        assert_eq!(refused.params()["who"], "ssh", "{peer}");
    }
}

#[test]
fn the_way_of_the_administrator_is_found_by_the_addresses_of_the_server() {
    let room = Room::on();
    let way = |arrival| room.guard.look(Some(arrival)).unwrap().way;
    let address = socket(ADMIN).ip();
    let direct = WayIn::Direct {
        address,
        port: port(1500),
    };
    assert_eq!(way(arrival(ADMIN)), direct);
    assert_eq!(way(arrival("[::ffff:198.51.100.10]:50000")), direct);
    let stranger = "198.51.100.10:50009";
    assert_eq!(way(arrival(stranger)), WayIn::Unknown, "no such connection");
    assert_eq!(way(arrival(PERSON)), WayIn::Unknown, "it is not the panel");
    let forged = Arrival {
        peer: socket(stranger),
        ..through_proxy("198.51.100.10", 443)
    };
    assert_eq!(way(forged), WayIn::Unknown, "a stranger names nobody");
    let proxied = WayIn::Proxied {
        address,
        port: port(443),
    };
    assert_eq!(way(through_proxy("198.51.100.10", 443)), proxied);
    assert_eq!(way(through_proxy("198.51.100.10", 22)), WayIn::Unknown);
    assert_eq!(way(through_proxy("198.51.100.10", 444)), WayIn::Unknown);
    assert_eq!(way(through_proxy("192.0.2.1", 443)), WayIn::Tunnel);
    assert_eq!(way(arrival("127.0.0.1:60000")), WayIn::Tunnel);
    assert_eq!(way(arrival("192.0.2.1:60000")), WayIn::Tunnel);
}

#[test]
fn a_port_of_a_container_is_published_only_where_the_proxy_hears_the_outside() {
    let room = Room::new();
    let container = |address: &str| Listener {
        is_container: true,
        ..listener(address, Protocol::Tcp)
    };
    room.facts(|facts| {
        facts.listeners.extend([
            container("0.0.0.0:8080"),
            container("[::]:8080"),
            container("127.0.0.1:5432"),
            container("[::1]:5433"),
            listener("192.0.2.1:5432", Protocol::Tcp),
        ]);
        let server = facts.server();
        let published: Vec<_> = server.published.iter().map(|one| one.port.get()).collect();
        assert_eq!(published, [8080]);
    });
    let on_container = everyone(&["panel", "ssh", "nodes"], &[8080]);
    let refused = room.change("b", on_container).unwrap_err();
    assert_eq!(refused.key(), "guard.refused.published");
    assert_eq!(refused.params()["port"], "8080");
    room.change("b", everyone(&["panel", "ssh"], &[5433]))
        .unwrap();
}

#[test]
fn rules_whose_ports_moved_into_containers_stand_in_the_way_of_no_other_change() {
    let room = Room::on();
    let named = &["panel", "ssh", "nodes", "web"];
    room.change("b", everyone(named, &[8080, 9090])).unwrap();
    for port in [8080, 9090] {
        room.facts(|facts| {
            facts.listeners.push(Listener {
                is_container: true,
                ..listener(&format!("0.0.0.0:{port}"), Protocol::Tcp)
            });
        });
    }
    let more = &["panel", "ssh", "nodes", "web", "mail"];
    room.change("c", everyone(more, &[8080, 9090])).unwrap();
    let one_less = room.change("d", everyone(more, &[9090])).unwrap();
    assert_eq!(one_less, Changed::Applied, "the engine keeps the port open");
    let back = room.change("e", everyone(more, &[8080, 9090])).unwrap_err();
    assert_eq!(back.key(), "guard.refused.published");
    assert_eq!(back.params()["port"], "8080");
}

#[test]
fn nothing_is_made_on_the_disk_of_a_server_where_only_the_look_was_asked() {
    let room = Room::new();
    let look = room.guard.look(None).unwrap();
    assert!(!look.is_on && look.is_loaded && look.problems.is_empty());
    assert!(!room.guard.tend().is_on);
    room.guard.off().unwrap();
    assert!(!room.root.exists());
    assert_eq!(room.state(), "| nothing");
}
