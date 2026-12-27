use std::io::{self, BufRead, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream,
};
use tokio::runtime::Handle;
use tokio::sync::mpsc::unbounded_channel;
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::{Instant, sleep, timeout};

use crate::fakes::{
    Called, Device, Mood, Office, Running, TERM, lock, patiently, seconds, welcome_at,
};
use crate::node::agent::tests::hand_over;
use crate::node::{AgentSocket, Config, Wire};
use crate::panel::{Fault, Limits, Pipe, Session, Tunnel};
use crate::testing::Way;

const OK: &str = r#"{"ok":true}"#;
const REFUSAL: &str = r#"{"ok":false,"error":"host.error.policy"}"#;

async fn opened(session: &Session, tunnel: Tunnel) -> Pipe {
    session.open(tunnel).await.unwrap()
}

async fn refused(session: &Session, tunnel: Tunnel) -> Fault {
    session.open(tunnel).await.unwrap_err().key
}

async fn give(side: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) {
    patiently(side.write_all(bytes)).await.unwrap();
}

async fn take(side: &mut (impl AsyncRead + Unpin), count: usize) -> Vec<u8> {
    let mut heard = vec![0; count];
    patiently(side.read_exact(&mut heard)).await.unwrap();
    heard
}

async fn line(pipe: &mut Pipe) -> String {
    let mut line = String::new();
    patiently(BufReader::new(pipe).read_line(&mut line))
        .await
        .unwrap();
    line
}

async fn read(pipe: &mut Pipe) -> (String, bool) {
    let mut heard = Vec::new();
    let ended = patiently(pipe.read_to_end(&mut heard)).await.is_ok();
    (String::from_utf8(heard).unwrap(), ended)
}

async fn refuses(side: &mut (impl AsyncWrite + Unpin), bytes: &[u8], pause: Duration) {
    patiently(async {
        while side.write_all(bytes).await.is_ok() {
            sleep(pause).await;
        }
    })
    .await;
}

async fn called(office: &Office, session: &Session) -> (Pipe, Called) {
    let mut pipe = opened(session, Tunnel::Agent).await;
    let mut call = office.called().await;
    give(&mut pipe, b"{}\n").await;
    assert_eq!(call.request().await, "{}\n");
    (pipe, call)
}

async fn streaming(office: &Office, session: &Session) -> (Pipe, DuplexStream) {
    let mut pipe = opened(session, Tunnel::Stream).await;
    let mut call = office.called().await;
    give(&mut pipe, b"{}\n").await;
    let product = call.hand_over().await;
    assert_eq!(line(&mut pipe).await, format!("{OK}\n"));
    (pipe, product)
}

#[tokio::test(start_paused = true)]
async fn a_slow_operation_holds_up_no_other_and_the_65th_and_the_33rd_stream_are_turned_away() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    let began = Instant::now();
    let mut slow = called(&office, &session).await;
    let mut pipes = Vec::new();
    for _ in 1..64 {
        pipes.push(called(&office, &session).await);
    }
    let mut streams = Vec::new();
    for _ in 0..32 {
        streams.push(streaming(&office, &session).await);
    }
    for (pipe, call) in pipes.iter_mut().rev() {
        call.answer(OK).await;
        assert_eq!(line(pipe).await, format!("{OK}\n"));
    }
    assert_eq!(refused(&session, Tunnel::Agent).await, Fault::Busy);
    assert_eq!(refused(&session, Tunnel::Stream).await, Fault::Busy);
    for (pipe, product) in &mut streams {
        give(pipe, b"in").await;
        give(product, b"out").await;
        assert_eq!(take(product, 2).await, b"in");
        assert_eq!(take(pipe, 3).await, b"out");
    }
    slow.1.answer(OK).await;
    assert_eq!(line(&mut slow.0).await, format!("{OK}\n"));
    pipes.pop();
    streams.pop();
    called(&office, &session).await;
    streaming(&office, &session).await;
    assert_eq!(began.elapsed().as_secs(), 0);
    assert!(session.ask(seconds(5)).await);
}

#[tokio::test(start_paused = true)]
async fn a_node_counts_its_tunnels_too() {
    let office = Office::open_with(Limits {
        calls: 100,
        streams: 100,
        ..Limits::default()
    });
    let _node = office.node();
    let session = office.linked().await;
    for (tunnel, places) in [(Tunnel::Agent, 64), (Tunnel::Stream, 32)] {
        let mut held = Vec::new();
        for _ in 0..places {
            held.push(opened(&session, tunnel).await);
        }
        assert_eq!(refused(&session, tunnel).await, Fault::Busy);
        held.pop();
        opened(&session, tunnel).await;
    }
    assert!(session.ask(seconds(5)).await);
    assert!(!office.log.has("closed"));
}

#[tokio::test(start_paused = true)]
async fn a_node_waits_a_second_for_a_place_that_is_being_given_up() {
    let office = Office::open_with(Limits {
        calls: 100,
        ..Limits::default()
    });
    let _node = office.node();
    let session = office.linked().await;
    let mut held = Vec::new();
    for _ in 0..64 {
        held.push(opened(&session, Tunnel::Agent).await);
    }
    let (next, ()) = tokio::join!(session.open(Tunnel::Agent), async {
        sleep(seconds(1) / 2).await;
        held.pop();
    });
    assert!(next.is_ok());
}

#[tokio::test(start_paused = true)]
async fn readers_that_hang_in_every_tunnel_hold_up_neither_the_session_nor_an_operation() {
    static MEBIBYTE: [u8; 1024 * 1024] = [7; 1024 * 1024];
    for way in [Way::There, Way::Back] {
        let office = Office::open();
        let _node = office.node();
        let session = office.linked().await;
        let mut writers = JoinSet::new();
        let mut readers: Vec<Box<dyn Wire>> = Vec::new();
        for place in 0..95 {
            let (pipe, far): (_, Box<dyn Wire>) = if place < 63 {
                let (pipe, call) = called(&office, &session).await;
                (pipe, Box::new(call.wire))
            } else {
                let (pipe, product) = streaming(&office, &session).await;
                (pipe, Box::new(product))
            };
            let (mut from, to): (Box<dyn Wire>, _) = match way {
                Way::There => (Box::new(pipe), far),
                Way::Back => (far, Box::new(pipe) as Box<dyn Wire>),
            };
            writers.spawn(async move { from.write_all(&MEBIBYTE).await.map(|()| from) });
            readers.push(to);
        }
        let began = Instant::now();
        for _ in 0..12 {
            assert!(session.ask(seconds(5)).await);
            let (mut pipe, mut call) = called(&office, &session).await;
            call.answer(OK).await;
            assert_eq!(line(&mut pipe).await, format!("{OK}\n"));
            sleep(seconds(10)).await;
        }
        assert_eq!(began.elapsed().as_secs(), 120);
        assert!(writers.try_join_next().is_none());
        assert!(!office.log.has("closed") && !office.log.has("linked Off"));
        let beats = office.log.lines();
        let beats = beats.iter().filter(|line| line.starts_with("beat"));
        assert!(beats.count() >= 24);
        take(&mut readers[0], MEBIBYTE.len()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn pieces_of_a_byte_that_nobody_reads_do_not_cost_the_node_its_session() {
    const PIECES: usize = 140_000;
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    let mut pipe = opened(&session, Tunnel::Stream).await;
    let mut call = office.called().await;
    give(&mut pipe, b"{}\n").await;
    call.hand(Device {
        drips: PIECES,
        is_deaf: false,
    })
    .await;
    take(&mut pipe, OK.len() + 1).await;
    let (mut other, mut product) = streaming(&office, &session).await;
    for _ in 0..PIECES {
        give(&mut other, &[7]).await;
    }
    sleep(seconds(1)).await;
    assert!(session.ask(seconds(5)).await);
    take(&mut pipe, PIECES).await;
    take(&mut product, PIECES).await;
    assert!(!office.log.has("closed"));
}

#[tokio::test(start_paused = true)]
async fn pieces_of_a_byte_for_streams_given_up_do_not_cost_the_node_its_session() {
    const PIECES: u64 = 160_000;
    const FRAME: u64 = 10;
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    let cable = office.last_cable();
    let before = cable.passed(Way::There);
    while cable.passed(Way::There) - before < PIECES * FRAME {
        let mut pipe = opened(&session, Tunnel::Stream).await;
        let mut call = office.called().await;
        give(&mut pipe, b"{}\n").await;
        call.hand(Device {
            drips: 20_000,
            is_deaf: false,
        })
        .await;
        cable.freeze();
        sleep(seconds(1)).await;
        drop(pipe);
        cable.thaw();
    }
    sleep(seconds(1)).await;
    called(&office, &session).await;
    assert!(session.ask(seconds(5)).await);
    assert!(!office.log.has("closed"));
}

#[tokio::test(start_paused = true)]
async fn a_tunnel_nobody_waits_for_any_more_holds_no_place_and_does_not_reach_the_agent() {
    let office = Office::open_with(Limits {
        calls: 100,
        ..Limits::default()
    });
    let _node = office.node();
    let session = office.linked().await;
    let moment = Duration::from_millis(100);
    *lock(&office.shop.mood) = Mood::Hangs;
    let mut opening = JoinSet::new();
    for _ in 0..64 {
        let session = session.clone();
        opening.spawn(async move { session.open(Tunnel::Agent).await });
    }
    sleep(moment).await;
    assert!(opening.try_join_next().is_none());
    opening.shutdown().await;
    *lock(&office.shop.mood) = Mood::Answers;
    let given_up = Instant::now();
    let mut held = Vec::new();
    for _ in 0..64 {
        held.push(called(&office, &session).await);
    }
    assert_eq!(given_up.elapsed().as_secs(), 0);

    let waiting = timeout(moment, session.open(Tunnel::Agent)).await;
    assert!(waiting.is_err());
    held.pop();
    assert!(timeout(seconds(1), office.called()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn operations_given_up_by_the_hundred_do_not_cost_the_node_its_session() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    office.last_cable().freeze();
    for _ in 0..4 {
        let mut opening = JoinSet::new();
        for _ in 0..64 {
            let session = session.clone();
            opening.spawn(async move { session.open(Tunnel::Agent).await });
        }
        sleep(seconds(1)).await;
        opening.shutdown().await;
    }
    office.last_cable().thaw();
    office.last_cable().delay(Duration::from_millis(2));
    sleep(seconds(1)).await;
    let mut reached = 0;
    for _ in 0..400 {
        let mut opening = JoinSet::new();
        for _ in 0..64 {
            let session = session.clone();
            opening.spawn(async move { session.open(Tunnel::Agent).await });
        }
        sleep(Duration::from_millis(3)).await;
        assert!(opening.try_join_next().is_none());
        opening.shutdown().await;
        while timeout(Duration::from_millis(20), office.called())
            .await
            .is_ok()
        {
            reached += 1;
        }
    }
    assert!(reached >= 24_000, "{reached}");
    called(&office, &session).await;
    sleep(seconds(60)).await;
    assert!(session.ask(seconds(5)).await);
    assert!(!office.log.has("closed"));
}

#[tokio::test(start_paused = true)]
async fn a_wire_cut_at_any_byte_never_gives_a_whole_answer_that_was_not_given() {
    const ASKED: &str = "{\"op\":\"vm.list\"}\n";
    const ANSWER: [&str; 3] = ["{\"ok\":true,", "\"data\":[1,2,3,4,5,6,7,8]}", "\n"];
    let office = Office::open();
    let _node = office.node();
    let mut number = 0;
    let mut halves = 0;
    for way in [Way::Back, Way::There] {
        let mut whole = 0;
        for bytes in 0.. {
            number += 1;
            office.log.nth(number, "linked On").await;
            let session = office.desk.session();
            let mut pipe = opened(&session, Tunnel::Agent).await;
            let mut call = office.called().await;
            let cable = office.last_cable();
            cable.cut_after(way, cable.passed(way) + bytes);
            let agent = async move {
                let asked = call.request().await;
                if asked == ASKED {
                    for part in ANSWER {
                        let _ = call.wire.write_all(part.as_bytes()).await;
                        sleep(Duration::from_millis(1)).await;
                    }
                }
                asked
            };
            let _ = pipe.write_all(ASKED.as_bytes()).await;
            let ((heard, ended), asked) = tokio::join!(read(&mut pipe), agent);
            assert!(asked.is_empty() || asked == ASKED);
            assert!(ANSWER.concat().starts_with(&heard));
            assert!(!ended || heard.ends_with('\n'), "{bytes}: {heard:?}");
            halves += usize::from(!heard.is_empty() && !heard.ends_with('\n'));
            whole += usize::from(heard.ends_with('\n'));
            cable.cut();
            if whole > 3 {
                assert!(bytes > 40);
                break;
            }
        }
    }
    assert!(halves > 40);
}

#[tokio::test(start_paused = true)]
async fn a_wire_that_freezes_under_a_stream_is_an_error_at_the_panel_and_an_end_at_the_agent() {
    for after in [0, 7, 15] {
        let office = Office::open();
        let _node = office.node();
        let session = office.linked().await;
        let (mut pipe, mut product) = streaming(&office, &session).await;
        give(&mut product, b"half of it").await;
        take(&mut pipe, 10).await;
        sleep(seconds(after)).await;
        office.last_cable().freeze();
        let frozen = Instant::now();
        let (read, ()) = tokio::join!(
            async {
                let read = patiently(pipe.read(&mut [0; 1])).await;
                assert!(frozen.elapsed() <= seconds(30));
                read
            },
            async {
                assert_eq!(patiently(product.read(&mut [0; 1])).await.unwrap(), 0);
                assert!(frozen.elapsed() <= seconds(40), "{:?}", frozen.elapsed());
            }
        );
        assert!(read.is_err());
        assert_eq!(refused(&session, Tunnel::Agent).await, Fault::Unreachable);
    }
}

#[tokio::test(start_paused = true)]
async fn an_agent_that_is_not_there_is_known_before_the_request() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    for (mood, after) in [(Mood::Refuses, 0), (Mood::Hangs, 5)] {
        *lock(&office.shop.mood) = mood;
        for tunnel in [Tunnel::Agent, Tunnel::Stream] {
            let began = Instant::now();
            assert_eq!(refused(&session, tunnel).await, Fault::Unreachable);
            assert_eq!(began.elapsed().as_secs(), after);
        }
    }
    *lock(&office.shop.mood) = Mood::Answers;
    called(&office, &session).await;
    office.last_cable().freeze();
    let began = Instant::now();
    assert_eq!(refused(&session, Tunnel::Agent).await, Fault::Unreachable);
    assert_eq!(began.elapsed().as_secs(), 10);
}

#[tokio::test(start_paused = true)]
async fn an_abandoned_call_closes_the_connection_to_the_agent() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    for tunnel in [Tunnel::Agent, Tunnel::Stream] {
        for request in [&[b' '; 512 * 1024][..], &[b' '; 64 * 1024], b"{}\n"] {
            let mut calls = Vec::new();
            for _ in 0..64 {
                let mut pipe = match session.open(tunnel).await {
                    Ok(pipe) => pipe,
                    Err(error) => panic!("{tunnel:?} {}: {error}", request.len()),
                };
                calls.push(office.called().await);
                let written = timeout(seconds(1), pipe.write_all(request)).await;
                assert_eq!(written.is_ok(), request.len() < 512 * 1024);
            }
            let closed = async {
                for call in &mut calls {
                    call.closed().await;
                }
            };
            timeout(seconds(1), closed).await.unwrap();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_end_of_the_agent_is_an_end_and_the_end_of_the_panel_closes_the_agent() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    let (mut pipe, mut call) = called(&office, &session).await;
    call.answer(OK).await;
    drop(call);
    assert_eq!(read(&mut pipe).await, (format!("{OK}\n"), true));

    let (mut pipe, mut call) = called(&office, &session).await;
    give(&mut call.wire, b"half").await;
    take(&mut pipe, 4).await;
    pipe.shutdown().await.unwrap();
    call.closed().await;
    assert_eq!(read(&mut pipe).await, (String::new(), false));
}

#[tokio::test(start_paused = true)]
async fn a_refusal_that_comes_before_the_end_of_the_request_is_read() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    for tunnel in [Tunnel::Agent, Tunnel::Stream] {
        let mut pipe = opened(&session, tunnel).await;
        let mut call = office.called().await;
        let agent = async move {
            take(&mut call.wire, 100).await;
            call.answer(REFUSAL).await;
        };
        tokio::join!(give(&mut pipe, &[b' '; 1024 * 1024]), agent);
        assert_eq!(read(&mut pipe).await, (format!("{REFUSAL}\n"), true));
    }
}

#[tokio::test(start_paused = true)]
async fn an_agent_that_takes_nothing_and_says_nothing_is_given_up_in_ten_seconds() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    *lock(&office.shop.mood) = Mood::IsDeaf;
    for tunnel in [Tunnel::Agent, Tunnel::Stream] {
        let mut pipe = opened(&session, tunnel).await;
        let began = Instant::now();
        give(&mut pipe, b"{}\n").await;
        assert_eq!(read(&mut pipe).await, (String::new(), false));
        assert_eq!(began.elapsed().as_secs(), 10);
    }
}

#[tokio::test(start_paused = true)]
async fn a_dropped_stream_is_let_go_at_once_whether_it_was_silent_or_full() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    let tasks = Handle::current().metrics().num_alive_tasks();
    for round in 0..40 {
        let (mut pipe, mut product) = streaming(&office, &session).await;
        if round % 2 == 0 {
            let written = timeout(seconds(1), pipe.write_all(&[7; 512 * 1024])).await;
            assert!(written.is_err());
        }
        let began = Instant::now();
        drop(pipe);
        patiently(product.read_to_end(&mut Vec::new()))
            .await
            .unwrap();
        refuses(&mut product, b"news", Duration::from_millis(100)).await;
        assert_eq!(began.elapsed().as_secs(), 0);
    }
    sleep(seconds(1)).await;
    assert_eq!(Handle::current().metrics().num_alive_tasks(), tasks);
}

#[tokio::test(start_paused = true)]
async fn a_stream_the_panel_ended_has_ten_seconds_for_its_last_bytes_and_is_then_broken() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    let half = Duration::from_millis(500);
    let (mut pipe, mut product) = streaming(&office, &session).await;
    let began = Instant::now();
    give(&mut pipe, b"exit").await;
    pipe.shutdown().await.unwrap();
    assert_eq!(take(&mut product, 4).await, b"exit");
    assert_eq!(patiently(product.read(&mut [0; 1])).await.unwrap(), 0);
    refuses(&mut product, &[b'x'; 40 * 1024], half).await;
    assert_eq!(began.elapsed().as_secs(), 10);
    let (last, ended) = read(&mut pipe).await;
    assert!(last.len() > 255 * 1024 && !ended, "{} {ended}", last.len());

    let (mut pipe, mut product) = streaming(&office, &session).await;
    let began = Instant::now();
    give(&mut pipe, &[7; 64 * 1024]).await;
    pipe.shutdown().await.unwrap();
    refuses(&mut product, b"x", half).await;
    assert_eq!(began.elapsed().as_secs(), 10);
    assert!(!read(&mut pipe).await.1);
}

#[tokio::test(start_paused = true)]
async fn a_product_that_ended_its_output_gets_its_input_until_the_panel_falls_silent() {
    const PIECE: usize = 100_000;
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    for ends in [true, false] {
        let (mut pipe, mut product) = streaming(&office, &session).await;
        give(&mut product, b"the end").await;
        product.shutdown().await.unwrap();
        assert_eq!(read(&mut pipe).await, ("the end".to_owned(), true));
        for _ in 0..3 {
            give(&mut pipe, &[7; PIECE]).await;
            sleep(seconds(15)).await;
            take(&mut product, PIECE).await;
            sleep(seconds(9)).await;
        }
        let silent = Instant::now();
        let kept = if ends {
            give(&mut pipe, &[7; PIECE]).await;
            pipe.shutdown().await.unwrap();
            drop(pipe);
            take(&mut product, PIECE).await;
            None
        } else {
            Some(pipe)
        };
        assert_eq!(patiently(product.read(&mut [0; 1])).await.unwrap(), 0);
        assert_eq!(silent.elapsed().as_secs(), u64::from(!ends));
        if let Some(mut pipe) = kept {
            refuses(&mut pipe, b"late", Duration::from_millis(100)).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn what_the_panel_sends_ahead_of_the_answer_stops_at_the_window_and_is_not_lost() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    let mut pipe = opened(&session, Tunnel::Stream).await;
    let mut call = office.called().await;
    give(&mut pipe, b"{}\n").await;
    let early: Vec<u8> = (0..=250).cycle().take(300 * 1024).collect();
    let ahead = early.clone();
    let mut writing = tokio::spawn(async move {
        give(&mut pipe, &ahead).await;
        pipe
    });
    assert!(timeout(seconds(5), &mut writing).await.is_err());
    let mut product = call.hand_over().await;
    assert!(take(&mut product, early.len()).await == early);
    let mut pipe = patiently(writing).await.unwrap();
    assert_eq!(line(&mut pipe).await, format!("{OK}\n"));
}

#[tokio::test(start_paused = true)]
async fn what_was_written_before_the_end_of_a_dropped_stream_arrives() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    let tasks = Handle::current().metrics().num_alive_tasks();
    for (written, pause) in [(50_000, 0), (262_000, 5)] {
        let (mut pipe, mut product) = streaming(&office, &session).await;
        give(&mut pipe, &vec![7; written]).await;
        pipe.shutdown().await.unwrap();
        drop(pipe);
        give(&mut product, &[7; 4096]).await;
        sleep(seconds(pause)).await;
        let mut chunk = [0; 1024];
        let mut heard = 0;
        loop {
            match patiently(product.read(&mut chunk)).await.unwrap() {
                0 => break,
                read => heard += read,
            }
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(heard, written);
    }
    sleep(seconds(1)).await;
    assert_eq!(Handle::current().metrics().num_alive_tasks(), tasks);
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_opens_no_stream_is_passed_on_only_when_it_is_a_refusal() {
    let office = Office::open();
    let _node = office.node();
    let session = office.linked().await;
    for (said, passed, ended) in [
        (REFUSAL, format!("{REFUSAL}\n"), true),
        (OK, String::new(), false),
        ("[]", String::new(), false),
        ("not json", String::new(), false),
    ] {
        let mut pipe = opened(&session, Tunnel::Stream).await;
        let mut call = office.called().await;
        give(&mut pipe, b"{}\n").await;
        call.request().await;
        call.answer(said).await;
        assert_eq!(read(&mut pipe).await, (passed, ended), "{said}");
    }
}

#[tokio::test(start_paused = true)]
async fn nothing_reaches_the_agent_of_a_node_that_has_not_agreed_to_the_welcome() {
    let office = Office::open();
    let (written, writing) = mpsc::channel();
    *lock(&office.site.keep) = Box::new(move |_| {
        writing.recv().unwrap();
        Ok(())
    });
    let node = office.node();
    office.log.first("opened").await;
    called(&office, &office.desk.session()).await;
    assert!(!office.log.has("beat"));
    written.send(()).unwrap();
    office.log.first("beat").await;
    drop(written);
    node.stop().await;

    let office = Office::open();
    let (opening, mut answered) = unbounded_channel();
    *lock(&office.desk.opened) = Box::new(move |session| {
        let opening = opening.clone();
        tokio::spawn(async move {
            let refused = session.open(Tunnel::Agent).await.unwrap_err();
            opening.send(refused.key).unwrap();
        });
    });
    *lock(&office.desk.greet) = Box::new(|(_, hello)| welcome_at(TERM - 1, &hello));
    let _node = office.node();
    office.log.first("closed node: term").await;
    assert!(timeout(seconds(1), office.called()).await.is_err());
    let answered = patiently(answered.recv()).await;
    assert_eq!(answered, Some(Fault::Unreachable));
}

#[tokio::test(start_paused = true)]
async fn nothing_reaches_the_agent_of_a_node_that_has_said_goodbye() {
    let office = Office::open();
    let node = office.node();
    let session = office.linked().await;
    office.last_cable().delay(seconds(1) / 2);
    let (refused, ()) = tokio::join!(
        async {
            sleep(seconds(1) / 4).await;
            refused(&session, Tunnel::Agent).await
        },
        node.stop()
    );
    assert_eq!(refused, Fault::Unreachable);
    assert!(timeout(seconds(1), office.called()).await.is_err());
}

struct Socket(PathBuf);

impl Socket {
    fn bind(name: &str) -> (Self, UnixListener) {
        let name = format!("keel-link-{name}-{}.sock", std::process::id());
        let path = std::env::temp_dir().join(name);
        let listener = UnixListener::bind(&path).unwrap();
        (Self(path), listener)
    }

    fn node(&self, office: &Office) -> Running {
        office.node_with(Config {
            agent: Arc::new(AgentSocket::at(&self.0)),
            ..office.config()
        })
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).unwrap();
    }
}

#[tokio::test]
async fn a_refusal_of_an_agent_that_closes_with_bytes_unread_is_read() {
    let (socket, listener) = Socket::bind("refusal");
    let agent = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            stream.read_exact(&mut [0; 100]).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            stream.write_all(format!("{REFUSAL}\n").as_bytes()).unwrap();
        }
    });
    let office = Office::open();
    let _node = socket.node(&office);
    let session = office.linked().await;
    for tunnel in [Tunnel::Agent, Tunnel::Stream] {
        let heard = timeout(seconds(5), async {
            let mut pipe = opened(&session, tunnel).await;
            give(&mut pipe, &[b' '; 1024 * 1024]).await;
            read(&mut pipe).await
        });
        let heard = heard.await.unwrap();
        assert_eq!(heard, (format!("{REFUSAL}\n"), true), "{tunnel:?}");
    }
    spawn_blocking(move || agent.join().unwrap()).await.unwrap();
}

#[tokio::test]
async fn a_descriptor_of_the_agent_carries_bytes_both_ways_and_none_before_the_answer_is_lost() {
    let (socket, listener) = Socket::bind("descriptor");
    let agent = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut stream = io::BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        let (kernel, mut product) = UnixStream::pair().unwrap();
        product.write_all(b"login: ").unwrap();
        hand_over(
            stream.get_ref(),
            format!("{OK}\n").as_bytes(),
            &[kernel.as_fd()],
        );
        drop(kernel);
        let mut beyond = Vec::new();
        stream.read_to_end(&mut beyond).unwrap();
        let mut heard = [0; 9];
        product.read_exact(&mut heard).unwrap();
        product.write_all(b"password: ").unwrap();
        let mut last = Vec::new();
        product.read_to_end(&mut last).unwrap();
        (line, beyond, heard, last)
    });
    let office = Office::open();
    let node = socket.node(&office);
    let talked = timeout(seconds(10), async {
        let session = office.linked().await;
        let mut pipe = opened(&session, Tunnel::Stream).await;
        pipe.write_all(b"{}\nroo").await.unwrap();
        let mut heard = vec![0; OK.len() + 18];
        let (first, rest) = heard.split_at_mut(OK.len() + 8);
        pipe.read_exact(first).await.unwrap();
        pipe.write_all(b"t\nmore").await.unwrap();
        pipe.read_exact(rest).await.unwrap();
        drop(pipe);
        String::from_utf8(heard).unwrap()
    });
    let heard = talked.await.unwrap();
    assert_eq!(heard, format!("{OK}\nlogin: password: "));
    let agent = spawn_blocking(move || agent.join().unwrap());
    let (line, beyond, heard, last) = agent.await.unwrap();
    assert_eq!(line, "{}\n");
    assert!(beyond.is_empty());
    assert_eq!((&heard, &last[..]), (b"root\nmore", &b""[..]));
    node.stop().await;
}
