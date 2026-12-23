use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::futures::{StreamExt, future, stream};
use keel::sdk::tokio::net::UdpSocket;
use keel::sdk::tokio::time::{Instant, timeout_at};
use rand::TryRng;
use rand::rngs::SysRng;

const PARALLEL: usize = 16;
const SILENT_RUN: usize = 16;
const ERROR_QUERY: &str = "dns.replica.error.query";
const WAIT: Duration = Duration::from_secs(1);
const BUDGET: Duration = Duration::from_secs(20);
const BUFFER: usize = 4096;
const HEADER: usize = 12;
const MAX_NAME: usize = 255;
const MAX_LABEL: usize = 63;
const MAX_JUMPS: usize = 127;
const NUMBERS: usize = 20;
const TYPE_SOA: u16 = 6;
const CLASS_IN: u16 = 1;
const QR: u16 = 0x8000;
const OPCODE: u16 = 0x7800;
const AA: u16 = 0x0400;
const TC: u16 = 0x0200;
const RCODE: u16 = 0x000f;
const POINTER: u8 = 0xc0;
const HALF: u32 = 1 << 31;

pub(crate) const PACE: Pace = Pace {
    wait: WAIT,
    budget: BUDGET,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    Answered(Option<u32>),
    Silent,
    Unasked,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Pace {
    wait: Duration,
    budget: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Judged {
    Foreign,
    Answer(Option<u32>),
}

pub(crate) struct Question {
    labels: Vec<Vec<u8>>,
    wire: Vec<u8>,
}

impl Question {
    pub(crate) fn of(name: &str) -> Option<Self> {
        let mut labels = Vec::new();
        let mut wire = Vec::with_capacity(HEADER + MAX_NAME + 4);
        wire.extend_from_slice(&[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        for label in name.split('.') {
            let bytes = label.as_bytes().to_ascii_lowercase();
            if bytes.is_empty() || bytes.len() > MAX_LABEL {
                return None;
            }
            wire.push(u8::try_from(bytes.len()).ok()?);
            wire.extend_from_slice(&bytes);
            labels.push(bytes);
        }
        wire.push(0);
        if wire.len() - HEADER > MAX_NAME {
            return None;
        }
        wire.extend_from_slice(&TYPE_SOA.to_be_bytes());
        wire.extend_from_slice(&CLASS_IN.to_be_bytes());
        Some(Self { labels, wire })
    }

    fn query(&self, id: u16) -> Vec<u8> {
        let mut wire = self.wire.clone();
        if let Some(head) = wire.get_mut(..2) {
            head.copy_from_slice(&id.to_be_bytes());
        }
        wire
    }
}

pub(crate) fn behind(loaded: Option<u32>, serial: Option<u32>) -> bool {
    match (loaded, serial) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(loaded), Some(serial)) => {
            let distance = serial.wrapping_sub(loaded);
            distance != 0 && distance <= HALF
        }
    }
}

pub(crate) async fn loaded(
    address: SocketAddr,
    questions: &[Question],
    pace: Pace,
) -> Result<Vec<Reply>> {
    let start = random_start(questions.len())?;
    asked_from(address, questions, pace, start).await
}

async fn asked_from(
    address: SocketAddr,
    questions: &[Question],
    pace: Pace,
    start: usize,
) -> Result<Vec<Reply>> {
    let count = questions.len();
    let start = start.min(count);
    let deadline = Instant::now() + pace.budget;
    let mut found = vec![Reply::Unasked; count];
    let mut asked = stream::iter((start..count).chain(0..start))
        .take_while(move |_| future::ready(Instant::now() < deadline))
        .map(|index| async move {
            match questions.get(index) {
                Some(question) => (index, ask(address, question, pace.wait).await),
                None => (index, Ok(Reply::Unasked)),
            }
        })
        .buffer_unordered(PARALLEL);
    let mut silent = 0;
    let mut heard = false;
    while let Some((index, reply)) = asked.next().await {
        let reply = reply?;
        if let Some(slot) = found.get_mut(index) {
            *slot = reply;
        }
        match reply {
            Reply::Answered(_) => {
                heard = true;
                silent = 0;
            }
            Reply::Silent => {
                silent += 1;
                if silent >= SILENT_RUN {
                    break;
                }
            }
            Reply::Unasked => {}
        }
    }
    if !heard {
        for reply in &mut found {
            if *reply == Reply::Unasked {
                *reply = Reply::Silent;
            }
        }
    }
    Ok(found)
}

async fn ask(address: SocketAddr, question: &Question, wait: Duration) -> Result<Reply> {
    let id = random_id()?;
    let local: SocketAddr = if address.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let Ok(socket) = UdpSocket::bind(local).await else {
        return Ok(Reply::Silent);
    };
    let deadline = Instant::now() + wait;
    if socket.connect(address).await.is_err() || socket.send(&question.query(id)).await.is_err() {
        return Ok(Reply::Silent);
    }
    let mut buffer = vec![0u8; BUFFER];
    loop {
        let size = match timeout_at(deadline, socket.recv(&mut buffer)).await {
            Ok(Ok(size)) => size,
            Ok(Err(_)) | Err(_) => return Ok(Reply::Silent),
        };
        let packet = buffer.get(..size).unwrap_or_default();
        if let Judged::Answer(serial) = judge(packet, id, question) {
            return Ok(Reply::Answered(serial));
        }
    }
}

pub(crate) fn failed(reason: &str) -> KeelError {
    KeelError::internal(ERROR_QUERY).param("reason", reason)
}

fn random_id() -> Result<u16> {
    let mut bytes = [0u8; 2];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|error| failed(&error.to_string()))?;
    Ok(u16::from_be_bytes(bytes))
}

fn random_start(count: usize) -> Result<usize> {
    let mut bytes = [0u8; size_of::<usize>()];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|error| failed(&error.to_string()))?;
    Ok(usize::from_ne_bytes(bytes).checked_rem(count).unwrap_or(0))
}

fn judge(packet: &[u8], id: u16, question: &Question) -> Judged {
    let (Some(got), Some(flags)) = (u16_at(packet, 0), u16_at(packet, 2)) else {
        return Judged::Foreign;
    };
    if got != id || flags & QR == 0 {
        return Judged::Foreign;
    }
    Judged::Answer(serial_of(packet, flags, question))
}

fn serial_of(packet: &[u8], flags: u16, question: &Question) -> Option<u32> {
    if flags & (OPCODE | TC | RCODE) != 0 || flags & AA == 0 {
        return None;
    }
    if u16_at(packet, 4)? != 1 || u16_at(packet, 6)? == 0 {
        return None;
    }
    let at = record(packet, HEADER, question)?;
    let at = record(packet, at.checked_add(4)?, question)?;
    let length = usize::from(u16_at(packet, at.checked_add(8)?)?);
    let start = at.checked_add(10)?;
    let end = start.checked_add(length)?;
    if end > packet.len() {
        return None;
    }
    let (_, primary) = name(packet, start)?;
    if primary > end {
        return None;
    }
    let (_, mailbox) = name(packet, primary)?;
    if mailbox.checked_add(NUMBERS)? != end {
        return None;
    }
    u32_at(packet, mailbox)
}

fn record(packet: &[u8], start: usize, question: &Question) -> Option<usize> {
    let (owner, at) = name(packet, start)?;
    let soa = u16_at(packet, at)? == TYPE_SOA && u16_at(packet, at.checked_add(2)?)? == CLASS_IN;
    (soa && owner == question.labels).then_some(at)
}

fn name(packet: &[u8], start: usize) -> Option<(Vec<Vec<u8>>, usize)> {
    let mut labels = Vec::new();
    let mut at = start;
    let mut floor = start;
    let mut end = None;
    let mut length = 0usize;
    let mut jumps = 0usize;
    loop {
        let byte = *packet.get(at)?;
        match byte & POINTER {
            0 if byte == 0 => {
                length += 1;
                return (length <= MAX_NAME).then(|| (labels, end.unwrap_or(at + 1)));
            }
            0 => {
                let size = usize::from(byte);
                let label = packet.get(at + 1..at + 1 + size)?;
                length += size + 1;
                if length >= MAX_NAME {
                    return None;
                }
                labels.push(label.to_ascii_lowercase());
                at += size + 1;
            }
            POINTER => {
                let low = *packet.get(at + 1)?;
                let target = (usize::from(byte & !POINTER) << 8) | usize::from(low);
                jumps += 1;
                if target >= floor || jumps > MAX_JUMPS {
                    return None;
                }
                end.get_or_insert(at + 2);
                at = target;
                floor = target;
            }
            _ => return None,
        }
    }
}

fn u16_at(packet: &[u8], at: usize) -> Option<u16> {
    let bytes = packet.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

fn u32_at(packet: &[u8], at: usize) -> Option<u32> {
    let bytes = packet.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use keel::sdk::tokio;

    use super::*;

    const ID: u16 = 0x5a17;
    const SERIAL: u32 = 2_026_122_301;

    type Scripted = fn(u16, &[u8]) -> Vec<u8>;

    fn question() -> Question {
        Question::of("a.org").expect("a question")
    }

    fn reply(id: u16, flags: u16, asked: &[u8], serial: u32) -> Vec<u8> {
        let mut packet = Vec::new();
        packet.extend_from_slice(&id.to_be_bytes());
        packet.extend_from_slice(&flags.to_be_bytes());
        packet.extend_from_slice(&[0, 1, 0, 1, 0, 0, 0, 0]);
        packet.extend_from_slice(asked);
        packet.extend_from_slice(&[0xc0, 0x0c, 0, 6, 0, 1, 0, 0, 0x0e, 0x10, 0, 39]);
        packet.extend_from_slice(&[3, b'n', b's', b'1', 0xc0, 0x0c]);
        packet.extend_from_slice(&[10]);
        packet.extend_from_slice(b"hostmaster");
        packet.extend_from_slice(&[0xc0, 0x0c]);
        packet.extend_from_slice(&serial.to_be_bytes());
        packet.extend_from_slice(&[
            0, 0, 0x1c, 0x20, 0, 0, 0x0e, 0x10, 0, 0x09, 0x3a, 0x80, 0, 0, 0x0e, 0x10,
        ]);
        packet
    }

    fn asked(name: &str) -> Vec<u8> {
        Question::of(name)
            .expect("a question")
            .wire
            .split_off(HEADER)
    }

    fn answer(serial: u32) -> Vec<u8> {
        reply(ID, QR | AA, &asked("a.org"), serial)
    }

    async fn served(packets: impl Fn(u16, &[u8]) -> Vec<Vec<u8>> + Send + 'static) -> Reply {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("a server socket");
        let address = server.local_addr().expect("its address");
        let serving = tokio::spawn(async move {
            let mut buffer = [0u8; 512];
            let (size, from) = server.recv_from(&mut buffer).await.expect("a query");
            let query = buffer.get(..size).expect("the query").to_vec();
            assert_eq!(
                query.get(2..4),
                Some(&[0u8, 0][..]),
                "RD and the rest unset"
            );
            assert_eq!(query.get(HEADER..), Some(asked("A.Org").as_slice()));
            let id = u16::from_be_bytes([query[0], query[1]]);
            for packet in packets(id, &query[HEADER..]) {
                server.send_to(&packet, from).await.expect("a reply");
            }
            server
        });
        let reply = ask(address, &Question::of("A.Org").expect("a question"), WAIT)
            .await
            .expect("the reader asks");
        drop(serving.await.expect("the server ends"));
        reply
    }

    async fn partly_silent(delay: Duration) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let server = Arc::new(
            tokio::net::UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("a server socket"),
        );
        let address = server.local_addr().expect("its address");
        let serving = tokio::spawn(async move {
            let mut buffer = [0u8; 512];
            loop {
                let (size, from) = server.recv_from(&mut buffer).await.expect("a query");
                let query = buffer.get(..size).expect("the query").to_vec();
                if query.get(HEADER + 1) != Some(&b'a') {
                    continue;
                }
                let id = u16::from_be_bytes([query[0], query[1]]);
                let packet = reply(id, QR | AA, &query[HEADER..], SERIAL);
                let server = Arc::clone(&server);
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    server.send_to(&packet, from).await.expect("a reply");
                });
            }
        });
        (address, serving)
    }

    fn questions(names: &[String]) -> Vec<Question> {
        names
            .iter()
            .map(|name| Question::of(name).expect("a question"))
            .collect()
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn the_soa_reader_takes_only_the_authoritative_answer_to_its_own_question() {
        let taken = served(|id, asked| {
            vec![
                reply(id ^ 1, QR | AA, asked, 1),
                reply(id, AA, asked, 2),
                reply(id, QR | AA, &asked.to_ascii_uppercase(), SERIAL),
            ]
        })
        .await;
        assert_eq!(taken, Reply::Answered(Some(SERIAL)));
        let cases: [(&str, Scripted); 5] = [
            ("not authoritative", |id, asked| {
                reply(id, QR, asked, SERIAL)
            }),
            ("another question", |id, _| {
                reply(id, QR | AA, &asked("b.org"), SERIAL)
            }),
            ("truncated", |id, asked| {
                reply(id, QR | AA | TC, asked, SERIAL)
            }),
            ("server failure", |id, asked| {
                reply(id, QR | AA | 2, asked, SERIAL)
            }),
            ("rdata cut short", |id, asked| {
                let mut packet = reply(id, QR | AA, asked, SERIAL);
                packet.truncate(packet.len() - 1);
                packet
            }),
        ];
        for (case, packet) in cases {
            assert_eq!(
                served(move |id, asked| vec![packet(id, asked)]).await,
                Reply::Answered(None),
                "{case}"
            );
        }
        let started = Instant::now();
        assert_eq!(served(|_, _| Vec::new()).await, Reply::Silent);
        assert!(started.elapsed() < WAIT * 2);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_partly_silent_bind_is_asked_until_the_deadline_and_the_rest_stays_unasked() {
        let (address, serving) = partly_silent(Duration::from_millis(10)).await;
        let names: Vec<String> = (0..400)
            .map(|at| format!("{}{at}.org", if at % 10 == 0 { 's' } else { 'a' }))
            .collect();
        let pace = Pace {
            wait: Duration::from_secs(1),
            budget: Duration::from_millis(100),
        };
        let started = Instant::now();
        let replies = asked_from(address, &questions(&names), pace, 0)
            .await
            .expect("the reader asks");
        assert!(started.elapsed() < pace.budget + pace.wait + WAIT);
        let asked = replies
            .iter()
            .take_while(|reply| **reply != Reply::Unasked)
            .count();
        assert!(asked > 0 && asked < names.len(), "{asked}");
        assert!(
            replies[asked..]
                .iter()
                .all(|reply| *reply == Reply::Unasked)
        );
        for (name, reply) in names.iter().zip(&replies[..asked]) {
            let expected = if name.starts_with('a') {
                Reply::Answered(Some(SERIAL))
            } else {
                Reply::Silent
            };
            assert_eq!(*reply, expected, "{name}");
        }

        let names: Vec<String> = (0..40)
            .map(|at| format!("{}{at}.org", if at == 0 { 'a' } else { 's' }))
            .collect();
        let pace = Pace {
            wait: Duration::from_millis(500),
            budget: BUDGET,
        };
        let replies = asked_from(address, &questions(&names), pace, 0)
            .await
            .expect("the reader asks");
        assert_eq!(replies[0], Reply::Answered(Some(SERIAL)));
        assert!(
            replies[1..=SILENT_RUN]
                .iter()
                .all(|reply| *reply == Reply::Silent)
        );
        assert!(
            replies[SILENT_RUN + 1..]
                .iter()
                .all(|reply| *reply == Reply::Unasked)
        );
        serving.abort();
    }

    #[test]
    fn a_name_follows_pointers_only_backwards_and_within_its_bounds() {
        let packet = answer(SERIAL);
        assert_eq!(
            judge(&packet, ID, &question()),
            Judged::Answer(Some(SERIAL))
        );
        assert_eq!(judge(&packet, ID ^ 1, &question()), Judged::Foreign);
        let mut forward = packet.clone();
        forward.splice(23..25, [0xc0, 0x40]);
        assert_eq!(judge(&forward, ID, &question()), Judged::Answer(None));
        let mut itself = packet.clone();
        itself.splice(23..25, [0xc0, 23]);
        assert_eq!(judge(&itself, ID, &question()), Judged::Answer(None));
        let mut looped = vec![0u8; HEADER];
        looped.extend_from_slice(&[1, b'a', 0xc0, 12]);
        assert_eq!(name(&looped, HEADER), None);
        let mut long = Vec::new();
        for _ in 0..4 {
            long.push(63);
            long.extend_from_slice(&[b'x'; 63]);
        }
        long.push(0);
        assert_eq!(name(&long, 0), None);
        assert!(Question::of(&format!("{}.org", "x".repeat(64))).is_none());
        assert!(Question::of("a..org").is_none());
    }

    #[test]
    fn a_serial_is_behind_in_the_arithmetic_of_rfc_1982() {
        assert!(behind(None, Some(1)));
        assert!(behind(None, None));
        assert!(!behind(Some(7), None));
        assert!(!behind(Some(7), Some(7)));
        assert!(behind(Some(6), Some(7)));
        assert!(!behind(Some(7), Some(6)));
        assert!(behind(Some(u32::MAX), Some(0)));
        assert!(!behind(Some(0), Some(u32::MAX)));
        assert!(behind(Some(0), Some(HALF)));
        assert!(behind(Some(HALF), Some(0)));
        assert!(!behind(Some(0), Some(HALF + 1)));
        assert!(behind(Some(0), Some(HALF - 1)));
    }

    #[cfg(feature = "fuzz")]
    mod fuzz {
        use proptest::prelude::*;
        use proptest::test_runner::Config;

        use super::*;

        const CASES: u32 = 2_048;

        proptest! {
            #![proptest_config(Config { cases: CASES, failure_persistence: None, ..Config::default() })]

            #[test]
            fn no_packet_makes_the_reader_panic_loop_or_read_past_it(
                noise in proptest::collection::vec(any::<u8>(), 0..600),
                cut in 0usize..200,
                flips in proptest::collection::vec((0usize..200, any::<u8>()), 0..8),
            ) {
                let question = question();
                judge(&noise, ID, &question);
                let mut headed = answer(SERIAL);
                headed.truncate(HEADER);
                headed.extend_from_slice(&noise);
                judge(&headed, ID, &question);
                let full = answer(SERIAL);
                let mut flipped = full.clone();
                for (at, byte) in flips {
                    if let Some(slot) = flipped.get_mut(at % full.len()) {
                        *slot = byte;
                    }
                }
                judge(&flipped, ID, &question);
                let cut = cut % full.len();
                prop_assert_ne!(judge(&full[..cut], ID, &question), Judged::Answer(Some(SERIAL)));
            }
        }
    }
}
