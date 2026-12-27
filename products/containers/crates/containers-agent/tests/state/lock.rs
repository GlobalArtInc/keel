use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use keel_containers_agent::{Error, Store};

use crate::support::{Room, container, guard, owner, soon};

const STATE: &str = "KEEL_CONTAINERS_AGENT_TEST_STATE";
const HOLDER: &str = "lock::a_process_holds_the_lock_until_its_input_ends";
const HELD: &str = "the lock is held";

#[test]
fn a_process_holds_the_lock_until_its_input_ends() {
    let Some(root) = env::var_os(STATE) else {
        return;
    };
    let store = Store::open(Path::new(&root), owner()).unwrap();
    let _lock = guard(&store);
    println!("{HELD}");
    io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
}

#[test]
fn two_processes_never_hold_the_lock_at_once() {
    let room = Room::new();
    let store = room.open();
    let mut other = Command::new(env::current_exe().unwrap())
        .args(["--exact", HOLDER, "--nocapture"])
        .env(STATE, room.root())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = BufReader::new(other.stdout.take().unwrap()).lines();
    assert!(said.any(|line| line.unwrap().contains(HELD)));
    let shortly = Instant::now() + Duration::from_millis(100);
    assert!(matches!(store.lock(shortly), Err(Error::Busy)));
    drop(other.stdin.take());
    drop(store.lock(soon()).unwrap());
    assert!(other.wait().unwrap().success());
}

#[test]
fn a_guard_keeps_others_out_and_opens_its_own_state_only() {
    let room = Room::new();
    let store = room.open();
    let same = room.open();
    let lock = guard(&store);
    thread::scope(|scope| {
        for store in [&store, &same] {
            let refused =
                scope.spawn(move || matches!(store.lock(Instant::now()), Err(Error::Busy)));
            assert!(refused.join().unwrap());
        }
    });
    let added = same.containers().add(&lock, &container());
    assert!(matches!(added, Err(Error::OtherStore)));
    drop(lock);
    assert!(same.containers().add(&guard(&same), &container()).is_ok());
}

#[test]
fn a_replaced_lock_is_noticed() {
    let room = Room::new();
    let store = room.open();
    fs::remove_file(room.at("lock")).unwrap();
    assert!(matches!(store.lock(soon()), Err(Error::Replaced { .. })));
    let newer = room.open();
    drop(guard(&newer));
    assert!(matches!(store.lock(soon()), Err(Error::Replaced { .. })));
}
