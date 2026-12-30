use std::os::unix::net::UnixListener;
use std::thread;
use std::time::Duration;

use super::daemon::{Daemon, LONG, SHORT, answer, open, refusal, words};
use crate::packet::{Status, encode};
use crate::procedure::{AUTH_LIST, CONNECT_CLOSE, CONNECT_OPEN, CONNECT_SUPPORTS_FEATURE};
use crate::{CloseReason, Connection, Errno, ErrorCode, OpenError, Options};

#[test]
fn a_connection_is_opened_through_a_path_and_closed_politely() {
    let path = std::env::temp_dir().join(format!("keel-vm-libvirt-{}", std::process::id()));
    let missing = Connection::open(&path, &Options::default()).unwrap_err();
    assert_eq!(
        missing,
        OpenError::Connect {
            path: path.clone(),
            cause: Errno::NOENT
        }
    );
    let listener = UnixListener::bind(&path).unwrap();
    let daemon = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let mut daemon = Daemon { socket };
        daemon.greet();
        let call = daemon.expect(CONNECT_CLOSE.number);
        daemon.reply(&call, &[]);
        daemon.receive().is_none()
    });
    let connection = Connection::open(&path, &Options::default()).unwrap();
    std::fs::remove_file(&path).unwrap();
    connection.close().unwrap();
    assert!(daemon.join().unwrap());
}

#[test]
fn an_opening_that_is_refused_says_why_and_closes_the_socket() {
    type Script = fn(&mut Daemon);
    let scripts: [(Script, OpenError); 4] = [
        (
            |daemon| {
                let call = daemon.expect(AUTH_LIST.number);
                daemon.reply(&call, &words(&[1, 2]));
            },
            OpenError::AuthenticationRequired(vec![2]),
        ),
        (
            |daemon| {
                let call = daemon.expect(AUTH_LIST.number);
                daemon.reply(&call, &words(&[1, 0]));
                let call = daemon.expect(CONNECT_OPEN.number);
                let bytes = encode(&answer(&call, Status::Error), &refusal(88)).unwrap();
                daemon.send(&bytes).unwrap();
            },
            OpenError::Refused(crate::RemoteError {
                code: ErrorCode::ACCESS_DENIED,
                message: "refused".into(),
            }),
        ),
        (
            |daemon| {
                let call = daemon.expect(AUTH_LIST.number);
                daemon.reply(&call, &words(&[1, 0]));
                let call = daemon.expect(CONNECT_OPEN.number);
                daemon.reply(&call, &[]);
                let call = daemon.expect(CONNECT_SUPPORTS_FEATURE.number);
                daemon.reply(&call, &words(&[0]));
            },
            OpenError::NoKeepAlive,
        ),
        (
            |daemon| {
                let call = daemon.expect(AUTH_LIST.number);
                daemon.reply(&call, &words(&[21]));
            },
            OpenError::Malformed(crate::XdrError::TooLong {
                length: 21,
                limit: 20,
            }),
        ),
    ];
    for (script, expected) in scripts {
        let (connection, daemon) = open(&Options::default(), move |daemon| {
            script(daemon);
            daemon.receive().is_none()
        });
        assert_eq!(connection.unwrap_err(), expected);
        assert!(daemon.join().unwrap());
    }
}

#[test]
fn a_daemon_that_leaves_during_the_opening_is_a_lost_connection() {
    for answered in 0..3 {
        let (connection, daemon) = open(&Options::default(), move |daemon| {
            for payload in [words(&[1, 0]), Vec::new()].iter().take(answered) {
                let call = daemon.receive().unwrap();
                daemon.reply(&call, payload);
            }
            let call = daemon.receive().unwrap();
            let bytes = encode(&answer(&call, Status::Ok), &words(&[1])).unwrap();
            daemon.send(&bytes[..bytes.len() - 1]).unwrap();
        });
        assert_eq!(
            connection.unwrap_err(),
            OpenError::Lost(CloseReason::PeerClosed)
        );
        daemon.join().unwrap();
    }
}

#[test]
fn a_daemon_that_never_finishes_the_opening_does_not_hold_it() {
    let options = Options {
        open_limit: SHORT,
        ..Options::default()
    };
    let (connection, daemon) = open(&options, |daemon| {
        let call = daemon.expect(AUTH_LIST.number);
        for byte in encode(&answer(&call, Status::Ok), &words(&[1, 0])).unwrap() {
            if daemon.send(&[byte]).is_err() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        daemon.receive().is_none()
    });
    assert_eq!(connection.unwrap_err(), OpenError::TimedOut(SHORT));
    assert!(daemon.join().unwrap());
}

#[test]
fn extreme_keepalive_options_are_bounded() {
    let endless = Options {
        keep_alive_interval: Duration::MAX,
        keep_alive_count: 0,
        ..Options::default()
    };
    let (connection, daemon) = open(&endless, |daemon| {
        daemon.greet();
        let call = daemon.receive().unwrap();
        daemon.reply(&call, &12_009_000_u64.to_be_bytes());
    });
    let connection = connection.unwrap();
    assert_eq!(connection.library_version().unwrap().minor, 9);
    daemon.join().unwrap();

    let disabled = Options {
        keep_alive_interval: Duration::ZERO,
        ..Options::default()
    };
    let (connection, daemon) = open(&disabled, |daemon| {
        daemon.greet();
        let call = daemon.receive().unwrap();
        let quiet = daemon.quiet(SHORT);
        daemon.reply(&call, &12_009_000_u64.to_be_bytes());
        quiet
    });
    let connection = connection.unwrap();
    assert_eq!(connection.library_version().unwrap().minor, 9);
    assert!(daemon.join().unwrap());

    let hasty = Options {
        keep_alive_interval: SHORT,
        keep_alive_count: 0,
        ..Options::default()
    };
    let (connection, daemon) = open(&hasty, |daemon| {
        daemon.greet();
        while daemon.receive().is_some() {}
    });
    let error = connection.unwrap().within(LONG).library_version();
    assert!(
        matches!(
            &error,
            Err(crate::Error::ConnectionLost {
                reason: CloseReason::PeerSilent { pings: 1, .. },
                ..
            })
        ),
        "{error:?}"
    );
    daemon.join().unwrap();
}
