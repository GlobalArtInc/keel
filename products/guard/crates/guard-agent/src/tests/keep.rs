use keel_guard_rules::loaded::Opened;

use super::{
    ADMIN, NEW_ADMIN, PERSON, Room, arrival, ask, connection, everyone, id, narrow, socket,
    through_proxy,
};
use crate::{Arrival, Keep, Refused, Seat, Why};

fn opened(peer: &str, to: u16) -> Opened {
    let peer = socket(peer);
    Opened {
        address: peer.ip(),
        from: peer.port(),
        to,
    }
}

fn keep_as(room: &Room, name: &str, arrival: Option<Arrival>) -> Result<(), Refused> {
    let keep = Keep {
        id: id(name),
        arrival,
    };
    room.guard.keep(&keep).map(drop)
}

fn refusal(room: &Room, name: &str, arrival: Option<Arrival>) -> &'static str {
    let before = room.state();
    let refused = keep_as(room, name, arrival).unwrap_err();
    assert_eq!(room.state(), before);
    refused.key()
}

#[test]
fn a_direct_connection_proves_itself_alone() {
    let room = Room::trying();
    let not_entered = "guard.refused.not_entered";
    assert_eq!(refusal(&room, "b", Some(arrival(ADMIN))), not_entered);
    let other = "198.51.100.11:50001";
    room.facts(|facts| facts.connections.push(connection(1500, other)));
    assert_eq!(refusal(&room, "b", Some(arrival(other))), not_entered);
    let gone = Some(arrival("198.51.100.10:50002"));
    assert_eq!(refusal(&room, "b", gone), "guard.refused.panel_unknown");
    assert_eq!(refusal(&room, "b", None), "guard.refused.no_entry");
    let tunnel = Some(arrival("127.0.0.1:60000"));
    assert_eq!(refusal(&room, "b", tunnel), "guard.refused.no_entry");
    let look = |peer| room.guard.look(Some(arrival(peer))).unwrap().trial.unwrap();
    assert!(!look(ADMIN).entered);
    assert!(look(NEW_ADMIN).entered);
    keep_as(&room, "b", Some(arrival(NEW_ADMIN))).unwrap();
    assert_eq!(room.state(), "current=b | kept b");
    keep_as(&room, "b", None).unwrap();
}

#[test]
fn behind_a_proxy_of_the_server_the_address_and_the_port_of_the_site_prove() {
    let room = Room::on();
    let through = through_proxy("198.51.100.10", 443);
    let mut change = ask("b", everyone(&["ssh", "nodes", "web"], &[]));
    change.arrival = Some(through);
    room.guard.change(&change).unwrap();
    room.with(|world| world.opened = vec![opened("198.51.100.10:50003", 22)]);
    let not_entered = "guard.refused.not_entered";
    assert_eq!(refusal(&room, "b", Some(through)), not_entered);
    let by_ssh = Some(through_proxy("198.51.100.10", 22));
    assert_eq!(refusal(&room, "b", by_ssh), "guard.refused.panel_unknown");
    room.with(|world| world.opened.push(opened("198.51.100.10:50004", 443)));
    let other = Some(through_proxy("198.51.100.11", 443));
    assert_eq!(refusal(&room, "b", other), not_entered);
    keep_as(&room, "b", Some(through)).unwrap();
}

#[test]
fn another_id_and_a_dead_trial_are_not_confirmed() {
    let room = Room::trying();
    let me = Some(arrival(NEW_ADMIN));
    assert_eq!(refusal(&room, "c", me), "guard.refused.no_trial");
    assert_eq!(refusal(&room, "a", me), "guard.refused.no_trial");
    room.pass(120);
    let late = keep_as(&room, "b", me).unwrap_err();
    assert_eq!(late.key(), "guard.refused.rolled_back");
    assert_eq!(room.state(), "current=a expired=b | kept a");
    let look = room.guard.look(None).unwrap().rolled_back.unwrap();
    assert_eq!(look.rules, Some(narrow()));
    room.guard.revert(&id("b")).unwrap();
    assert!(room.guard.look(None).unwrap().rolled_back.is_none());
    let again = room.change("b", narrow()).unwrap_err();
    assert_eq!(again.key(), "guard.refused.rolled_back");

    let returned = Room::trying();
    for _ in 0..2 {
        returned.guard.revert(&id("b")).unwrap();
        assert!(returned.guard.look(None).unwrap().rolled_back.is_none());
        let again = returned.change("b", narrow()).unwrap_err();
        assert!(matches!(again, Refused::RolledBack(Why::Reverted)));
        assert_eq!(returned.state(), "current=a reverted=b | kept a");
    }

    let rebooted = Room::trying();
    rebooted.reboot();
    assert_eq!(rebooted.state(), "current=a next=b | kept a");
    let late = keep_as(&rebooted, "b", me).unwrap_err();
    assert!(matches!(late, Refused::RolledBack(Why::Rebooted)));
    assert_eq!(rebooted.state(), "current=a rebooted=b | kept a");

    let nothing = Room::new();
    assert_eq!(
        keep_as(&nothing, "b", me).unwrap_err().key(),
        "guard.refused.no_trial"
    );
}

#[test]
fn root_confirms_over_a_new_ssh_connection_or_on_the_console() {
    let by_ssh = |peer: &str, port| {
        Ok(Seat::Ssh {
            peer: socket(peer),
            port,
        })
    };
    let room = Room::trying();
    let new = "198.51.100.20:40001";
    room.with(|world| world.opened.push(opened(new, 22)));
    let seen = room.guard.look(None).unwrap().trial.unwrap().ssh_seen;
    assert_eq!(Vec::from_iter(seen), [socket(new).ip()]);
    let refuse = |seat, key: &str| {
        room.with(|world| world.seat = seat);
        let refused = room.guard.keep_from_seat(7, |_| false).unwrap_err();
        assert_eq!(refused.key(), key);
        assert_eq!(room.state(), "current=a next=b | trial b");
    };
    refuse(by_ssh(PERSON, 22), "guard.refused.not_entered");
    refuse(by_ssh(NEW_ADMIN, 1500), "guard.refused.not_entered");
    refuse(Err("nobody knows".to_owned()), "guard.refused.no_seat");
    let console = || {
        Ok(Seat::Console {
            terminal: "tty1".to_owned(),
        })
    };
    refuse(console(), "guard.refused.not_agreed");
    room.with(|world| world.seat = by_ssh(new, 22));
    room.guard.keep_from_seat(7, |_| false).unwrap();
    assert_eq!(room.state(), "current=b | kept b");

    let room = Room::trying();
    room.with(|world| world.seat = console());
    room.guard
        .keep_from_seat(7, |terminal| terminal == "tty1")
        .unwrap();
    assert_eq!(room.state(), "current=b | kept b");
    let nothing = room.guard.keep_from_seat(7, |_| true).unwrap_err();
    assert_eq!(nothing.key(), "guard.refused.no_trial");

    let slow = Room::trying();
    slow.with(|world| world.seat = console());
    let late = slow.guard.keep_from_seat(7, |_| {
        slow.pass(120);
        true
    });
    assert_eq!(late.unwrap_err().key(), "guard.refused.rolled_back");
}
