use std::time::{Duration, SystemTime};

use keel_containers_agent::{Begun, Done, Entry, Error, Outcome};
use keel_containers_rules::names::{Digest, OperationId};

use crate::support::{Room, guard, name};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn op(tail: char) -> OperationId {
    OperationId::new(format!("01JFZ3QK5V8N2M4R6T7W9XYZA{tail}")).unwrap()
}

#[test]
fn a_repeated_operation_gives_its_earlier_outcome_and_only_for_the_same_arguments() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let operations = store.operations();
    let now = SystemTime::now();
    let (create, args) = (name("create"), store.mark(b"args").unwrap());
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
        (create.clone(), store.mark(b"other").unwrap()),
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
        let args = store.mark(b"args").unwrap();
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
    let left: Vec<OperationId> = operations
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
fn an_operation_of_an_earlier_process_is_closed_unless_somebody_goes_on_with_it() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let operations = store.operations();
    let now = SystemTime::now();
    let args = store.mark(b"args").unwrap();
    for (tail, kind) in [('A', "image.pull"), ('B', "update.start"), ('C', "create")] {
        operations
            .begin(&lock, &op(tail), &name(kind), &args, now)
            .unwrap();
    }
    let done = Outcome::Done(Done::default());
    operations
        .finish(&lock, &op('C'), done.clone(), now)
        .unwrap();
    let closed = operations
        .interrupt(&lock, now, |operation| {
            operation.kind.as_str().starts_with("update")
        })
        .unwrap();
    assert_eq!(closed, [op('A')]);
    let outcome = |tail| operations.get(&op(tail)).unwrap().unwrap().outcome;
    let Some(Outcome::Failed(failure)) = outcome('A') else {
        panic!("the operation was cut off");
    };
    assert_eq!(failure.key(), "containers.failed.interrupted");
    assert_eq!((outcome('B'), outcome('C')), (None, Some(done)));
}
