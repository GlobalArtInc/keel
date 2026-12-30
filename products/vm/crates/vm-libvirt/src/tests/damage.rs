use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::test_runner::Config;

use super::daemon::{LONG, answer, connect, encoded, guest, refusal, words};
use crate::packet::{Status, encode};
use crate::{CloseReason, Connection, Delivery, Error, Options, Result, XmlFlags};

const CASES: u32 = 1024;

type Question = (fn(&Connection) -> Result<()>, Status, Vec<u8>);

fn config() -> Config {
    let from_environment = Config::default();
    Config {
        cases: from_environment.cases.max(CASES),
        failure_persistence: None,
        ..from_environment
    }
}

fn questions() -> Vec<Question> {
    let text = [words(&[4]), b"vda1".to_vec()].concat();
    let domains = [
        words(&[2]),
        encoded(&guest()),
        encoded(&guest()),
        words(&[2]),
    ]
    .concat();
    let failures = [words(&[1]), text.clone(), words(&[2, 1])].concat();
    vec![
        (|c| c.domains().map(drop), Status::Ok, domains),
        (
            |c| c.domain(guest().uuid).map(drop),
            Status::Ok,
            encoded(&guest()),
        ),
        (|c| c.status(&guest()).map(drop), Status::Ok, words(&[3, 5])),
        (|c| c.disk_errors(&guest()).map(drop), Status::Ok, failures),
        (
            |c| c.xml(&guest(), XmlFlags::NONE).map(drop),
            Status::Ok,
            text,
        ),
        (|c| c.reset(&guest()), Status::Error, refusal(55)),
    ]
}

fn flip(bytes: &mut [u8], flips: &[(Index, u8)]) {
    for (at, value) in flips {
        if !bytes.is_empty() {
            let at = at.index(bytes.len());
            bytes[at] = *value;
        }
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_damaged_answer_ends_the_call_and_never_the_thread(
        question in any::<Index>(),
        cut in proptest::option::weighted(0.3, any::<Index>()),
        tail in proptest::option::weighted(0.3, vec(any::<u8>(), 1..40)),
        inside in vec((any::<Index>(), any::<u8>()), 0..3),
        outside in vec((any::<Index>(), any::<u8>()), 0..3),
        torn in proptest::option::weighted(0.2, any::<Index>()),
    ) {
        let (ask, status, mut payload) = questions().swap_remove(question.index(questions().len()));
        if let Some(cut) = cut {
            payload.truncate(cut.index(payload.len()));
        }
        payload.extend(tail.into_iter().flatten());
        flip(&mut payload, &inside);
        let (connection, daemon) = connect(&Options::default(), move |daemon| {
            let call = daemon.receive().unwrap();
            let mut bytes = encode(&answer(&call, status), &payload).unwrap();
            flip(&mut bytes, &outside);
            if let Some(torn) = torn {
                bytes.truncate(torn.index(bytes.len()));
            }
            daemon.send(&bytes)
        });
        let outcome = ask(&connection.within(LONG));
        prop_assert!(daemon.join().is_ok());
        if let Err(error) = outcome {
            prop_assert_ne!(error.delivery(), Some(Delivery::NotSent));
            let crashed = matches!(
                &error,
                Error::ConnectionLost { reason: CloseReason::Crashed, .. }
            );
            prop_assert!(!crashed && !matches!(error, Error::TimedOut { .. }), "{}", error);
        }
        connection.clone().close().ok();
        prop_assert_ne!(connection.closed(), Some(CloseReason::Crashed));
    }
}
