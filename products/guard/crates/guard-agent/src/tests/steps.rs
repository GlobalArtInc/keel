use super::{Room, id, narrow, port, wide};
use crate::Changed;
use crate::faults::planned::{act_before, crash_before, steps_of};

const TRIAL: Changed = Changed::Trial { left: 120 };

fn table(prepare: fn() -> Room, act: fn(&Room)) -> Vec<String> {
    let room = prepare();
    let ((), steps) = steps_of(|| act(&room));
    let mut lines: Vec<String> = Vec::new();
    for (place, step) in steps.iter().enumerate() {
        let room = prepare();
        crash_before(place, || act(&room));
        let left = room.state();
        let tended = room.guard.tend();
        assert!(tended.problems.is_empty(), "{step}: {tended:?}");
        let line = format!("{step}: {left} -> {}", room.state());
        let known = room.state();
        let known = known.split(" | ").next().unwrap();
        for version in room.versions() {
            assert!(known.contains(&format!("={version}")), "{step}: {version}");
        }
        lines.push(line);
    }
    lines.push(format!("done: {}", room.state()));
    lines
}

fn assert_table(prepare: fn() -> Room, act: fn(&Room), expected: &str) {
    let expected: Vec<&str> = expected.trim().lines().map(str::trim).collect();
    let found = table(prepare, act);
    assert_eq!(found, expected, "\n{}", found.join("\n"));
}

#[test]
fn turning_on_that_is_cut_short_leaves_the_server_open() {
    assert_table(
        Room::new,
        |room| assert_eq!(room.change("b", narrow()).unwrap(), TRIAL),
        "make versions: | nothing -> | nothing
        link asked: | nothing -> | nothing
        rename .new asked: | nothing -> | nothing
        make b: | nothing -> | nothing
        write rules.json: | nothing -> | nothing
        write rules.nft: | nothing -> | nothing
        write boot: | nothing -> | nothing
        check: | nothing -> | nothing
        check: | nothing -> | nothing
        rename asked next: | nothing -> | nothing
        load trial b: next=b | nothing -> expired=b | nothing
        done: next=b | trial b",
    );
}

#[test]
fn a_change_that_is_cut_short_leaves_the_former_rules() {
    assert_table(
        Room::on,
        |room| assert_eq!(room.change("b", narrow()).unwrap(), TRIAL),
        "link asked: current=a | kept a -> current=a | kept a
        rename .new asked: current=a | kept a -> current=a | kept a
        make b: current=a | kept a -> current=a | kept a
        write rules.json: current=a | kept a -> current=a | kept a
        write rules.nft: current=a | kept a -> current=a | kept a
        write boot: current=a | kept a -> current=a | kept a
        check: current=a | kept a -> current=a | kept a
        check: current=a | kept a -> current=a | kept a
        rename asked next: current=a | kept a -> current=a | kept a
        load trial b: current=a next=b | kept a -> current=a expired=b | kept a
        done: current=a next=b | trial b",
    );
}

#[test]
fn an_opening_that_is_cut_short_is_finished_once_it_is_on_the_disk() {
    assert_table(
        Room::on,
        |room| assert_eq!(room.change("c", wide()).unwrap(), Changed::Applied),
        "link asked: current=a | kept a -> current=a | kept a
        rename .new asked: current=a | kept a -> current=a | kept a
        make c: current=a | kept a -> current=a | kept a
        write rules.json: current=a | kept a -> current=a | kept a
        write rules.nft: current=a | kept a -> current=a | kept a
        write boot: current=a | kept a -> current=a | kept a
        check: current=a | kept a -> current=a | kept a
        rename asked current: current=a | kept a -> current=a | kept a
        load kept c: current=c | kept a -> current=c | kept c
        done: current=c | kept c",
    );
}

#[test]
fn a_confirmation_is_one_rename_and_the_watch_finishes_the_rest() {
    assert_table(
        Room::trying,
        |room| assert!(room.keep("b").unwrap().is_loaded),
        "rename next current: current=a next=b | trial b -> current=a next=b | trial b
        load kept b: current=b | trial b -> current=b | kept b
        unlink boot: current=b | kept b -> current=b | kept b
        unlink rules.json: current=b | kept b -> current=b | kept b
        unlink rules.nft: current=b | kept b -> current=b | kept b
        remove a: current=b | kept b -> current=b | kept b
        done: current=b | kept b",
    );
}

#[test]
fn a_return_that_is_cut_short_ends_with_the_former_rules() {
    assert_table(
        Room::trying,
        |room| room.guard.revert(&id("b")).unwrap(),
        "load kept a: current=a next=b | trial b -> current=a next=b | trial b
        rename next reverted: current=a next=b | kept a -> current=a expired=b | kept a
        done: current=a reverted=b | kept a",
    );
}

#[test]
fn turning_off_that_is_cut_short_is_finished_by_the_watch() {
    assert_table(
        Room::on,
        |room| room.guard.off().unwrap(),
        "unlink current: current=a | kept a -> current=a | kept a
        load nothing: | kept a -> | nothing
        unlink boot: | nothing -> | nothing
        unlink rules.json: | nothing -> | nothing
        unlink rules.nft: | nothing -> | nothing
        remove a: | nothing -> | nothing
        done: | nothing",
    );
}

fn assert_off_wins(prepare: fn() -> Room, first: usize, act: fn(&Room)) {
    let room = prepare();
    let ((), steps) = steps_of(|| act(&room));
    assert!(steps.len() > first);
    for (place, step) in steps.iter().enumerate().skip(first) {
        let room = prepare();
        let another = room.another();
        act_before(place, move || another.off().unwrap());
        act(&room);
        assert_eq!(room.state(), "| nothing", "off before {step}");
        assert!(!room.guard.tend().is_on, "off before {step}");
        assert_eq!(room.state(), "| nothing", "off before {step}");
    }
}

#[test]
fn a_change_that_goes_on_after_turning_off_turns_nothing_on() {
    let asked = 3;
    assert_off_wins(Room::new, asked, |room| drop(room.change("b", narrow())));
    assert_off_wins(Room::on, 0, |room| drop(room.change("b", narrow())));
    assert_off_wins(Room::on, 0, |room| drop(room.change("c", wide())));
    let refusing = || {
        let room = Room::on();
        room.with(|world| world.refuses = |step| step == "load kept c");
        room
    };
    assert_off_wins(refusing, 0, |room| drop(room.change("c", wide())));
    assert_off_wins(Room::trying, 0, |room| drop(room.keep("b")));
    assert_off_wins(Room::trying, 0, |room| drop(room.guard.revert(&id("b"))));
}

#[test]
fn the_watch_that_goes_on_after_turning_off_turns_nothing_on() {
    let flushed = || {
        let room = Room::on();
        room.with(|world| world.kernel = None);
        room
    };
    let expired = || {
        let room = Room::trying();
        room.pass(120);
        room
    };
    let moved = || {
        let room = Room::on();
        room.facts(|facts| {
            facts.ssh.ports.insert(port(2222));
        });
        room
    };
    for prepare in [flushed as fn() -> Room, expired, moved] {
        assert_off_wins(prepare, 0, |room| drop(room.guard.tend()));
    }
}
