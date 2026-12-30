use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use super::daemon::{LONG, SHORT, answer, connect, encoded, guest, version_of};
use crate::packet::{Incoming, Kind, Status, encode};
use crate::procedure::{
    CONNECT_CLOSE, CONNECT_GET_VERSION, DOMAIN_AGENT_COMMAND, DOMAIN_DEFINE_XML_FLAGS,
    KEEPALIVE_PING, KEEPALIVE_PONG, KEEPALIVE_PROGRAM, REMOTE_PROGRAM,
};
use crate::session::MAX_IN_FLIGHT;
use crate::{CloseReason, Connection, Delivery, Domain, Error, Options, Uuid, XdrError};

const LIFECYCLE_EVENT: i32 = 318;

fn lost(outcome: crate::Result<crate::Version>) -> (CloseReason, Delivery) {
    match outcome {
        Err(Error::ConnectionLost {
            reason, delivery, ..
        }) => (reason, delivery),
        other => panic!("{other:?}"),
    }
}

fn timed_out<T: std::fmt::Debug>(outcome: crate::Result<T>) -> Delivery {
    match outcome {
        Err(Error::TimedOut { delivery, .. }) => delivery,
        other => panic!("{other:?}"),
    }
}

#[test]
fn many_threads_share_a_connection_and_each_gets_its_own_answers() {
    const THREADS: u8 = 8;
    const ROUNDS: u8 = 10;
    let (connection, daemon) = connect(&Options::default(), |daemon| {
        let mut left = usize::from(THREADS) * usize::from(ROUNDS);
        let mut held: Vec<Incoming> = Vec::new();
        for _ in 0..MAX_IN_FLIGHT {
            held.push(daemon.receive().unwrap());
        }
        assert!(daemon.quiet(SHORT));
        while left > 0 {
            left -= held.len();
            for call in held.drain(..).rev() {
                let uuid = Uuid::from_bytes(call.payload.as_slice().try_into().unwrap());
                daemon.reply(&call, &encoded(&Domain { uuid, ..guest() }));
            }
            while left > held.len()
                && held.len() < MAX_IN_FLIGHT
                && !daemon.quiet(Duration::from_millis(5))
            {
                held.push(daemon.receive().unwrap());
            }
        }
    });
    thread::scope(|scope| {
        for index in 0..THREADS {
            let connection = connection.clone();
            scope.spawn(move || {
                for round in 0..ROUNDS {
                    let uuid = Uuid::from_bytes([index * ROUNDS + round; 16]);
                    assert_eq!(connection.domain(uuid).unwrap().uuid, uuid);
                }
            });
        }
    });
    daemon.join().unwrap();
}

#[test]
fn a_call_that_ran_out_of_time_knows_whether_it_was_sent() {
    let (go, wait) = channel();
    let (connection, daemon) = connect(&Options::default(), move |daemon| {
        let held = [(); MAX_IN_FLIGHT].map(|()| daemon.expect(CONNECT_GET_VERSION.number));
        wait.recv().unwrap();
        assert!(daemon.quiet(Duration::ZERO));
        for call in &held {
            daemon.reply(call, &version_of(call));
        }
        let next = daemon.expect(CONNECT_GET_VERSION.number);
        daemon.reply(&next, &2_000_000_u64.to_be_bytes());
    });
    let hurried = connection.within(SHORT);
    let sent = thread::scope(|scope| {
        let calls = [(); MAX_IN_FLIGHT].map(|()| scope.spawn(|| hurried.hypervisor_version()));
        calls.map(|call| timed_out(call.join().unwrap()))
    });
    assert_eq!(sent, [Delivery::Unknown; MAX_IN_FLIGHT]);
    assert_eq!(timed_out(hurried.hypervisor_version()), Delivery::NotSent);
    go.send(()).unwrap();
    assert_eq!(connection.hypervisor_version().unwrap().major, 2);
    daemon.join().unwrap();
}

#[test]
fn a_request_sent_in_part_is_never_called_unsent() {
    let (go, wait) = channel();
    let (connection, daemon) = connect(&Options::default(), move |daemon| {
        wait.recv().unwrap();
        let define = daemon.expect(DOMAIN_DEFINE_XML_FLAGS.number);
        assert_eq!(define.payload.len(), 4_000_008);
        let version = daemon.expect(CONNECT_GET_VERSION.number);
        daemon.reply(&version, &version_of(&version));
        version.header.serial - define.header.serial
    });
    let hurried = connection.within(SHORT);
    let define = hurried.define(&"x".repeat(4_000_000));
    assert_eq!(timed_out(define), Delivery::Unknown);
    assert_eq!(timed_out(hurried.hypervisor_version()), Delivery::NotSent);
    go.send(()).unwrap();
    connection.hypervisor_version().unwrap();
    assert_eq!(daemon.join().unwrap(), 2);
}

#[test]
fn a_daemon_that_sends_byte_by_byte_does_not_prolong_a_call() {
    let (go, wait) = channel();
    let (connection, daemon) = connect(&Options::default(), move |daemon| {
        let slow = daemon.expect(CONNECT_GET_VERSION.number);
        let bytes = encode(&answer(&slow, Status::Ok), &version_of(&slow)).unwrap();
        let (last, first) = bytes.split_last().unwrap();
        for byte in first {
            daemon.send(&[*byte]).unwrap();
            thread::sleep(Duration::from_millis(10));
        }
        wait.recv().unwrap();
        daemon.send(&[*last]).unwrap();
        let next = daemon.expect(CONNECT_GET_VERSION.number);
        daemon.reply(&next, &version_of(&next));
    });
    let slow = connection.within(SHORT).hypervisor_version();
    assert_eq!(timed_out(slow), Delivery::Unknown);
    go.send(()).unwrap();
    connection.hypervisor_version().unwrap();
    daemon.join().unwrap();
}

#[test]
fn a_lost_connection_ends_every_waiting_call() {
    let (connection, daemon) = connect(&Options::default(), |daemon| {
        for _ in 0..MAX_IN_FLIGHT {
            daemon.expect(CONNECT_GET_VERSION.number);
        }
        thread::sleep(SHORT);
    });
    let mut outcomes = thread::scope(|scope| {
        let calls = [(); 6].map(|()| scope.spawn(|| connection.hypervisor_version()));
        calls.map(|call| lost(call.join().unwrap()))
    });
    outcomes.sort_by_key(|(_, delivery)| *delivery == Delivery::Unknown);
    let expected = [
        [Delivery::NotSent; 2].as_slice(),
        &[Delivery::Unknown; MAX_IN_FLIGHT],
    ]
    .concat()
    .into_iter()
    .map(|delivery| (CloseReason::PeerClosed, delivery));
    assert!(outcomes.into_iter().eq(expected));
    daemon.join().unwrap();
    assert_eq!(connection.closed(), Some(CloseReason::PeerClosed));
    assert_eq!(
        lost(connection.hypervisor_version()),
        (CloseReason::PeerClosed, Delivery::NotSent)
    );
}

#[test]
fn an_answer_cut_at_any_byte_leaves_the_outcome_unknown() {
    let whole = 4 + 24 + 8;
    for sent in 0..whole {
        let (connection, daemon) = connect(&Options::default(), move |daemon| {
            let call = daemon.receive().unwrap();
            let bytes = encode(&answer(&call, Status::Ok), &version_of(&call)).unwrap();
            assert_eq!(bytes.len(), whole);
            daemon.send(&bytes[..sent]).unwrap();
        });
        assert_eq!(
            lost(connection.hypervisor_version()),
            (CloseReason::PeerClosed, Delivery::Unknown),
            "{sent} bytes"
        );
        daemon.join().unwrap();
    }
}

#[test]
fn a_broken_or_foreign_packet_closes_the_connection() {
    type Change = fn(&mut Vec<u8>);
    let changes: [Change; 9] = [
        |bytes| bytes[..4].fill(0xff),
        |bytes| bytes[..4].fill(0),
        |bytes| bytes[7] ^= 1,
        |bytes| bytes[11] = 2,
        |bytes| bytes[15] ^= 1,
        |bytes| bytes[19] = 0,
        |bytes| bytes[19] = 3,
        |bytes| bytes[23] += 1,
        |bytes| bytes[27] = 2,
    ];
    for (index, change) in changes.into_iter().enumerate() {
        let (connection, daemon) = connect(&Options::default(), move |daemon| {
            let call = daemon.receive().unwrap();
            let mut bytes = encode(&answer(&call, Status::Ok), &version_of(&call)).unwrap();
            change(&mut bytes);
            daemon.send(&bytes).unwrap();
            daemon.receive().is_none()
        });
        let (reason, delivery) = lost(connection.hypervisor_version());
        assert!(matches!(reason, CloseReason::Protocol(_)), "{index}");
        assert_eq!(delivery, Delivery::Unknown, "{index}");
        assert!(daemon.join().unwrap(), "{index}");
    }
}

#[test]
fn an_answer_that_cannot_be_read_fails_one_call_only() {
    let (connection, daemon) = connect(&Options::default(), |daemon| {
        for (status, payload) in [(Status::Ok, [0; 7]), (Status::Error, [0; 7])] {
            let call = daemon.receive().unwrap();
            let bytes = encode(&answer(&call, status), &payload).unwrap();
            daemon.send(&bytes).unwrap();
        }
        let call = daemon.receive().unwrap();
        daemon.reply(&call, &version_of(&call));
    });
    for _ in 0..2 {
        let error = connection.hypervisor_version().unwrap_err();
        assert_eq!(error.delivery(), Some(Delivery::Unknown));
        assert!(matches!(
            error,
            Error::InvalidReply {
                cause: XdrError::Truncated,
                ..
            }
        ));
    }
    connection.hypervisor_version().unwrap();
    daemon.join().unwrap();
}

#[test]
fn messages_nobody_asked_for_are_dropped() {
    let (connection, daemon) = connect(&Options::default(), |daemon| {
        let call = daemon.receive().unwrap();
        for _ in 0..1_000 {
            daemon.message(REMOTE_PROGRAM, LIFECYCLE_EVENT, &[0xff; 64]);
        }
        daemon.reply(&call, &version_of(&call));
    });
    connection.hypervisor_version().unwrap();
    daemon.join().unwrap();
}

#[test]
fn a_silent_daemon_is_noticed_and_a_ping_is_answered() {
    let options = Options {
        keep_alive_interval: SHORT,
        keep_alive_count: 2,
        ..Options::default()
    };
    let (connection, daemon) = connect(&options, |daemon| {
        daemon.expect(CONNECT_GET_VERSION.number);
        daemon.message(KEEPALIVE_PROGRAM, KEEPALIVE_PING, &[]);
        let mut heard = Vec::new();
        while let Some(packet) = daemon.receive() {
            assert_eq!(packet.header.program, KEEPALIVE_PROGRAM);
            assert_eq!(packet.header.kind, Kind::Message);
            heard.push(packet.header.procedure);
        }
        heard.contains(&KEEPALIVE_PONG) && heard.ends_with(&[KEEPALIVE_PING; 2])
    });
    let (reason, delivery) = lost(connection.within(LONG).hypervisor_version());
    assert!(matches!(reason, CloseReason::PeerSilent { pings: 2, .. }));
    assert_eq!(delivery, Delivery::Unknown);
    assert!(daemon.join().unwrap());
}

#[test]
fn closing_ends_a_call_that_waits_in_another_thread() {
    let (sent, wait) = channel();
    let (connection, daemon) = connect(&Options::default(), move |daemon| {
        daemon.expect(CONNECT_GET_VERSION.number);
        sent.send(()).unwrap();
        let close = daemon.expect(CONNECT_CLOSE.number);
        daemon.reply(&close, &[]);
        daemon.receive().is_none()
    });
    let waiting = connection.clone();
    let call = thread::spawn(move || waiting.hypervisor_version());
    wait.recv().unwrap();
    connection.close().unwrap();
    assert_eq!(
        lost(call.join().unwrap()),
        (CloseReason::Requested, Delivery::Unknown)
    );
    assert!(daemon.join().unwrap());
}

#[test]
fn the_socket_closes_with_the_last_handle_even_after_a_call_was_given_up() {
    let (connection, daemon) = connect(&Options::default(), |daemon| {
        daemon.expect(CONNECT_GET_VERSION.number);
        let next = daemon.expect(CONNECT_GET_VERSION.number);
        daemon.reply(&next, &version_of(&next));
        daemon.receive().is_none()
    });
    let hurried: Connection = connection.within(SHORT);
    assert_eq!(timed_out(hurried.hypervisor_version()), Delivery::Unknown);
    drop(hurried);
    connection.hypervisor_version().unwrap();
    drop(connection);
    assert!(daemon.join().unwrap());
}

#[test]
fn a_guest_agent_gives_up_a_second_before_the_call_does() {
    let seconds = |call: &Incoming| {
        let at = call.payload.len() - 8;
        i32::from_be_bytes(call.payload[at..at + 4].try_into().unwrap())
    };
    let (connection, daemon) = connect(&Options::default(), move |daemon| {
        let hurried = seconds(&daemon.expect(DOMAIN_AGENT_COMMAND.number));
        let answered = [(); 4].map(|()| {
            let call = daemon.expect(DOMAIN_AGENT_COMMAND.number);
            daemon.reply(&call, &[0; 4]);
            seconds(&call)
        });
        (hurried, answered)
    });
    let error = connection
        .within(SHORT)
        .agent_command(&guest(), "{}", LONG)
        .unwrap_err();
    assert!(matches!(error, Error::TimedOut { limit, .. } if limit == SHORT));
    let ask = |patience| {
        connection
            .within(LONG)
            .agent_command(&guest(), "{}", patience)
    };
    let almost = LONG - Duration::from_millis(1_500);
    for patience in [Duration::from_secs(3), almost, LONG, Duration::MAX] {
        assert_eq!(ask(patience).unwrap(), None);
    }
    assert_eq!(daemon.join().unwrap(), (1, [3, 18, 19, 19]));
}
