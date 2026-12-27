use std::net::IpAddr;
use std::sync::atomic::Ordering;

use http::StatusCode;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot::error::TryRecvError;
use tokio::time::{Instant, sleep, timeout};

use super::places::{Door, Evicted, Place, Places, door, newcomer};
use super::{Applied, Beaten, Fault, Greeting, Limits, Tunnel, foreign};
use crate::fakes::{
    INSTANCE, NODE, Office, PEER, beat, hello, ip, lock, panel_at, patiently, seconds, welcome,
};
use crate::message::{
    Apply, Approved, EnrolRefusal, EnrolReply, EnrolRequest, Hidden, NodeMessage, PanelMessage,
    Refusal,
};
use crate::pki::NodeKey;
use crate::talk::Talk;
use crate::tls::{ClientStream, EnrolTls, NodeTls};

async fn is_closed(stream: &mut (impl AsyncReadExt + Unpin)) -> bool {
    let mut rest = Vec::new();
    timeout(seconds(1), stream.read_to_end(&mut rest))
        .await
        .is_ok()
}

fn is_evicted(evicted: &mut Evicted) -> bool {
    matches!(evicted.try_recv(), Err(TryRecvError::Closed))
}

#[test]
fn a_handshake_takes_the_place_of_the_oldest_one_and_never_one_kept_for_a_node() {
    let limits = Limits {
        handshakes: 4,
        handshakes_of_network: 2,
        handshakes_of_known: 1,
        ..Limits::default()
    };
    let node = ip(200);
    let nets: Vec<IpAddr> = [
        "203.0.113.1",
        "::ffff:203.0.113.1",
        "203.0.113.1",
        "203.0.113.2",
        "2001:db8:0:1::1",
        "2001:db8:0:1:ffff::1",
        "2001:db8:0:2::1",
    ]
    .iter()
    .map(|address| address.parse().unwrap())
    .collect();
    let doors = Places::new();
    let mut enter = |address: IpAddr| {
        doors
            .enter(|crowd| Some(door(crowd, address, address == node, &limits)))
            .unwrap()
    };
    let mut held = vec![enter(node)];
    held.extend(nets.into_iter().map(&mut enter));
    let lost = |held: &mut Vec<(Place<Door>, Evicted)>| -> Vec<usize> {
        let held = held.iter_mut().enumerate();
        held.filter_map(|(place, (_, evicted))| is_evicted(evicted).then_some(place))
            .collect()
    };
    assert_eq!(lost(&mut held), [1, 2, 3]);
    let _second = enter(node);
    assert_eq!(lost(&mut held), [1, 2, 3, 4]);
}

#[test]
fn a_server_that_waits_for_the_administrator_keeps_its_place() {
    let limits = Limits {
        enrolments: 2,
        ..Limits::default()
    };
    let key = |_| NodeKey::generate().unwrap().fingerprint();
    let [first, second] = [0, 1].map(key);
    let newcomers = Places::new();
    let enter = |from| newcomers.enter(|crowd| newcomer(crowd, ip(from), &limits));
    let (waiting, mut waiting_evicted) = enter(1).unwrap();
    waiting.waits(first);
    let (_silent, mut silent_evicted) = enter(1).unwrap();
    let (another, _) = enter(2).unwrap();
    assert!(is_evicted(&mut silent_evicted) && !is_evicted(&mut waiting_evicted));
    another.waits(second);
    assert!(enter(3).is_none());
    another.waits(first);
    assert!(is_evicted(&mut waiting_evicted));
}

#[tokio::test(start_paused = true)]
async fn a_node_gets_in_while_strangers_hold_every_place_and_they_leave_in_ten_seconds() {
    let office = Office::open();
    lock(&office.desk.known).push(ip(1));
    let mut strangers: Vec<_> = (0..64)
        .map(|place| {
            let from = ip(10 + u8::try_from(place / 8).unwrap());
            office.net.connect(from, panel_at()).unwrap()
        })
        .collect();
    for _ in 0..8 {
        strangers.push(office.net.connect(ip(1), panel_at()).unwrap());
    }
    office.welcomed().await;
    sleep(seconds(10)).await;
    for stranger in &mut strangers {
        assert!(is_closed(stranger).await);
    }
}

#[tokio::test(start_paused = true)]
async fn a_certificate_that_says_nothing_keeps_neither_its_node_nor_itself_out() {
    let office = Office::open();
    let [former, own] = [0, 1].map(|_| office.tls(NODE));
    for tls in [&former, &own] {
        let mut silent = Vec::new();
        for _ in 0..6 {
            silent.push(office.puppet_with(tls).await);
        }
        let mut node = office.puppet_with(&own).await;
        let began = Instant::now();
        node.talk.say(&hello(NODE)).await.unwrap();
        let welcomed: Option<PanelMessage> = node.talk.next().await.unwrap();
        assert!(matches!(welcomed, Some(PanelMessage::Welcome(_))));
        assert!(silent[0].last_word().await.is_none());
        assert_eq!(began.elapsed().as_secs(), 0);
        assert!(silent[5].last_word().await.is_none());
        assert_eq!(began.elapsed().as_secs(), 10);
    }
}

#[tokio::test(start_paused = true)]
async fn a_certificate_does_not_take_the_place_of_another_one_of_its_node() {
    let office = Office::open();
    let mut node = office.puppet(NODE).await;
    let former = office.tls(NODE);
    let mut silent = Vec::new();
    for _ in 0..6 {
        silent.push(office.puppet_with(&former).await);
    }
    node.talk.say(&hello(NODE)).await.unwrap();
    let welcomed: Option<PanelMessage> = node.talk.next().await.unwrap();
    assert!(matches!(welcomed, Some(PanelMessage::Welcome(_))));
}

#[tokio::test(start_paused = true)]
async fn a_refused_connection_that_stays_does_not_hold_up_the_next_one() {
    let office = Office::open();
    *lock(&office.desk.greet) = Box::new(|_| Greeting::Refused(Refusal::Superseded));
    let former = office.tls(NODE);
    let began = Instant::now();
    let mut stay = Vec::new();
    for _ in 0..6 {
        let mut puppet = office.puppet_with(&former).await;
        puppet.talk.say(&hello(NODE)).await.unwrap();
        let refused: Option<PanelMessage> = puppet.talk.next().await.unwrap();
        assert!(matches!(refused, Some(PanelMessage::Refused { .. })));
        stay.push(puppet);
    }
    assert_eq!(began.elapsed().as_secs(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_node_is_believed_only_about_itself() {
    let office = Office::open();
    let NodeMessage::Hello(honest) = hello(NODE) else {
        unreachable!()
    };
    let mut lies = vec![NodeMessage::Hello(honest.clone()); 5];
    for (place, lie) in lies.iter_mut().enumerate() {
        let NodeMessage::Hello(lie) = lie else {
            unreachable!()
        };
        match place {
            0 => PEER.clone_into(&mut lie.node),
            1 => PEER.clone_into(&mut lie.instance),
            2 => lie.run = "a".repeat(257),
            3 => lie.boot = "a\u{1b}[2J".to_owned(),
            _ => lie.service = "a\nb".to_owned(),
        }
    }
    lies.push(beat(1));
    for lie in lies {
        let mut puppet = office.puppet(NODE).await;
        puppet.talk.say(&lie).await.unwrap();
        assert!(puppet.last_word().await.is_none());
    }
    let mut silent = office.puppet(NODE).await;
    let began = Instant::now();
    assert!(silent.last_word().await.is_none());
    assert_eq!(began.elapsed().as_secs(), 10);
    assert!(office.log.lines().is_empty());
}

#[tokio::test(start_paused = true)]
async fn what_is_not_the_protocol_ends_its_connection_and_nothing_else() {
    let office = Office::open();
    let deep = format!("{}\n", "[".repeat(10_000));
    let long = "a".repeat(70_000);
    for junk in [deep.as_str(), "not json\n", "[]\n", &long] {
        let mut puppet = office.puppet(NODE).await;
        puppet.talk.raw(junk.as_bytes()).await;
        assert!(puppet.last_word().await.is_none());
    }
    let wire = office.net.connect(ip(1), panel_at()).unwrap();
    let mut stream = office.tls(NODE).connect(wire).await.unwrap();
    stream.write_all(&[0xff; 4096]).await.unwrap();
    assert!(is_closed(&mut stream).await);
    let mut stranger = office.net.connect(ip(2), panel_at()).unwrap();
    stranger.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    assert!(is_closed(&mut stranger).await);
    assert!(office.log.lines().is_empty());

    let mut puppet = office.welcomed().await;
    puppet.talk.raw(deep.as_bytes()).await;
    let last = puppet.last_word().await;
    assert!(matches!(last, Some(PanelMessage::Bye { reason }) if reason == "malformed"));
    office.welcomed().await;
}

#[tokio::test(start_paused = true)]
async fn a_session_ends_when_beats_come_too_often_or_stop() {
    let facts = NodeMessage::Facts { agent: json!({}) };
    for (message, pauses, reason, after) in [
        (beat(1), vec![0, 0, 0], "frequent", 0),
        (beat(1), vec![0, 4, 4, 4, 4, 4, 4], "frequent", 24),
        (beat(1), vec![0, 10, 10], "silent", 50),
        (beat(1), vec![], "silent", 30),
        (beat(1), vec![0, 0, 5, 5, 5], "silent", 45),
        (facts.clone(), vec![0, 0, 0], "frequent", 0),
        (facts, vec![10, 10], "silent", 30),
    ] {
        let office = Office::open();
        let mut puppet = office.welcomed().await;
        let began = Instant::now();
        for pause in &pauses {
            sleep(seconds(*pause)).await;
            let _ = puppet.talk.say(&message).await;
        }
        let (at, line) = office.log.first("closed").await;
        assert_eq!(line, format!("closed {reason}"), "{pauses:?}");
        assert_eq!((at - began).as_secs(), after, "{pauses:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn messages_of_an_unknown_kind_are_passed_over_until_there_are_too_many() {
    let office = Office::open();
    office.desk.enrolling.store(true, Ordering::Relaxed);
    let unknown = json!({"type": "news"});
    let mut puppet = office.welcomed().await;
    for _ in 0..61 {
        puppet.talk.say(&unknown).await.unwrap();
    }
    sleep(seconds(1)).await;
    puppet.talk.say(&unknown).await.unwrap();
    sleep(seconds(1) / 1000).await;
    assert!(!office.log.has("closed"));
    puppet.talk.say(&unknown).await.unwrap();
    assert_eq!(office.log.first("closed").await.1, "closed frequent");

    let mut greeted = office.puppet(NODE).await;
    let mut newcomer = newcomer_at(&office, ip(1)).await;
    let began = Instant::now();
    for _ in 0..61 {
        greeted.talk.say(&unknown).await.unwrap();
        newcomer.say(&unknown).await.unwrap();
    }
    let _ = greeted.talk.say(&unknown).await;
    let _ = newcomer.say(&unknown).await;
    assert!(greeted.last_word().await.is_none());
    assert!(!matches!(newcomer.next::<EnrolReply>().await, Ok(Some(_))));
    assert_eq!(began.elapsed().as_secs(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_answer_to_a_question_is_a_beat_of_a_node_that_is_still_there() {
    let office = Office::open();
    let mut puppet = office.welcomed().await;
    let session = office.desk.session();
    let began = Instant::now();
    for _ in 0..4 {
        let (answered, ()) = tokio::join!(session.ask(seconds(5)), puppet.answer(1));
        assert!(answered);
    }
    assert_eq!(began.elapsed().as_secs(), 0);

    let cable = office.last_cable();
    cable.freeze();
    puppet.talk.say(&beat(2)).await.unwrap();
    assert!(!session.ask(seconds(5)).await);
    assert_eq!(began.elapsed().as_secs(), 5);

    drop(puppet);
    let (answered, ()) = tokio::join!(session.ask(seconds(5)), async { cable.thaw() });
    assert!(!answered);
    session.ended().await;
    assert!(!session.ask(seconds(5)).await);
    assert!(began.elapsed() < seconds(10));
}

#[tokio::test(start_paused = true)]
async fn the_answers_of_a_node_that_opens_no_tunnel_are_told_apart() {
    let office = Office::open();
    let mut puppet = office.welcomed().await;
    let session = office.desk.session();
    for (status, key) in [
        (StatusCode::NOT_FOUND, Fault::Unknown),
        (StatusCode::TOO_MANY_REQUESTS, Fault::Busy),
        (StatusCode::SERVICE_UNAVAILABLE, Fault::Unreachable),
        (StatusCode::ACCEPTED, Fault::Unreachable),
    ] {
        let (refused, ()) = tokio::join!(session.open(Tunnel::Agent), async {
            let offer = patiently(puppet.offers.recv()).await.unwrap();
            offer.refuse(status);
        });
        assert_eq!(refused.unwrap_err().key, key, "{status}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_node_is_greeted_on_one_connection_at_a_time() {
    let office = Office::open();
    *lock(&office.desk.greet) = Box::new(|_| Greeting::Ask);
    let tls = office.tls(NODE);
    let mut first = office.puppet_with(&tls).await;
    first.talk.say(&hello(NODE)).await.unwrap();
    office.log.nth(3, "greet").await;
    for _ in 0..6 {
        let mut second = office.puppet_with(&tls).await;
        second.talk.say(&hello(NODE)).await.unwrap();
        assert!(second.last_word().await.is_none());
    }
    assert_eq!(office.log.lines().len(), 3);

    *lock(&office.desk.greet) = Box::new(|(_, hello)| welcome(&hello));
    let welcomed: Option<PanelMessage> = first.talk.next().await.unwrap();
    assert!(matches!(welcomed, Some(PanelMessage::Welcome(_))));

    *lock(&office.desk.greet) = Box::new(|_| Greeting::Ask);
    let mut undecided = office.puppet(NODE).await;
    undecided.talk.say(&hello(NODE)).await.unwrap();
    let began = Instant::now();
    assert!(undecided.last_word().await.is_none());
    assert_eq!(began.elapsed().as_secs(), 15);
    assert!(!office.log.has("closed"));

    *lock(&office.desk.greet) = Box::new(|_| Greeting::Refused(Refusal::Copied));
    let mut copy = office.puppet(NODE).await;
    copy.talk.say(&hello(NODE)).await.unwrap();
    let refused = copy.last_word().await;
    assert!(matches!(
        refused,
        Some(PanelMessage::Refused {
            reason: Refusal::Copied
        })
    ));
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_waits_for_the_decision_does_not_give_its_place_to_silent_ones() {
    let office = Office::open();
    *lock(&office.desk.greet) = Box::new(|_| Greeting::Ask);
    let tls = office.tls(NODE);
    let mut waiting = office.puppet_with(&tls).await;
    waiting.talk.say(&hello(NODE)).await.unwrap();
    office.log.first("greet").await;
    let mut silent = Vec::new();
    for _ in 0..5 {
        silent.push(office.puppet_with(&tls).await);
    }
    let began = Instant::now();
    assert!(silent[0].last_word().await.is_none());
    assert_eq!(began.elapsed().as_secs(), 0);
    *lock(&office.desk.greet) = Box::new(|(_, hello)| welcome(&hello));
    let welcomed: Option<PanelMessage> = waiting.talk.next().await.unwrap();
    assert!(matches!(welcomed, Some(PanelMessage::Welcome(_))));
}

#[tokio::test(start_paused = true)]
async fn a_certificate_without_a_decision_does_not_hold_up_another_one_of_its_node() {
    let office = Office::open();
    let former = office.identity(NODE);
    let undecided = former.key.fingerprint();
    *lock(&office.desk.greet) = Box::new(move |(shown, hello)| {
        if shown.fingerprint == undecided {
            Greeting::Ask
        } else {
            welcome(&hello)
        }
    });
    let former = NodeTls::new(&former).unwrap();
    let mut asking = office.puppet_with(&former).await;
    asking.talk.say(&hello(NODE)).await.unwrap();
    office.log.nth(2, "greet").await;
    let began = Instant::now();
    office.welcomed().await;
    assert_eq!(began.elapsed().as_secs(), 0);
    office.log.nth(4, "greet").await;
}

#[tokio::test(start_paused = true)]
async fn every_session_that_was_opened_is_closed_once_whatever_ends_it() {
    for (line, last) in [
        ("closed lost", None),
        ("closed revoked", Some("revoked")),
        ("closed copied", Some("copied")),
        ("closed node: revoked by me", Some("node: revoked by me")),
        ("closed abandoned", None),
    ] {
        let office = Office::open();
        let mut puppet = office.welcomed().await;
        let session = office.desk.session();
        match line {
            "closed revoked" => {
                session.close("revoked");
                session.close("again");
            }
            "closed copied" => {
                *lock(&office.desk.beat) = Box::new(|_| Beaten::Close("copied".to_owned()));
                puppet.talk.say(&beat(1)).await.unwrap();
            }
            "closed abandoned" => office.listening.abort(),
            "closed lost" => office.last_cable().cut(),
            _ => {
                let reason = "revoked\nby me".to_owned();
                puppet.talk.say(&NodeMessage::Bye { reason }).await.unwrap();
            }
        }
        match (puppet.last_word().await, last) {
            (Some(PanelMessage::Bye { reason }), Some(last)) => assert_eq!(reason, last),
            (heard, last) => assert!(heard.is_none() && last.is_none(), "{line}"),
        }
        assert_eq!(office.log.first("closed").await.1, line);
        session.ended().await;
        sleep(seconds(60)).await;
        let closed = office.log.lines();
        let closed = closed.iter().filter(|line| line.starts_with("closed"));
        assert_eq!(closed.count(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn a_database_that_hangs_holds_up_neither_the_ack_nor_a_revocation() {
    let office = Office::open();
    office.desk.hangs.store(true, Ordering::Relaxed);
    let mut puppet = office.welcomed().await;
    let began = Instant::now();
    puppet.talk.say(&beat(1)).await.unwrap();
    let ack: Option<PanelMessage> = puppet.talk.next().await.unwrap();
    assert!(matches!(
        ack,
        Some(PanelMessage::Ack {
            seq: 1,
            recorded: false,
            ..
        })
    ));
    assert_eq!(began.elapsed().as_secs(), 10);
    puppet.talk.say(&beat(2)).await.unwrap();
    office.log.nth(2, "beat").await;
    office.desk.session().close("revoked");
    office.log.first("closed revoked").await;
    assert_eq!(began.elapsed().as_secs(), 10);
}

#[tokio::test(start_paused = true)]
async fn a_node_answers_while_the_database_hangs_and_its_last_beat_waits_its_turn() {
    let office = Office::open();
    office.desk.hangs.store(true, Ordering::Relaxed);
    let mut puppet = office.welcomed().await;
    let began = Instant::now();
    puppet.talk.say(&beat(1)).await.unwrap();
    office.log.first("beat").await;
    let session = office.desk.session();
    let (answered, ()) = tokio::join!(session.ask(seconds(5)), puppet.answer(2));
    assert!(answered);
    sleep(seconds(5)).await;
    puppet.talk.say(&beat(3)).await.unwrap();
    for (number, after) in [(1, 10), (3, 20)] {
        let ack: Option<PanelMessage> = puppet.talk.next().await.unwrap();
        assert!(matches!(ack, Some(PanelMessage::Ack { seq, .. }) if seq == number));
        assert_eq!(began.elapsed().as_secs(), after);
    }
}

#[tokio::test(start_paused = true)]
async fn a_certificate_is_issued_once_for_each_renewal_that_was_asked_for() {
    let office = Office::open();
    *lock(&office.desk.renew) = Box::new(|_| Some("certificate".to_owned()));
    let public_key = NodeKey::generate().unwrap().public_key().clone();
    let renewed = |id: &str| NodeMessage::Renewed {
        id: id.to_owned(),
        public_key: public_key.clone(),
    };
    let mut puppet = office.welcomed().await;
    let session = office.desk.session();
    assert!(session.renew("first") && !session.renew("second"));
    let asked: Option<PanelMessage> = puppet.talk.next().await.unwrap();
    assert!(matches!(asked, Some(PanelMessage::Renew { id }) if id == "first"));
    puppet.talk.say(&renewed("first")).await.unwrap();
    let issued: Option<PanelMessage> = puppet.talk.next().await.unwrap();
    assert!(matches!(issued, Some(PanelMessage::Issued { id, .. }) if id == "first"));
    puppet.talk.say(&renewed("first")).await.unwrap();
    assert_eq!(office.log.first("closed").await.1, "closed renewal");

    let mut puppet = office.welcomed().await;
    assert!(office.desk.session().renew("third"));
    puppet.talk.say(&renewed("second")).await.unwrap();
    office.log.nth(2, "closed renewal").await;
    assert_eq!(office.log.nth(1, "renewed").await.1, "renewed first");
    assert!(!office.log.has("renewed second"));
}

#[test]
fn the_facts_of_a_node_are_cut_to_what_a_panel_can_show() {
    let names: Vec<String> = (0..1000).map(|number| format!("vm.op{number}")).collect();
    let mut operations = vec![json!("a".repeat(129)), json!(7), json!("vm\u{7}")];
    operations.extend(names.iter().map(|name| json!(name)));
    let facts = foreign::facts(json!({
        "run": "agent 1",
        "policyError": format!("line 1\n{}", "b".repeat(300)),
        "trial": {"version": "1\u{1b}[2J", "steps": [1, null, "c\td"]},
        "ops": operations,
    }))
    .unwrap();
    assert_eq!(facts["run"], "agent 1");
    let error = facts["policyError"].as_str().unwrap();
    assert!(error.starts_with("line 1 bbb") && error.len() == 256);
    assert_eq!(
        facts["trial"],
        json!({"version": "1 [2J", "steps": [1, null, "c d"]})
    );
    let kept: Vec<Value> = names[..512].iter().map(|name| json!(name)).collect();
    assert_eq!(facts["ops"], Value::Array(kept));
    assert_eq!(foreign::facts(json!(["ops"])), None);
}

async fn newcomer_at(office: &Office, from: IpAddr) -> Talk<ClientStream<tokio::io::DuplexStream>> {
    let tls = EnrolTls::new(office.authority.fingerprint()).unwrap();
    let wire = office.net.connect(from, panel_at()).unwrap();
    Talk::new(tls.connect(wire).await.unwrap().stream)
}

fn application(key: &NodeKey) -> EnrolRequest {
    EnrolRequest::Apply(Box::new(Apply {
        key: Hidden::new("NODE-AAAA-BBBB-CCCC-DDDD"),
        public_key: key.public_key().clone(),
        name: "node-1".to_owned(),
        os: "Debian 13".to_owned(),
        version: "0.9.0".to_owned(),
        arch: "x86_64".to_owned(),
        boot: "boot 1".to_owned(),
        time: 1_000,
        keep: None,
    }))
}

#[tokio::test(start_paused = true)]
async fn one_address_does_not_take_the_place_of_a_server_from_another() {
    let office = Office::open();
    office.desk.enrolling.store(true, Ordering::Relaxed);
    *lock(&office.desk.apply) = Box::new(|_| Applied::Waiting);
    let mut server = newcomer_at(&office, ip(1)).await;
    let mut strangers = Vec::new();
    for _ in 0..20 {
        strangers.push(newcomer_at(&office, ip(2)).await);
    }
    server
        .say(&application(&NodeKey::generate().unwrap()))
        .await
        .unwrap();
    let waiting = server.next::<EnrolReply>().await;
    assert!(matches!(waiting, Ok(Some(EnrolReply::Waiting { .. }))));
}

#[tokio::test(start_paused = true)]
async fn the_fifth_silent_connection_of_a_network_takes_the_place_of_its_first() {
    let office = Office::open();
    office.desk.enrolling.store(true, Ordering::Relaxed);
    let mut servers = Vec::new();
    for _ in 0..5 {
        servers.push(newcomer_at(&office, ip(2)).await);
    }
    let began = Instant::now();
    for (server, after) in servers.iter_mut().zip([0, 30, 30, 30, 30]) {
        assert!(!matches!(server.next::<EnrolReply>().await, Ok(Some(_))));
        assert_eq!(began.elapsed().as_secs(), after);
    }
}

#[tokio::test(start_paused = true)]
async fn a_server_enrols_only_while_somebody_is_invited() {
    let office = Office::open();
    let tls = EnrolTls::new(office.authority.fingerprint()).unwrap();
    let wire = office.net.connect(ip(1), panel_at()).unwrap();
    assert!(tls.connect(wire).await.is_err());

    office.desk.enrolling.store(true, Ordering::Relaxed);
    let mut silent = newcomer_at(&office, ip(1)).await;
    let began = Instant::now();
    assert!(matches!(silent.next::<EnrolReply>().await, Ok(None)));
    assert_eq!(began.elapsed().as_secs(), 30);

    let mut wrong = newcomer_at(&office, ip(1)).await;
    let began = Instant::now();
    let key = NodeKey::generate().unwrap();
    wrong.say(&application(&key)).await.unwrap();
    let refused = wrong.next::<EnrolReply>().await.unwrap();
    assert!(matches!(
        refused,
        Some(EnrolReply::Refused {
            reason: EnrolRefusal::Key
        })
    ));
    assert_eq!(began.elapsed().as_secs(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_server_waits_until_the_administrator_decides_and_its_clock_goes_on() {
    let office = Office::open();
    office.desk.enrolling.store(true, Ordering::Relaxed);
    *lock(&office.desk.apply) = Box::new(|_| Applied::Waiting);
    let key = NodeKey::generate().unwrap();
    let mut first = newcomer_at(&office, ip(1)).await;
    first.say(&application(&key)).await.unwrap();
    let mut seen = Vec::new();
    let began = Instant::now();
    for _ in 0..3 {
        let waiting = first.next::<EnrolReply>().await.unwrap();
        assert!(matches!(waiting, Some(EnrolReply::Waiting { .. })));
        seen.push(began.elapsed().as_secs());
    }
    assert_eq!(seen, [0, 20, 40]);
    assert_eq!(office.log.first("apply 4100").await.1, "apply 41000");

    let mut again = newcomer_at(&office, ip(1)).await;
    again.say(&application(&key)).await.unwrap();
    let waiting = again.next::<EnrolReply>().await.unwrap();
    assert!(matches!(waiting, Some(EnrolReply::Waiting { .. })));
    assert!(!matches!(first.next::<EnrolReply>().await, Ok(Some(_))));

    *lock(&office.desk.apply) = Box::new(|_| {
        Applied::Approved(Approved {
            node: NODE.to_owned(),
            instance: INSTANCE.to_owned(),
            certificate: Hidden::new("certificate"),
            authority: Hidden::new("authority"),
        })
    });
    let began = Instant::now();
    let approved = again.next::<EnrolReply>().await.unwrap();
    assert!(matches!(approved, Some(EnrolReply::Approved(_))));
    assert!(began.elapsed() <= seconds(2));
}
