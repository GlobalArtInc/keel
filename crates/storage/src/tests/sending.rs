use std::collections::BTreeMap;
use std::future::ready;
use std::io::{self, Cursor, ErrorKind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _, ReadBuf, duplex};

use super::server::{Fake, Reply, Seen, refusal, xml};
use crate::client::Client;
use crate::fault::{Fault, Unsent, Why};
use crate::send::part_of;

const PART: usize = 1000;

#[derive(Default)]
struct Shelf {
    parts: Mutex<BTreeMap<String, Vec<u8>>>,
    whole: Mutex<Option<Vec<u8>>>,
}

impl Shelf {
    fn answer(&self, seen: &Seen) -> Reply {
        let mut parts = self.parts.lock().unwrap();
        let mut whole = self.whole.lock().unwrap();
        match seen.method.as_str() {
            "HEAD" => match &*whole {
                Some(whole) => {
                    let size = ("Content-Length", whole.len().to_string());
                    Reply::Answer(200, vec![size], String::new())
                }
                None => xml(404, ""),
            },
            "PUT" if seen.query.is_empty() => {
                *whole = Some(seen.body.clone());
                xml(200, "")
            }
            "PUT" => {
                let number = seen.query["partNumber=".len()..].split('&').next();
                parts.insert(format!("{:0>5}", number.unwrap()), seen.body.clone());
                Reply::Answer(
                    200,
                    vec![("ETag", format!("\"{}\"", parts.len()))],
                    String::new(),
                )
            }
            "POST" if seen.query == "uploads=" => xml(
                200,
                "<InitiateMultipartUploadResult><UploadId>up+1</UploadId></InitiateMultipartUploadResult>",
            ),
            "POST" => {
                *whole = Some(parts.values().flatten().copied().collect());
                xml(200, "\n <CompleteMultipartUploadResult/>")
            }
            _ => xml(204, ""),
        }
    }
}

fn stand(odd: impl Fn(&Seen, &Shelf) -> Option<Reply> + Send + Sync + 'static) -> (Fake, Client) {
    let shelf = Shelf::default();
    let fake = Fake::start(move |seen| odd(seen, &shelf).unwrap_or_else(|| shelf.answer(seen)));
    let mut client = fake.client();
    client.part = PART as u64;
    (fake, client)
}

fn bytes(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at % 251) as u8).collect()
}

fn movable<F: Future + Send>(future: F) -> F {
    future
}

async fn sent(
    client: &Client,
    size: usize,
    source: impl AsyncRead + Unpin + Send,
) -> Result<(), Unsent> {
    let size = u64::try_from(size).unwrap();
    movable(client.send(
        "a",
        size,
        source,
        || false,
        |_| ready(true),
        |_| ready(true),
    ))
    .await
}

fn count(fake: &Fake, method: &str, query: &str) -> usize {
    fake.count(method, query)
}

fn lost(why: Why) -> Result<(), Unsent> {
    Err(Unsent {
        why,
        stored: false,
        left: None,
    })
}

fn unsure(why: Why) -> Result<(), Unsent> {
    Err(Unsent {
        why,
        stored: true,
        left: None,
    })
}

#[test]
fn a_part_grows_only_when_there_would_be_too_many() {
    let least = 16 << 20;
    assert_eq!(part_of(least, least), least);
    assert_eq!(part_of(9000 * least, least), least);
    assert_eq!(part_of(9000 * least + 1, least), 17 << 20);
    assert_eq!(part_of(5 << 40, least), 583 << 20);
}

#[tokio::test]
async fn a_small_source_goes_in_one_piece_and_a_large_one_in_parts() {
    for (size, parts) in [(0, 0), (PART - 1, 0), (PART, 1), (4 * PART + 7, 5)] {
        let (fake, client) = stand(|_, _| None);
        let body = bytes(size);
        let confirmed = AtomicUsize::new(0);
        let sent = client.send(
            "a",
            size as u64,
            Cursor::new(body.clone()),
            || false,
            |_| ready(true),
            |source: Cursor<Vec<u8>>| {
                confirmed.store(source.position() as usize, Ordering::SeqCst);
                ready(true)
            },
        );
        assert_eq!(sent.await, Ok(()), "{size}");
        assert_eq!(confirmed.into_inner(), size);
        assert_eq!(count(&fake, "PUT", "partNumber="), parts, "{size}");
        assert_eq!(count(&fake, "DELETE", ""), 0);
        let seen = fake.seen();
        if parts > 0 {
            let complete = seen
                .iter()
                .find(|seen| seen.asks("POST", "uploadId=up%2B1"));
            let listed = String::from_utf8(complete.unwrap().body.clone()).unwrap();
            let numbers: Vec<&str> = listed
                .split("<PartNumber>")
                .skip(1)
                .map(|part| part.split('<').next().unwrap())
                .collect();
            let expected: Vec<String> = (1..=parts).map(|number| number.to_string()).collect();
            assert_eq!(numbers, expected);
        }
        let mut sent: Vec<(String, Vec<u8>)> = seen
            .into_iter()
            .filter(|seen| seen.method == "PUT")
            .map(|seen| (seen.query, seen.body))
            .collect();
        sent.sort();
        assert_eq!(
            sent.into_iter()
                .flat_map(|(_, body)| body)
                .collect::<Vec<u8>>(),
            body
        );
    }
}

#[tokio::test]
async fn a_source_of_another_length_is_not_stored() {
    for size in [PART / 2, 3 * PART] {
        for real in [size - 1, size + 1] {
            let (fake, client) = stand(|_, _| None);
            let result = sent(&client, size, Cursor::new(bytes(real))).await;
            assert_eq!(result, lost(Why::Length), "{size} {real}");
            assert_eq!(count(&fake, "PUT", "").min(1), usize::from(size > PART));
            assert_eq!(count(&fake, "POST", "uploadId="), 0);
            assert_eq!(
                count(&fake, "DELETE", "uploadId=up%2B1"),
                usize::from(size > PART)
            );
        }
    }
}

#[tokio::test]
async fn a_source_the_caller_does_not_confirm_is_not_stored() {
    for size in [PART / 2, 3 * PART] {
        let (fake, client) = stand(|_, _| None);
        let source = Cursor::new(bytes(size));
        let result = client
            .send(
                "a",
                size as u64,
                source,
                || false,
                |_| ready(true),
                |_| ready(false),
            )
            .await;
        assert_eq!(result, lost(Why::Rejected));
        assert_eq!(count(&fake, "PUT", "uploadId=") > 0, size > PART);
        assert_eq!(count(&fake, "POST", "uploadId="), 0);
        assert_eq!(count(&fake, "DELETE", ""), usize::from(size > PART));
    }
}

#[tokio::test]
async fn a_refused_part_ends_the_upload_and_the_first_failure_is_told() {
    let (fake, client) = stand(|seen, _| {
        (seen.asks("PUT", "") || seen.method == "DELETE").then(|| refusal(403, "AccessDenied"))
    });
    let result = sent(&client, 3 * PART, Cursor::new(bytes(3 * PART))).await;
    let expected = Unsent {
        why: Why::Storage(Fault::Denied),
        stored: false,
        left: Some("up+1".to_owned()),
    };
    assert_eq!(result, Err(expected));
    assert_eq!(count(&fake, "DELETE", "uploadId="), 1);
    assert_eq!(count(&fake, "POST", "uploadId="), 0);
}

#[tokio::test]
async fn a_stop_or_a_dropped_sending_leaves_no_upload() {
    for is_dropped in [false, true] {
        let (fake, client) = stand(|_, _| None);
        let stopped = Arc::new(AtomicBool::new(false));
        let (source, mut feed) = duplex(8 * PART);
        feed.write_all(&bytes(2 * PART)).await.unwrap();
        let sign = Arc::clone(&stopped);
        let sending = client.send(
            "a",
            5000,
            source,
            move || sign.load(Ordering::SeqCst),
            |_| ready(true),
            |_| ready(true),
        );
        if is_dropped {
            tokio::select! {
                sent = sending => panic!("{sent:?}"),
                () = fake.until(2, "PUT", "partNumber=") => {}
            }
        } else {
            let stop = async {
                fake.until(2, "PUT", "partNumber=").await;
                stopped.store(true, Ordering::SeqCst);
            };
            let (result, ()) = tokio::join!(sending, stop);
            assert_eq!(result, lost(Why::Stopped));
        }
        fake.until(1, "DELETE", "").await;
        assert_eq!(count(&fake, "DELETE", "uploadId=up%2B1"), 1);
        assert_eq!(count(&fake, "POST", "uploadId="), 0);
    }
}

#[tokio::test]
async fn an_error_inside_a_good_status_is_an_error() {
    for (code, asked, stored, fault) in [
        ("AccessDenied", 1, false, Fault::Denied),
        (
            "InternalError",
            6,
            true,
            Fault::Refused {
                status: 200,
                code: Some("InternalError".to_owned()),
            },
        ),
    ] {
        let (fake, client) =
            stand(move |seen, _| seen.asks("POST", "uploadId=").then(|| refusal(200, code)));
        let result = sent(&client, 2 * PART, Cursor::new(bytes(2 * PART))).await;
        let expected = if stored { unsure } else { lost };
        assert_eq!(result, expected(Why::Storage(fault)));
        assert_eq!(count(&fake, "POST", "uploadId="), asked);
        assert_eq!(count(&fake, "DELETE", "uploadId="), 1);
    }
}

#[tokio::test]
async fn a_finished_upload_whose_answer_was_lost_counts_only_when_the_object_is_new() {
    for (old, expected) in [
        (None, Ok(())),
        (Some(PART), Ok(())),
        (Some(2 * PART), unsure(Why::Storage(Fault::Missing))),
    ] {
        let asked = AtomicUsize::new(0);
        let (_fake, client) = stand(move |seen, shelf| {
            if seen.method == "HEAD" && asked.load(Ordering::SeqCst) == 0 {
                *shelf.whole.lock().unwrap() = old.map(bytes);
            }
            if seen.asks("POST", "uploadId=") {
                return Some(match asked.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        shelf.answer(seen);
                        refusal(504, "GatewayTimeout")
                    }
                    _ => refusal(404, "NoSuchUpload"),
                });
            }
            None
        });
        let result = sent(&client, 2 * PART, Cursor::new(bytes(2 * PART))).await;
        assert_eq!(result, expected, "{old:?}");
    }
}

#[tokio::test]
async fn a_finish_without_any_answer_is_settled_by_the_object() {
    for is_stored in [true, false] {
        let (_fake, mut client) = stand(move |seen, shelf| {
            if !seen.asks("POST", "uploadId=") {
                return None;
            }
            if is_stored {
                shelf.answer(seen);
            }
            Some(Reply::Silence)
        });
        client.finish = Duration::from_millis(200);
        client.pauses = &[];
        let result = sent(&client, 2 * PART, Cursor::new(bytes(2 * PART))).await;
        let expected = if is_stored {
            Ok(())
        } else {
            unsure(Why::Storage(Fault::Slow))
        };
        assert_eq!(result, expected);
    }
}

#[tokio::test]
async fn a_stop_after_the_confirmation_waits_for_the_end_but_not_for_ever() {
    for (size, is_answered) in [
        (PART / 2, true),
        (PART / 2, false),
        (2 * PART, true),
        (2 * PART, false),
    ] {
        let stopped = Arc::new(AtomicBool::new(false));
        let sign = Arc::clone(&stopped);
        let (notice, noticed) = mpsc::channel();
        let noticed = Mutex::new(noticed);
        let (_fake, mut client) = stand(move |seen, _| {
            let is_last =
                seen.asks("POST", "uploadId=") || (seen.method == "PUT" && seen.query.is_empty());
            if !is_last {
                return None;
            }
            sign.store(true, Ordering::SeqCst);
            let _ = noticed.lock().unwrap().recv();
            (!is_answered).then_some(Reply::Silence)
        });
        if !is_answered {
            client.grace = Duration::from_millis(100);
        }
        let is_stopped = || {
            let is_stopped = stopped.load(Ordering::SeqCst);
            if is_stopped {
                let _ = notice.send(());
            }
            is_stopped
        };
        let source = Cursor::new(bytes(size));
        let result = client
            .send(
                "a",
                size as u64,
                source,
                is_stopped,
                |_| ready(true),
                |_| ready(true),
            )
            .await;
        let expected = if is_answered {
            Ok(())
        } else {
            unsure(Why::Stopped)
        };
        assert_eq!(result, expected, "{size}");
    }
}

#[tokio::test]
async fn the_id_of_an_upload_is_told_before_the_first_part() {
    for (size, told) in [(PART / 2, None), (2 * PART, Some("up+1"))] {
        let (fake, client) = stand(|_, _| None);
        let known = Mutex::new(None);
        let begun = |id: &str| {
            *known.lock().unwrap() = Some(id.to_owned());
            ready(false)
        };
        let source = Cursor::new(bytes(size));
        let result = client
            .send("a", size as u64, source, || false, begun, |_| ready(true))
            .await;
        assert_eq!(known.into_inner().unwrap().as_deref(), told);
        let parts = (
            count(&fake, "PUT", "partNumber="),
            count(&fake, "DELETE", ""),
        );
        if told.is_some() {
            assert_eq!((result, parts), (lost(Why::Rejected), (0, 1)));
        } else {
            assert_eq!((result, parts), (Ok(()), (0, 0)));
        }
    }
}

#[tokio::test]
async fn a_large_sending_tells_what_is_wrong_with_the_keys_and_the_clock() {
    let clock = Fault::Clock {
        server: None,
        date: None,
    };
    for (code, fault) in [
        ("SignatureDoesNotMatch", Fault::SecretKey),
        ("RequestTimeTooSkewed", clock),
    ] {
        let (_fake, client) = stand(move |seen, _| {
            Some(if seen.method == "HEAD" {
                xml(403, "")
            } else {
                refusal(403, code)
            })
        });
        let result = sent(&client, 2 * PART, Cursor::new(bytes(2 * PART))).await;
        assert_eq!(result, lost(Why::Storage(fault)));
    }
}

#[tokio::test]
async fn a_stored_object_of_another_size_is_an_error() {
    let (_fake, client) = stand(|seen, _| {
        let size = ("Content-Length", "3".to_owned());
        (seen.method == "HEAD").then(|| Reply::Answer(200, vec![size], String::new()))
    });
    for size in [PART / 2, 2 * PART] {
        let result = sent(&client, size, Cursor::new(bytes(size))).await;
        assert_eq!(result, unsure(Why::Size { found: Some(3) }));
    }
}

#[tokio::test]
async fn a_source_that_breaks_is_named() {
    let (fake, client) = stand(|_, _| None);
    let broken = Cursor::new(bytes(PART)).chain(Broken);
    let result = sent(&client, 2 * PART, broken).await;
    assert_eq!(result, lost(Why::Source(ErrorKind::InvalidData)));
    assert_eq!(count(&fake, "DELETE", "uploadId="), 1);
}

struct Broken;

impl AsyncRead for Broken {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Err(ErrorKind::InvalidData.into()))
    }
}
