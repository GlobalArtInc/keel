use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use futures::StreamExt;
use http::StatusCode;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::task::yield_now;
use tokio::time::{Instant, advance, sleep, timeout};

use super::{Address, Change, Config, Credentials, EnrolError, Next, apply, pause, run};
use crate::fakes::{INSTANCE, NODE, Office, PEER, TERM, ip, lock, seconds, welcome, welcome_at};
use crate::http2::{self, Alive, Requests, SESSION, TunnelError};
use crate::message::{Apply, Approved, EnrolRefusal, EnrolReply, Hidden, NodeMessage, Refusal};
use crate::panel::{Applied, Beaten, Greeting, Limits, Listener, listen};
use crate::pki::{Authority, NodeKey, PublicKey};
use crate::talk::{Talk, millis};
use crate::testing::NetListener;
use crate::tls::{Accepted, PanelTls};

type Issue = Box<dyn Fn(&[u8]) -> String + Send>;

impl Office {
    fn issuing(&self) -> impl Fn(&[u8]) -> String + Send + use<> {
        let certificate = self.authority.certificate_pem();
        let again = Authority::open(INSTANCE, certificate, &self.authority.key_pem()).unwrap();
        let now = self.now.clone();
        move |key| {
            let key = PublicKey::from_bytes(key).unwrap();
            again.node(NODE, &key, now()).unwrap().certificate
        }
    }
}

#[test]
fn the_pauses_grow_to_half_a_minute_and_a_refusal_has_its_own() {
    let ladder: Vec<u64> = (0..8)
        .map(|attempt| pause(attempt, None).as_secs())
        .collect();
    assert_eq!(ladder, [0, 1, 2, 4, 8, 16, 30, 30]);
    assert_eq!(pause(u32::MAX, None), seconds(30));
    for reason in [
        Refusal::Superseded,
        Refusal::Unknown,
        Refusal::Waiting,
        Refusal::Copied,
        Refusal::Panel,
        Refusal::Unfamiliar,
    ] {
        assert_eq!(pause(0, Some(reason)), seconds(60));
    }
    assert_eq!(pause(0, Some(Refusal::Revoked)), seconds(3600));
}

#[tokio::test(start_paused = true)]
async fn the_number_and_its_proof_are_on_the_disk_before_the_first_beat() {
    let office = Office::open();
    let (written, writing) = mpsc::channel();
    *lock(&office.site.keep) = Box::new(move |_| {
        writing.recv().unwrap();
        Ok(())
    });
    let node = office.node();
    assert_eq!(office.log.first("keep").await.1, "keep 1, proof of 1");
    for _ in 0..1000 {
        yield_now().await;
    }
    assert!(!office.log.has("beat"));
    written.send(()).unwrap();
    assert_eq!(office.log.first("beat").await.1, "beat 1 Up");
    node.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_node_comes_back_with_the_last_number_and_its_proof() {
    let office = Office::open();
    let _node = office.node();
    for number in 1..4 {
        office.log.first(&format!("beat {number}")).await;
        office.last_cable().cut();
        let greeted = office.log.nth(number + 1, "greet").await.1;
        let shown = format!("greet {number} with proof of {number} as");
        assert!(greeted.starts_with(&shown), "{greeted}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_number_or_a_term_that_was_not_saved_is_never_confirmed() {
    for (unsaved, shown) in [("Session", "greet 0"), ("Term", "greet 3")] {
        let office = Office::open();
        *lock(&office.desk.greet) = Box::new(|(_, hello)| welcome_at(TERM + 1, &hello));
        *lock(&office.site.keep) = Box::new(move |change| {
            if format!("{change:?}").starts_with(unsaved) {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
            Ok(())
        });
        let _node = office.node();
        let (_, reason) = office.log.nth(3, "linked Off").await;
        assert!(reason.contains("could not be saved"), "{reason}");
        office.log.nth(3, "closed node: disk").await;
        assert!(office.log.nth(4, "greet").await.1.starts_with(shown));
        assert!(!office.log.has("beat"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_proof_that_would_not_fit_into_a_hello_is_never_kept() {
    let office = Office::open();
    *lock(&office.desk.greet) = Box::new(|(_, hello)| match welcome(&hello) {
        Greeting::Welcome {
            term,
            session,
            keel,
            ..
        } => Greeting::Welcome {
            term,
            session,
            proof: Hidden::new("p".repeat(257)),
            keel,
        },
        other => other,
    });
    let _node = office.node();
    office.log.first("closed node: proof").await;
    *lock(&office.desk.greet) = Box::new(|(_, hello)| welcome(&hello));
    office.log.first("beat 1").await;
    let lines = office.log.lines();
    let kept = lines.iter().filter(|line| line.starts_with("keep"));
    assert_eq!(kept.collect::<Vec<_>>(), ["keep 1, proof of 1"]);
}

#[tokio::test(start_paused = true)]
async fn a_write_that_was_left_behind_ends_before_the_next_one_begins() {
    let office = Office::open();
    let (written, writing) = mpsc::channel();
    *lock(&office.site.keep) = Box::new(move |_| {
        writing.recv().unwrap();
        Ok(())
    });
    let node = office.node();
    office.log.first("keep").await;
    office.last_cable().cut();
    let count = |start: &str| {
        let lines = office.log.lines();
        lines.iter().filter(|line| line.starts_with(start)).count()
    };
    for _ in 0..60 {
        if count("opened") == 2 {
            break;
        }
        advance(seconds(1)).await;
        for _ in 0..100 {
            yield_now().await;
        }
    }
    for _ in 0..1000 {
        yield_now().await;
    }
    assert_eq!((count("opened"), count("keep")), (2, 1));
    written.send(()).unwrap();
    office.log.nth(2, "keep").await;
    written.send(()).unwrap();
    office.log.first("beat").await;
    node.stop().await;
}

#[tokio::test(start_paused = true)]
async fn an_older_term_ends_the_session_and_one_from_the_future_is_not_recorded() {
    let office = Office::open();
    let now = millis(&office.now);
    let ahead = |by: Duration| now + i64::try_from(by.as_millis()).unwrap();
    for (term, kept, lives) in [
        (TERM - 2, None, false),
        (TERM, None, true),
        (TERM + 2, Some(TERM + 2), true),
        (ahead(seconds(4 * 60)), Some(ahead(seconds(4 * 60))), true),
        (ahead(seconds(60 * 60)), None, true),
    ] {
        let office = Office::open();
        *lock(&office.desk.greet) = Box::new(move |(_, hello)| welcome_at(term, &hello));
        let _node = office.node();
        if lives {
            office.log.nth(3, "beat").await;
        } else {
            office.log.first("closed node: term").await;
            assert!(!office.log.has("beat") && !office.log.has("keep"));
        }
        let kept = kept.map(|term| format!("keep Term({term})"));
        let lines = office.log.lines();
        let recorded = lines.iter().find(|line| line.starts_with("keep Term"));
        assert_eq!(recorded, kept.as_ref());
        let seen = format!("seen {}", if kept.is_some() { term } else { TERM });
        assert!(!lives || office.log.has(&seen));
    }
}

#[tokio::test(start_paused = true)]
async fn a_number_that_does_not_grow_is_refused() {
    let office = Office::open();
    let _node = office.node_with(Config {
        session: 5,
        ..office.config()
    });
    *lock(&office.desk.greet) = Box::new(|(_, mut hello)| {
        hello.session = 4;
        welcome(&hello)
    });
    office.log.first("closed node: number").await;
    assert!(!office.log.has("keep") && !office.log.has("beat"));
}

async fn called(listener: &mut NetListener, tls: &PanelTls) -> (Alive, Requests) {
    let (io, _) = listener.accept().await.unwrap();
    let Ok(Accepted::Node(shown)) = tls.accept(io, false).await else {
        panic!("the node did not come back");
    };
    http2::client(shown.stream).await.unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_kind_of_tunnel_the_node_does_not_know_is_not_a_place_it_does_not_have() {
    let office = Office::open();
    let other = SocketAddr::from(([192, 0, 2, 9], 1501));
    let mut listener = office.net.listen(other);
    office.net.name(&[other]);
    let _node = office.node();
    let tls = PanelTls::new(&office.authority, office.now.clone()).unwrap();
    let (_alive, requests) = called(&mut listener, &tls).await;
    let _session = http2::tunnel(&requests, SESSION, None).await.unwrap();
    for (kind, status) in [
        ("peer", StatusCode::NOT_FOUND),
        (SESSION, StatusCode::TOO_MANY_REQUESTS),
    ] {
        let refused = http2::tunnel(&requests, kind, None).await;
        assert!(matches!(refused, Err(TunnelError::Refused(answer)) if answer == status));
    }
}

#[tokio::test(start_paused = true)]
async fn a_welcome_changes_neither_the_address_nor_the_root() {
    let office = Office::open();
    let other = SocketAddr::from(([192, 0, 2, 9], 1501));
    let mut listener = office.net.listen(other);
    office.net.name(&[other]);
    let _node = office.node();
    let tls = PanelTls::new(&office.authority, office.now.clone()).unwrap();
    for session in 1..3 {
        let (_alive, requests) = called(&mut listener, &tls).await;
        let mut talk = Talk::new(http2::tunnel(&requests, SESSION, None).await.unwrap());
        let hello = talk.next::<NodeMessage>().await.unwrap();
        assert!(matches!(hello, Some(NodeMessage::Hello(_))));
        talk.say(&json!({
            "type": "welcome", "term": TERM, "revision": 1, "keel": "0.9.0", "time": 1,
            "session": session, "proof": "p",
            "panel": ["evil.example.com:1501"], "root": "r", "roots": ["r"],
        }))
        .await
        .unwrap();
        let beat = talk.next::<NodeMessage>().await.unwrap();
        assert!(matches!(beat, Some(NodeMessage::Beat(_))));
    }
    assert_eq!(office.net.resolved(), ["panel.example.com:1501"; 2]);
    let lines = office.log.lines();
    let kept: Vec<_> = lines
        .iter()
        .filter(|line| line.starts_with("keep"))
        .collect();
    assert_eq!(kept, ["keep 1, p", "keep 2, p"]);
}

#[tokio::test(start_paused = true)]
async fn a_node_leaves_a_panel_that_records_nothing_and_asks_for_its_address_again() {
    let office = Office::open();
    *lock(&office.desk.beat) = Box::new(|_| Beaten::NotRecorded);
    let node = office.node();
    let (began, _) = office.log.first("beat 1").await;
    let other = SocketAddr::from(([192, 0, 2, 9], 1501));
    let another = tokio::spawn(listen(
        office.net.listen(other),
        PanelTls::new(&office.authority, office.now.clone()).unwrap(),
        office.desk.clone(),
        Limits::default(),
    ));
    office.net.name(&[other]);
    let (left, _) = office.log.first("closed node: unrecorded").await;
    assert_eq!((left - began).as_secs(), 180);
    assert!(!office.log.has("seen"));
    *lock(&office.desk.beat) = Box::new(|_| Beaten::Recorded);
    let (back, _) = office.log.first("beat 2").await;
    assert!(back - left < seconds(1));
    office.log.first("seen").await;
    assert_eq!(office.net.resolved().len(), 2);
    node.stop().await;
    another.abort();
}

#[tokio::test(start_paused = true)]
async fn both_ends_notice_a_frozen_wire_within_half_a_minute() {
    for after in [0, 3, 9, 10, 17, 25] {
        let office = Office::open();
        let _node = office.node();
        office.log.first("linked On").await;
        sleep(seconds(after)).await;
        let frozen = Instant::now();
        office.last_cable().freeze();
        for (end, line) in [("the panel", "closed"), ("the node", "linked Off")] {
            let (noticed, _) = office.log.first(line).await;
            assert!(noticed - frozen <= seconds(30), "{end} after {after}");
        }
        office.log.nth(2, "linked On").await;
    }
}

#[tokio::test(start_paused = true)]
async fn beats_that_a_slow_wire_held_back_do_not_count_as_too_many() {
    for after in [9, 18, 23, 25, 27, 28] {
        let office = Office::open();
        let _node = office.node();
        office.log.first("linked On").await;
        sleep(seconds(1)).await;
        office.last_cable().freeze();
        sleep(seconds(after)).await;
        office.last_cable().thaw();
        sleep(seconds(60)).await;
        assert!(
            !office.log.has("closed"),
            "{after}: {:?}",
            office.log.lines()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_goes_on_as_long_as_the_panel_records_it() {
    let office = Office::open();
    let _node = office.node();
    office.log.nth(60, "beat 1 Up").await;
    assert!(!office.log.has("closed") && !office.log.has("linked Off"));
}

#[tokio::test(start_paused = true)]
async fn a_refused_node_says_why_and_waits() {
    for (reason, pause) in [
        (Refusal::Revoked, 3600),
        (Refusal::Superseded, 60),
        (Refusal::Copied, 60),
        (Refusal::Panel, 60),
    ] {
        let office = Office::open();
        *lock(&office.desk.greet) = Box::new(move |_| Greeting::Refused(reason));
        let _node = office.node();
        let (first, _) = office.log.first("greet").await;
        let (again, _) = office.log.nth(2, "greet").await;
        let waited = (again - first).as_secs();
        assert!((pause..pause + 3).contains(&waited), "{reason:?}: {waited}");
        let told = office.log.first("refused").await.1;
        assert_eq!(told, format!("refused {reason:?}"));
        assert!(!office.log.has("opened") && !office.log.has("keep"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_that_lasted_is_replaced_at_once_and_a_short_one_after_a_pause() {
    let office = Office::open();
    let _node = office.node();
    office.log.first("beat 1").await;
    office.last_cable().cut();
    let (left, _) = office.log.first("linked Off").await;
    let (back, _) = office.log.first("beat 2").await;
    assert!((seconds(1)..seconds(2)).contains(&(back - left)));
    sleep(seconds(61)).await;
    office.last_cable().cut();
    let (left, _) = office.log.nth(2, "linked Off").await;
    let (back, _) = office.log.first("beat 3").await;
    assert_eq!(back, left);
}

#[tokio::test(start_paused = true)]
async fn an_agent_that_hangs_holds_up_neither_the_beats_nor_an_answer() {
    let office = Office::open();
    let _node = office.node();
    office.log.first("beat 1 Up").await;
    let restarted = json!({"run": "agent 2", "ops": []});
    *lock(&office.site.facts) = Some(restarted.clone());
    let told = office.log.first("facts").await.1;
    assert_eq!(told, format!("facts {restarted}"));

    office.site.hangs.store(true, Ordering::Relaxed);
    let (down, _) = office.log.first("beat 1 Down").await;
    assert!(office.desk.session().ask(seconds(5)).await);
    assert_eq!(Instant::now(), down);
    let (next, _) = office.log.nth(3, "beat 1 Down").await;
    assert_eq!((next - down).as_secs(), 10);

    office.site.hangs.store(false, Ordering::Relaxed);
    sleep(seconds(25)).await;
    let lines = office.log.lines();
    let last = lines.iter().rfind(|line| line.starts_with("beat"));
    assert_eq!(last.unwrap(), "beat 1 Up");
    let facts = lines.iter().filter(|line| line.starts_with("facts"));
    assert_eq!(facts.count(), 1);
    assert!(!office.log.has("closed"));
}

#[tokio::test(start_paused = true)]
async fn a_node_that_stops_says_goodbye() {
    let office = Office::open();
    let node = office.node();
    office.log.first("seen").await;
    node.stop().await;
    assert_eq!(office.log.first("closed").await.1, "closed node: stopping");
    assert_eq!(office.net.resolved().len(), 1);
    let told = office.log.first("linked Off").await.1;
    assert_eq!(told, "linked Off(\"the service stopped\")");
}

#[tokio::test(start_paused = true)]
async fn a_renewed_certificate_is_presented_and_becomes_the_only_one() {
    let office = Office::open();
    let issue = office.issuing();
    let renewed = Arc::new(Mutex::new(String::new()));
    let kept = renewed.clone();
    *lock(&office.desk.renew) = Box::new(move |key| {
        let key_of = PublicKey::from_bytes(&key).unwrap();
        *lock(&kept) = key_of.fingerprint().short();
        Some(issue(&key))
    });
    let node = office.node();
    office.log.first("seen").await;
    assert!(office.desk.session().renew("first"));
    office.log.first("keep Switched").await;
    node.stop().await;
    let lines = office.log.lines();
    let steps: Vec<_> = lines
        .iter()
        .filter(|line| {
            ["keep", "renewed", "closed", "greet"]
                .iter()
                .any(|of| line.starts_with(of))
        })
        .map(String::as_str)
        .collect();
    let renewed = format!("greet 1 with proof of 1 as {}", lock(&renewed));
    assert_eq!(
        steps[1..],
        [
            "keep 1, proof of 1",
            "keep Renewing([hidden])",
            "renewed first",
            "keep Renewed([hidden])",
            "closed node: renewed",
            &renewed,
            "keep 2, proof of 2",
            "keep Switched",
            "closed node: stopping",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn nothing_about_a_certificate_changes_before_the_panel_has_recorded_a_beat() {
    let office = Office::open();
    let issue = office.issuing();
    *lock(&office.desk.renew) = Box::new(move |key| Some(issue(&key)));
    let records = |beaten: Beaten| {
        *lock(&office.desk.beat) = Box::new(move |_| beaten.clone());
    };
    records(Beaten::NotRecorded);
    let _node = office.node();
    office.log.first("opened").await;
    assert!(office.desk.session().renew("first"));
    office.log.nth(3, "beat 1").await;
    assert!(!office.log.has("keep Renewing"));
    records(Beaten::Recorded);
    office.log.first("closed node: renewed").await;
    records(Beaten::NotRecorded);
    office.log.nth(3, "beat 2").await;
    assert!(!office.log.has("keep Switched"));
    records(Beaten::Recorded);
    office.log.first("keep Switched").await;
}

#[tokio::test(start_paused = true)]
async fn a_renewal_the_node_did_not_answer_makes_room_for_another() {
    let office = Office::open();
    *lock(&office.site.keep) = Box::new(|change| match change {
        Change::Renewing(_) => Err(std::io::ErrorKind::StorageFull.into()),
        _ => Ok(()),
    });
    let _node = office.node();
    office.log.first("seen").await;
    let session = office.desk.session();
    assert!(session.renew("first"));
    office.log.first("keep Renewing").await;
    *lock(&office.site.keep) = Box::new(|_| Ok(()));
    sleep(seconds(4 * 60)).await;
    assert!(!session.renew("second"));
    sleep(seconds(2 * 60)).await;
    assert!(session.renew("third"));
    office.log.first("renewed third").await;
    assert!(!office.log.has("closed"));
}

#[tokio::test(start_paused = true)]
async fn the_former_certificate_is_shown_once_when_the_panel_does_not_know_the_new_one() {
    let office = Office::open();
    let current = office.tls(NODE);
    let key = NodeKey::generate().unwrap();
    let certificate = office.issuing()(key.public_key().as_bytes());
    let next = current.renewed(&key, &certificate).unwrap();
    let unknown = key.fingerprint();
    let refuse_all = Arc::new(Mutex::new(true));
    let refusing = refuse_all.clone();
    *lock(&office.desk.greet) = Box::new(move |(shown, hello)| {
        if shown.fingerprint == unknown {
            Greeting::Refused(Refusal::Unknown)
        } else if *lock(&refusing) {
            Greeting::Refused(Refusal::Waiting)
        } else {
            welcome(&hello)
        }
    });
    let tls = Credentials {
        current,
        next: Some(Next::Ready(next)),
    };
    let node = tokio::spawn(run(
        office.config(),
        tls,
        office.site.clone(),
        std::future::pending(),
    ));
    office.log.nth(3, "refused").await;
    *lock(&refuse_all) = false;
    office.log.first("keep Reverted").await;
    let lines = office.log.lines();
    let shown: Vec<bool> = lines
        .iter()
        .filter(|line| line.starts_with("greet"))
        .map(|line| line.ends_with(&unknown.short()))
        .collect();
    assert_eq!(shown, [true, false, true, false]);
    assert!(!office.log.has("keep Switched"));
    node.abort();
}

#[tokio::test(start_paused = true)]
async fn a_certificate_this_node_could_not_use_is_never_kept() {
    let office = Office::open();
    let stranger = Authority::create(INSTANCE, (office.now)()).unwrap();
    let ours = office.issuing();
    let another = NodeKey::generate().unwrap();
    let another = ours(another.public_key().as_bytes());
    let now = (office.now)();
    let foreign = move |key: &[u8]| {
        let key = PublicKey::from_bytes(key).unwrap();
        stranger.node(NODE, &key, now).unwrap().certificate
    };
    let issues: [Issue; 3] = [
        Box::new(foreign),
        Box::new(move |_| another.clone()),
        Box::new(|_| "certificate".to_owned()),
    ];
    let _node = office.node();
    office.log.first("seen").await;
    for (place, issue) in issues.into_iter().enumerate() {
        *lock(&office.desk.renew) = Box::new(move |key| Some(issue(&key)));
        assert!(office.desk.session().renew(&format!("renewal {place}")));
        office.log.first(&format!("renewed renewal {place}")).await;
        sleep(seconds(20)).await;
    }
    let lines = office.log.lines();
    let keys = lines
        .iter()
        .filter(|line| line.starts_with("keep Renewing"));
    assert_eq!(keys.count(), 1);
    assert!(!office.log.has("keep Renewed") && !office.log.has("closed"));
}

fn application(office: &Office, key: &NodeKey) -> Apply {
    Apply {
        key: Hidden::new("NODE-AAAA-BBBB-CCCC-DDDD"),
        public_key: key.public_key().clone(),
        name: "node-1".to_owned(),
        os: "Debian 13".to_owned(),
        version: "0.9.0".to_owned(),
        arch: "x86_64".to_owned(),
        boot: "boot 1".to_owned(),
        time: millis(&office.now),
        keep: None,
    }
}

#[tokio::test(start_paused = true)]
async fn an_enrolment_that_broke_off_goes_on_with_the_same_key() {
    let office = Office::open();
    office.desk.enrolling.store(true, Ordering::Relaxed);
    let key = NodeKey::generate().unwrap();
    let approved = Approved {
        node: NODE.to_owned(),
        instance: INSTANCE.to_owned(),
        certificate: Hidden::new(office.issuing()(key.public_key().as_bytes())),
        authority: Hidden::new(office.authority.certificate_pem()),
    };
    let mut first = None;
    *lock(&office.desk.apply) = Box::new(move |asked| {
        let first = first.get_or_insert_with(|| asked.public_key.clone());
        if *first != asked.public_key {
            Applied::Refused(EnrolRefusal::Used)
        } else if asked.keep.is_some() {
            Applied::Approved(approved.clone())
        } else {
            Applied::Waiting
        }
    });
    let ca = office.authority.fingerprint();
    let begin = |request| {
        let panel = Address::through("panel.example.com:1501", office.net.from(ip(1)));
        Box::pin(apply(panel, ca, request))
    };
    for _ in 0..2 {
        let mut replies = begin(application(&office, &key));
        for _ in 0..2 {
            let waiting = replies.next().await;
            assert!(matches!(waiting, Some(Ok(EnrolReply::Waiting { .. }))));
        }
        office.last_cable().cut();
        assert!(matches!(
            replies.next().await,
            Some(Err(EnrolError::Broken(_)))
        ));
        assert!(replies.next().await.is_none());
    }
    let stranger = NodeKey::generate().unwrap();
    let used = begin(application(&office, &stranger)).next().await;
    assert!(matches!(
        used,
        Some(Ok(EnrolReply::Refused {
            reason: EnrolRefusal::Used
        }))
    ));
}

#[tokio::test(start_paused = true)]
async fn an_approval_that_is_not_for_this_key_or_this_installation_is_an_error() {
    let office = Office::open();
    office.desk.enrolling.store(true, Ordering::Relaxed);
    let key = NodeKey::generate().unwrap();
    let another = NodeKey::generate().unwrap();
    let stranger = Authority::create(INSTANCE, (office.now)()).unwrap();
    let issue = office.issuing();
    let honest = issue(key.public_key().as_bytes());
    let foreign = stranger.node(NODE, key.public_key(), (office.now)());
    let ours = office.authority.certificate_pem();
    for (node, instance, certificate, authority) in [
        (NODE, INSTANCE, &honest, stranger.certificate_pem()),
        (NODE, PEER, &honest, ours),
        (PEER, INSTANCE, &honest, ours),
        (
            NODE,
            INSTANCE,
            &issue(another.public_key().as_bytes()),
            ours,
        ),
        (NODE, INSTANCE, &foreign.unwrap().certificate, ours),
    ] {
        let approved = Approved {
            node: node.to_owned(),
            instance: instance.to_owned(),
            certificate: Hidden::new(certificate.as_str()),
            authority: Hidden::new(authority),
        };
        *lock(&office.desk.apply) = Box::new(move |_| Applied::Approved(approved.clone()));
        let panel = Address::through("panel.example.com:1501", office.net.from(ip(1)));
        let ca = office.authority.fingerprint();
        let mut replies = Box::pin(apply(panel, ca, application(&office, &key)));
        assert!(matches!(
            replies.next().await,
            Some(Err(EnrolError::Installation | EnrolError::Approval(_)))
        ));
        assert!(replies.next().await.is_none());
    }
}

#[tokio::test]
async fn the_link_works_over_a_real_connection() {
    let office = Office::open();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let listening = tokio::spawn(listen(
        listener,
        PanelTls::new(&office.authority, office.now.clone()).unwrap(),
        office.desk.clone(),
        Limits::default(),
    ));
    let node = office.node_with(Config {
        panel: Address::new(address.to_string()),
        ..office.config()
    });
    let talked = timeout(seconds(10), async {
        office.log.first("seen").await;
        assert!(office.desk.session().ask(seconds(5)).await);
        node.stop().await;
        assert_eq!(office.log.first("closed").await.1, "closed node: stopping");
    });
    talked.await.unwrap();
    listening.abort();
}
