use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use keel_vm_libvirt::RemoteError;

use super::daemon::{
    self, Call, Daemon, Reply, disk_errors, list, machine, text, uuid, version, words,
};
use super::*;
use crate::ops;

const SECRET: &str = "cannot open /var/lib/secret/other-machine.raw";
const SLACK: Duration = Duration::from_millis(900);

type Method = fn(&Libvirt) -> Outcome;

fn numbered(number: u8) -> MachineId {
    let uuid = format!("{number:02x}000000-0000-0000-0000-000000000000");
    MachineId::from_uuid(&uuid).unwrap()
}

fn guest() -> MachineId {
    numbered(7)
}

fn to(daemon: &Daemon) -> Libvirt {
    Libvirt::of(&daemon.socket(), oldest())
}

fn on(procedure: i32, reply: Reply) -> Daemon {
    Daemon::new(move |call| (call.procedure == procedure).then(|| reply.clone()))
}

fn timed<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let begun = Instant::now();
    (work(), begun.elapsed())
}

fn first(daemon: &Daemon, procedure: i32) -> Vec<u8> {
    let calls = daemon.calls();
    let mut same = calls.iter().filter(|call| call.procedure == procedure);
    same.next().unwrap().payload.clone()
}

fn said(why: &str) -> HypervisorError {
    HypervisorError::Refused(why.to_owned())
}

fn lost(sent: Sent, detail: &str) -> HypervisorError {
    HypervisorError::Disconnected {
        sent,
        detail: detail.to_owned(),
    }
}

#[test]
fn a_refusal_of_libvirt_is_told_by_its_code_and_never_in_its_words() {
    let unknown = HypervisorError::Timeout(Sent::Unknown);
    for (code, expected) in [
        (42, Some(HypervisorError::Missing)),
        (55, Some(HypervisorError::WrongState)),
        (68, Some(unknown.clone())),
        (112, Some(unknown)),
        (1, None),
        (9, None),
        (28, None),
        (38, None),
        (67, None),
        (86, None),
        (87, None),
        (92, None),
    ] {
        let daemon = on(daemon::START, Reply::Refusal(code, SECRET));
        let error = to(&daemon).start(guest()).unwrap_err();
        match expected {
            Some(expected) => assert_eq!(error, expected, "{code}"),
            None => {
                assert!(matches!(error, HypervisorError::Refused(_)), "{error}");
                assert!(error.to_string().ends_with(&format!("error {code}")));
            }
        }
        assert!(!error.to_string().contains("secret"), "{error}");
    }
}

#[test]
fn a_machine_is_missing_only_when_libvirt_says_so_by_its_number() {
    for code in [42, 1, 9, 38, 88] {
        let daemon = on(daemon::LOOKUP, Reply::Refusal(code, SECRET));
        let hypervisor = to(&daemon);
        for seen in [
            hypervisor.domain(guest()).map(drop),
            hypervisor.undefine(guest()),
        ] {
            let missing = seen == Err(HypervisorError::Missing);
            assert_eq!(missing, code == 42, "{code}: {seen:?}");
            assert!(missing || matches!(seen, Err(HypervisorError::Refused(_))));
        }
    }
}

#[test]
fn what_libvirt_says_is_one_short_line_in_the_journal() {
    let message = format!("{SECRET}\nforged \u{1b}[2J{}", "x".repeat(9000));
    let error = Error::Remote {
        operation: "domain destroy",
        error: RemoteError {
            code: ErrorCode::INTERNAL_ERROR,
            message,
        },
    };
    let line = in_the_journal(&error);
    let begins = format!(r"domain destroy: libvirt error 1: {SECRET}\nforged \u{{1b}}[2Jxxx");
    assert!(line.starts_with(&begins), "{line}");
    assert!(line.len() < 1100, "{}", line.len());
}

#[test]
fn a_change_whose_end_is_not_known_says_so_and_one_that_did_not_begin_does_not() {
    for (reply, detail) in [
        (Reply::Farewell, "libvirt closed the connection"),
        (Reply::Damaged, UNREADABLE),
    ] {
        for (procedure, sent) in [
            (daemon::LOOKUP, Sent::No),
            (daemon::LIBRARY_VERSION, Sent::No),
            (daemon::START, Sent::Unknown),
        ] {
            let daemon = on(procedure, reply.clone());
            let started = to(&daemon).start(guest());
            assert_eq!(started, Err(lost(sent, detail)), "{procedure}");
            let reached = usize::from(procedure == daemon::START);
            assert_eq!(daemon.count(daemon::START), reached);
        }
        let daemon = on(daemon::AUTH_LIST, reply);
        let unopened = to(&daemon).start(guest());
        assert_eq!(unopened, Err(lost(Sent::No, detail)));
    }
    let nowhere = tempfile::tempdir().unwrap();
    let absent = Libvirt::of(&nowhere.path().join("secret"), oldest());
    let error = absent.start(guest()).unwrap_err();
    assert_eq!(error.key(), "host.error.unreachable");
    assert!(!error.outcome_unknown());
    assert!(!error.to_string().contains("secret"), "{error}");
    let closed = on(daemon::CONNECT_OPEN, Reply::Refusal(88, SECRET));
    let error = to(&closed).start(guest()).unwrap_err();
    let detail = "libvirt turned the agent away, error 88";
    assert_eq!(error, lost(Sent::No, detail));
}

#[test]
fn a_list_and_a_description_fit_into_one_answer_and_so_do_the_version_and_the_confinement() {
    assert!(LIST + DESCRIPTION < ops::host::ANSWER);
    assert!(CALL + ops::host::CONFINEMENT < ops::host::ANSWER);
}

#[test]
fn a_node_keeps_machines_apart_only_when_libvirt_names_a_driver_that_does() {
    let models = |models: &[&str]| {
        let named: String = models
            .iter()
            .map(|model| format!("<secmodel><model>{model}</model><doi>0</doi></secmodel>"))
            .collect();
        format!("<capabilities><host>{named}</host><guest/></capabilities>")
    };
    for (told, expected) in [
        (
            models(&["apparmor", "dac"]),
            Ok(Some(Confinement::AppArmor)),
        ),
        (models(&["selinux", "dac"]), Ok(Some(Confinement::SeLinux))),
        (models(&["none", "dac"]), Ok(None)),
        (models(&[]), Ok(None)),
        ("<domain/>".to_owned(), Err(said(UNREADABLE))),
        (String::new(), Err(said(UNREADABLE))),
    ] {
        let daemon = on(daemon::CAPABILITIES, Reply::Value(text(&told)));
        let confinement = to(&daemon).confinement(CALL);
        assert_eq!(confinement, expected, "{told}");
    }
    let silent = on(daemon::CAPABILITIES, Reply::Nothing);
    let limit = Duration::from_millis(300);
    let (ended, took) = timed(|| to(&silent).confinement(limit));
    assert_eq!(ended, Err(HypervisorError::Timeout(Sent::Unknown)));
    assert!((limit..limit + SLACK).contains(&took), "{took:?}");
}

#[test]
fn the_type_of_a_machine_is_the_exact_one_and_never_the_name_that_moves_with_qemu() {
    for (told, expected) in [
        ("<machine>pc-q35-11.1</machine>", Ok("pc-q35-11.1")),
        ("<machine>q35</machine>", Err(said(UNREADABLE))),
        ("<machine>a type</machine>", Err(said(UNREADABLE))),
        ("<machine/>", Err(said(UNREADABLE))),
        ("", Err(said(UNREADABLE))),
    ] {
        let told = format!("<domainCapabilities>{told}</domainCapabilities>");
        let daemon = on(daemon::MACHINE_CAPABILITIES, Reply::Value(text(&told)));
        let exact = to(&daemon).machine_type("x86_64", "q35");
        assert_eq!(exact, expected.map(str::to_owned), "{told}");
        let asked = first(&daemon, daemon::MACHINE_CAPABILITIES);
        let named = ["x86_64", "q35", "kvm"].map(|value| [words(&[1]), text(value)].concat());
        assert_eq!(asked, [words(&[0]), named.concat(), words(&[0])].concat());
    }
}

#[test]
fn silence_ends_a_call_at_the_limit_of_the_whole_and_not_of_each_question() {
    type Case = (Daemon, Duration, Sent, Method);
    let slow = |last: i32| {
        Daemon::new(move |call| match call.procedure {
            daemon::LOOKUP => Some(Reply::Late(Duration::from_millis(900))),
            daemon::LIBRARY_VERSION => Some(Reply::Late(Duration::from_millis(900))),
            procedure if procedure == last => Some(Reply::Nothing),
            _ => None,
        })
    };
    let stuck = Daemon::new(|call| match call.procedure {
        daemon::LIST => Some(Reply::Value(list(&[("a", 7), ("b", 8)]))),
        daemon::STATE if call.payload.contains(&8) => Some(Reply::Nothing),
        _ => None,
    });
    let read = |hypervisor: &Libvirt| hypervisor.description(guest(), true).map(drop);
    let listed = |hypervisor: &Libvirt| hypervisor.domains().map(drop);
    let ask = |hypervisor: &Libvirt| {
        let limit = Duration::from_millis(1200);
        hypervisor.guest(guest(), "{}", limit).map(drop)
    };
    let cases: [Case; 9] = [
        (
            on(daemon::AUTH_LIST, Reply::Nothing),
            OPENING,
            Sent::No,
            |hypervisor| hypervisor.start(guest()),
        ),
        (
            on(daemon::LOOKUP, Reply::Nothing),
            CALL,
            Sent::No,
            |hypervisor| hypervisor.start(guest()),
        ),
        (slow(daemon::START), CALL, Sent::Unknown, |hypervisor| {
            hypervisor.start(guest())
        }),
        (
            on(daemon::DEFINE, Reply::Nothing),
            CALL,
            Sent::Unknown,
            |hypervisor| hypervisor.define("<domain/>"),
        ),
        (
            on(daemon::LIST, Reply::Nothing),
            LIST,
            Sent::Unknown,
            listed,
        ),
        (stuck, LIST, Sent::Unknown, listed),
        (
            on(daemon::LOOKUP, Reply::Nothing),
            DESCRIPTION,
            Sent::No,
            read,
        ),
        (slow(daemon::DESCRIPTION), DESCRIPTION, Sent::Unknown, read),
        (
            slow(daemon::GUEST_AGENT),
            Duration::from_millis(1200),
            Sent::Unknown,
            ask,
        ),
    ];
    thread::scope(|scope| {
        for (daemon, limit, sent, method) in &cases {
            scope.spawn(move || {
                let hypervisor = to(daemon);
                let (ended, took) = timed(|| method(&hypervisor));
                assert_eq!(ended, Err(HypervisorError::Timeout(*sent)), "{limit:?}");
                assert!((*limit..*limit + SLACK).contains(&took), "{took:?}");
            });
        }
    });
}

#[test]
fn a_connection_is_kept_for_the_next_call_unless_something_is_left_unanswered_on_it() {
    let opened = |daemon: &Daemon| daemon.count(daemon::CONNECT_OPEN);
    let daemon = on(daemon::RESUME, Reply::Refusal(55, SECRET));
    let hypervisor = to(&daemon);
    hypervisor.version().unwrap();
    hypervisor.start(guest()).unwrap();
    assert_eq!(hypervisor.resume(guest()), Err(HypervisorError::WrongState));
    hypervisor.domains().unwrap();
    assert_eq!(
        (opened(&daemon), daemon.count(daemon::CONNECT_CLOSE)),
        (1, 0)
    );
    drop(hypervisor);
    assert_eq!(
        (opened(&daemon), daemon.count(daemon::CONNECT_CLOSE)),
        (1, 1)
    );

    for reply in [Reply::Farewell, Reply::Damaged, Reply::Nothing] {
        let daemon = on(daemon::DESCRIPTION, reply);
        let hypervisor = to(&daemon);
        assert!(hypervisor.description(guest(), true).is_err());
        hypervisor.version().unwrap();
        assert_eq!(opened(&daemon), 2);
    }
    let daemon = on(daemon::HYPERVISOR_VERSION, Reply::Late(Duration::ZERO));
    let hypervisor = to(&daemon);
    hypervisor.version().unwrap();
    let kept = hypervisor.take_idle().unwrap();
    *hypervisor.idle() = Some(kept.clone());
    kept.close().unwrap();
    hypervisor.version().unwrap();
    assert_eq!(opened(&daemon), 2);
}

#[test]
fn the_state_of_a_machine_and_its_reason_are_read_from_two_numbers() {
    for (state, reason, expected) in [
        (1, 1, (DomainState::Running, DomainReason::Unknown)),
        (3, 1, (DomainState::Paused, DomainReason::Host)),
        (3, 5, (DomainState::Paused, DomainReason::DiskError)),
        (3, 2, (DomainState::Paused, DomainReason::Unknown)),
        (3, 11, (DomainState::Paused, DomainReason::Unknown)),
        (4, 1, (DomainState::ShuttingDown, DomainReason::Unknown)),
        (5, 0, (DomainState::Stopped, DomainReason::Unknown)),
        (5, 1, (DomainState::Stopped, DomainReason::Guest)),
        (5, 2, (DomainState::Stopped, DomainReason::Host)),
        (5, 3, (DomainState::Stopped, DomainReason::Failed)),
        (5, 6, (DomainState::Stopped, DomainReason::Failed)),
        (6, 1, (DomainState::Crashed, DomainReason::Unknown)),
        (9, 1, (DomainState::Unknown, DomainReason::Unknown)),
    ] {
        let daemon = on(daemon::STATE, Reply::Value(words(&[state, reason])));
        let seen = to(&daemon).domain(guest()).unwrap();
        assert_eq!((seen.state, seen.reason), expected, "{state} {reason}");
        let asked = usize::from((state, reason) == (3, 5));
        assert_eq!(daemon.count(daemon::DISK_ERRORS), asked);
    }
}

#[test]
fn a_machine_paused_by_its_disk_is_out_of_space_only_when_libvirt_says_so() {
    for (reply, expected) in [
        (
            Reply::Value(disk_errors(&[("vda", 1), ("vdb", 2)])),
            DomainReason::NoSpace,
        ),
        (
            Reply::Value(disk_errors(&[("vda", 1)])),
            DomainReason::DiskError,
        ),
        (Reply::Refusal(55, SECRET), DomainReason::DiskError),
        (Reply::Nothing, DomainReason::DiskError),
    ] {
        let daemon = Daemon::new(move |call| match call.procedure {
            daemon::LIST => Some(Reply::Value(list(&[("a", 7), ("b", 8), ("c", 9)]))),
            daemon::STATE if call.payload.contains(&9) => Some(Reply::Value(words(&[5, 1]))),
            daemon::STATE => Some(Reply::Value(words(&[3, 5]))),
            daemon::DISK_ERRORS => Some(reply.clone()),
            _ => None,
        });
        let hypervisor = to(&daemon);
        let seen = hypervisor.domains().unwrap();
        let reasons: Vec<DomainReason> = seen.iter().map(|domain| domain.reason).collect();
        assert_eq!(reasons, [expected, expected, DomainReason::Guest]);
        assert_eq!(hypervisor.domain(guest()).unwrap().reason, expected);
    }
}

#[test]
fn a_machine_that_keeps_silent_about_its_disk_does_not_hide_the_others() {
    let full = || Reply::Value(disk_errors(&[("vda", 2)]));
    for reply in [Reply::Nothing, Reply::Farewell] {
        for silent in [7, 8, 9] {
            let reply = reply.clone();
            let daemon = Daemon::new(move |call| match call.procedure {
                daemon::LIST => Some(Reply::Value(list(&[("a", 7), ("b", 8), ("c", 9)]))),
                daemon::STATE => Some(Reply::Value(words(&[3, 5]))),
                daemon::DISK_ERRORS if call.payload.contains(&silent) => Some(reply.clone()),
                daemon::DISK_ERRORS => Some(full()),
                _ => None,
            });
            let seen = to(&daemon).domains().unwrap();
            let reasons: Vec<_> = seen
                .iter()
                .map(|domain| (domain.id, domain.reason))
                .collect();
            let expected = [7, 8, 9].map(|number| {
                let reason = if number == silent {
                    DomainReason::DiskError
                } else {
                    DomainReason::NoSpace
                };
                (numbered(number), reason)
            });
            assert_eq!(reasons, expected);
        }
    }
}

#[test]
fn silence_about_the_disks_does_not_take_more_time_than_a_list_has() {
    let crowd = [("a", 1); 8];
    let daemon = Daemon::new(move |call| match call.procedure {
        daemon::LIST => Some(Reply::Value(list(&crowd))),
        daemon::STATE => Some(Reply::Value(words(&[3, 5]))),
        daemon::DISK_ERRORS => Some(Reply::Nothing),
        _ => None,
    });
    let (seen, took) = timed(|| to(&daemon).domains());
    assert!((LIST..LIST + SLACK).contains(&took), "{took:?}");
    let seen = seen.unwrap();
    assert_eq!(seen.len(), crowd.len());
    let same = |domain: &Domain| domain.reason == DomainReason::DiskError;
    assert!(seen.iter().all(same), "{seen:?}");
}

#[test]
fn a_machine_that_leaves_while_the_list_is_made_is_left_out_and_any_other_error_ends_the_list() {
    let gone = |code| {
        Daemon::new(move |call: &Call| match call.procedure {
            daemon::LIST => Some(Reply::Value(list(&[("a", 7), ("b", 8)]))),
            daemon::STATE if call.payload.contains(&7) => Some(Reply::Refusal(code, SECRET)),
            _ => None,
        })
    };
    let listed = to(&gone(42)).domains().unwrap();
    let names: Vec<&str> = listed.iter().map(|domain| domain.name.as_str()).collect();
    assert_eq!(names, ["b"]);
    let refused = to(&gone(1)).domains();
    assert!(matches!(refused, Err(HypervisorError::Refused(_))));
    for reply in [
        Reply::Refusal(1, SECRET),
        Reply::Refusal(38, SECRET),
        Reply::Farewell,
        Reply::Damaged,
    ] {
        let unlisted = to(&on(daemon::LIST, reply)).domains();
        assert!(unlisted.is_err(), "{unlisted:?}");
    }
}

#[test]
fn versions_and_the_start_with_the_node_are_told_as_libvirt_tells_them() {
    let daemon = on(daemon::AUTOSTART, Reply::Value(words(&[1])));
    let hypervisor = to(&daemon);
    let version = hypervisor.version().unwrap();
    assert_eq!((&*version.libvirt, &*version.qemu), ("12.9.0", "11.1.4"));
    let seen = hypervisor.domain(guest()).unwrap();
    assert!(seen.autostart);
    assert_eq!((seen.id, &*seen.name), (guest(), "guest"));
    assert_eq!(hypervisor.domains().unwrap(), [seen]);
}

#[test]
fn the_agent_of_a_guest_answers_says_nothing_or_is_not_there() {
    let answer = [words(&[1]), text("{}")].concat();
    for (reply, expected) in [
        (Reply::Value(answer), Ok("{}".to_owned())),
        (
            Reply::Value(words(&[0])),
            Err(said("the guest said nothing")),
        ),
        (
            Reply::Refusal(74, SECRET),
            Err(said(
                "the machine has no channel for the agent of the guest, error 74",
            )),
        ),
        (
            Reply::Refusal(86, SECRET),
            Err(said("the agent of the guest is silent, error 86")),
        ),
    ] {
        let daemon = on(daemon::GUEST_AGENT, reply);
        let answered = to(&daemon).guest(guest(), "{}", Duration::from_secs(2));
        assert_eq!(answered, expected);
    }
}

#[test]
fn a_libvirt_older_than_the_oldest_one_allowed_starts_nothing() {
    for (number, starts) in [(12_007_999, 0), (12_008_000, 1), (13_000_000, 1)] {
        let daemon = on(daemon::LIBRARY_VERSION, Reply::Value(version(number)));
        let started = to(&daemon).start(guest());
        assert_eq!(started.is_ok(), starts == 1, "{started:?}");
        assert_eq!(daemon.count(daemon::START), starts);
        if let Err(error) = started {
            assert_eq!(error.key(), "host.error.io");
            assert!(error.to_string().contains("12.7.999"), "{error}");
        }
    }
}

#[test]
fn a_reset_and_a_reboot_reach_a_running_machine_alone() {
    let methods: [(Method, i32); 2] = [
        (|hypervisor| hypervisor.reset(guest()), daemon::RESET),
        (|hypervisor| hypervisor.reboot(guest()), daemon::REBOOT),
    ];
    for (method, procedure) in methods {
        for state in 0..=7 {
            let daemon = on(daemon::STATE, Reply::Value(words(&[state, 0])));
            let running = matches!(state, 1 | 2);
            let expected = if running {
                Ok(())
            } else {
                Err(HypervisorError::WrongState)
            };
            assert_eq!(method(&to(&daemon)), expected, "{state}");
            assert_eq!(daemon.count(procedure), usize::from(running));
        }
    }
}

#[test]
fn a_machine_that_was_on_and_is_off_after_a_refused_destroy_was_powered_off() {
    let state = |number| Reply::Value(words(&[number, 0]));
    let wrong = || Err(HypervisorError::WrongState);
    let gone = |sent| Err(lost(sent, "libvirt closed the connection"));
    for (before, after, expected, destroyed) in [
        (state(1), state(5), Ok(()), 1),
        (state(3), state(5), Ok(()), 1),
        (state(1), state(1), wrong(), 1),
        (state(5), state(5), wrong(), 1),
        (state(1), Reply::Farewell, gone(Sent::Unknown), 1),
        (Reply::Farewell, state(5), gone(Sent::No), 0),
    ] {
        let refused = AtomicBool::new(false);
        let daemon = Daemon::new(move |call| match call.procedure {
            daemon::STATE if refused.load(Ordering::SeqCst) => Some(after.clone()),
            daemon::STATE => Some(before.clone()),
            daemon::DESTROY => {
                refused.store(true, Ordering::SeqCst);
                Some(Reply::Refusal(55, SECRET))
            }
            _ => None,
        });
        assert_eq!(to(&daemon).destroy(guest()), expected);
        assert_eq!(daemon.count(daemon::DESTROY), destroyed);
    }
}

#[test]
fn a_description_reaches_libvirt_as_it_is_and_its_refusal_reaches_the_caller() {
    let daemon = Daemon::new(|_| None);
    to(&daemon).define("<domain/>").unwrap();
    let told = [text("<domain/>"), words(&[1])].concat();
    assert_eq!(first(&daemon, daemon::DEFINE), told);
    for (reply, error) in [
        (
            Reply::Refusal(92, SECRET),
            said("the description breaks the schema, error 92"),
        ),
        (
            Reply::Farewell,
            lost(Sent::Unknown, "libvirt closed the connection"),
        ),
        (Reply::Damaged, lost(Sent::Unknown, UNREADABLE)),
    ] {
        let daemon = on(daemon::DEFINE, reply);
        assert_eq!(to(&daemon).define("<domain/>"), Err(error));
    }
}

#[test]
fn a_change_names_the_machine_by_its_uuid_and_says_nothing_beyond_what_the_trait_promises() {
    let changes: [(Method, i32, Vec<u32>); 8] = [
        (|to| to.undefine(guest()), daemon::UNDEFINE, vec![0b11011]),
        (
            |to| to.forbid_autostart(guest()),
            daemon::SET_AUTOSTART,
            vec![0],
        ),
        (|to| to.start(guest()), daemon::START, vec![0]),
        (|to| to.shutdown(guest()), daemon::SHUTDOWN, vec![1]),
        (|to| to.reboot(guest()), daemon::REBOOT, vec![1]),
        (|to| to.destroy(guest()), daemon::DESTROY, vec![0]),
        (|to| to.reset(guest()), daemon::RESET, vec![0]),
        (|to| to.resume(guest()), daemon::RESUME, vec![]),
    ];
    for (method, procedure, flags) in changes {
        let daemon = Daemon::new(|_| None);
        method(&to(&daemon)).unwrap();
        let calls = daemon.calls();
        let of = |procedure| {
            let mut same = calls.iter().filter(|call| call.procedure == procedure);
            (same.next().unwrap().payload.clone(), same.count())
        };
        assert_eq!(of(daemon::LOOKUP), (uuid(7), 0));
        let told = [machine("guest", 7), words(&flags)].concat();
        assert_eq!(of(procedure), (told, 0), "{procedure}");
    }
    for (live, flags) in [(true, 0), (false, 0b10)] {
        let daemon = Daemon::new(|_| None);
        to(&daemon).description(guest(), live).unwrap();
        let told = [machine("guest", 7), words(&[flags])].concat();
        assert_eq!(first(&daemon, daemon::DESCRIPTION), told);
    }
    let daemon = Daemon::new(|_| None);
    to(&daemon).resize_disk(guest(), "vda", 5 << 32).unwrap();
    let told = [machine("guest", 7), words(&[3]), b"vda\0".to_vec()].concat();
    let told = [told, words(&[5, 0, 0b101])].concat();
    assert_eq!(first(&daemon, daemon::RESIZE), told);
}
