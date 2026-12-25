use std::time::{Duration, SystemTime};

use keel_containers_agent::{Begun, Done, Entry, Error, OpId, Outcome};
use keel_containers_rules::names::Digest;

use crate::support::{Room, guard, name};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn op(tail: char) -> OpId {
    OpId::new(format!("01JFZ3QK5V8N2M4R6T7W9XYZA{tail}")).unwrap()
}

#[test]
fn a_repeated_operation_gives_its_earlier_outcome_and_only_for_the_same_arguments() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let operations = store.operations();
    let now = SystemTime::now();
    let (create, args) = (name("create"), Digest::of(b"args"));
    let begun = operations.begin(&lock, &op('A'), &create, &args, now);
    assert_eq!(begun.unwrap(), Begun::New);
    let step = name("image-pulled");
    operations.step(&lock, &op('A'), &step, None, now).unwrap();
    let Begun::Earlier(earlier) = operations
        .begin(&lock, &op('A'), &create, &args, now)
        .unwrap()
    else {
        panic!("the operation is already known");
    };
    assert_eq!((earlier.step, earlier.outcome), (Some(step.clone()), None));

    let outcome = Outcome::Done(Done {
        image: Some(Digest::of(b"image")),
        ..Done::default()
    });
    operations
        .finish(&lock, &op('A'), outcome.clone(), now)
        .unwrap();
    drop(lock);
    let store = room.open();
    let lock = guard(&store);
    let operations = store.operations();
    let Begun::Earlier(earlier) = operations
        .begin(&lock, &op('A'), &create, &args, now)
        .unwrap()
    else {
        panic!("the operation is already known");
    };
    assert_eq!(earlier.outcome, Some(outcome.clone()));

    for (kind, args) in [
        (create.clone(), Digest::of(b"other")),
        (name("remove"), args.clone()),
    ] {
        let other = operations.begin(&lock, &op('A'), &kind, &args, now);
        assert!(matches!(other, Err(Error::OtherArguments(_))));
    }
    let again = operations.finish(&lock, &op('A'), outcome, now);
    assert!(matches!(again, Err(Error::Finished(_))));
    let unknown = operations.step(&lock, &op('B'), &step, None, now);
    assert!(matches!(unknown, Err(Error::UnknownOperation(_))));
}

#[test]
fn an_operation_is_dropped_after_a_week_unless_it_is_unfinished() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let operations = store.operations();
    let now = SystemTime::now();
    for (tail, days, finished) in [('A', 8, true), ('B', 8, false), ('C', 6, true)] {
        let then = now - DAY * days;
        let args = Digest::of(b"args");
        operations
            .begin(&lock, &op(tail), &name("create"), &args, then)
            .unwrap();
        if finished {
            let done = Outcome::Done(Done::default());
            operations.finish(&lock, &op(tail), done, then).unwrap();
        }
    }
    let cleaned = store.clean(&lock, now).unwrap();
    assert_eq!((cleaned.operations, cleaned.files), (1, 0));
    let left: Vec<OpId> = operations
        .list()
        .unwrap()
        .into_iter()
        .map(|entry| match entry {
            Entry::Whole(operation) => operation.id,
            Entry::Broken(broken) => panic!("{broken:?}"),
        })
        .collect();
    assert_eq!(left, [op('B'), op('C')]);
}

#[test]
fn an_operation_id_is_a_plain_name_of_26_to_64_characters() {
    for good in [26, 64] {
        assert!(OpId::new("a".repeat(good)).is_ok());
    }
    let long = "a".repeat(300);
    for bad in [
        "",
        "..",
        &"a".repeat(25),
        &"a".repeat(65),
        &long,
        "../../../../etc/cron.d/keel-x",
        "01JFZ3QK5V8N2M4R6T7W9XYZA.",
        "01JFZ3QK5V8N2M4R6T7W9XYZA\0",
    ] {
        assert!(OpId::new(bad).is_err(), "{bad:?}");
        assert!(serde_json::from_value::<OpId>(bad.into()).is_err());
    }
}
