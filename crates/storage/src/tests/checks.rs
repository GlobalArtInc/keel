use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Mutex;
use std::thread;

use super::server::{Fake, Reply, Seen, client_at, refusal, xml};
use crate::check::Step;
use crate::fault::Fault;
use crate::place::Style;

#[derive(Default)]
struct Shelf(Mutex<Option<String>>);

impl Shelf {
    fn answer(&self, seen: &Seen) -> Reply {
        let mut held = self.0.lock().unwrap();
        match (seen.method.as_str(), seen.query.as_str()) {
            ("GET", query) if query.contains("list-type=2") => {
                xml(200, "<ListBucketResult></ListBucketResult>")
            }
            ("GET", _) => xml(200, held.as_deref().unwrap_or_default()),
            ("HEAD", _) => xml(if held.is_some() { 200 } else { 404 }, ""),
            ("POST", _) => xml(
                200,
                "<InitiateMultipartUploadResult><UploadId>up</UploadId></InitiateMultipartUploadResult>",
            ),
            ("PUT", _) => {
                *held = Some(String::from_utf8(seen.body.clone()).unwrap());
                xml(200, "")
            }
            ("DELETE", "") => {
                *held = None;
                xml(204, "")
            }
            _ => xml(204, ""),
        }
    }
}

fn stand(odd: impl Fn(&Seen) -> Option<Reply> + Send + Sync + 'static) -> Fake {
    let shelf = Shelf::default();
    Fake::start(move |seen| odd(seen).unwrap_or_else(|| shelf.answer(seen)))
}

fn deletes(fake: &Fake) -> usize {
    let seen = fake.seen();
    seen.iter()
        .filter(|seen| seen.asks("DELETE", "") && seen.query.is_empty())
        .count()
}

#[tokio::test]
async fn a_check_walks_every_step_and_removes_its_object() {
    let fake = stand(|_| None);
    let checked = fake.client().check().await;
    assert_eq!((checked.failed, checked.left), (None, false));
    assert_eq!(checked.region, "us-east-1");
    assert_eq!(checked.style, Style::Path);
    assert_eq!(deletes(&fake), 1);
    assert_eq!(fake.seen().len(), 7);
}

#[tokio::test]
async fn a_check_names_the_step_that_fails() {
    type Asks = fn(&Seen) -> bool;
    let steps: [(Asks, Step, bool, usize); 5] = [
        (
            |seen| seen.query.contains("list-type"),
            Step::List,
            false,
            0,
        ),
        (|seen| seen.method == "PUT", Step::Write, false, 0),
        (
            |seen| seen.method == "GET" && seen.query.is_empty(),
            Step::Read,
            false,
            1,
        ),
        (|seen| seen.method == "POST", Step::Parts, false, 1),
        (
            |seen| seen.method == "DELETE" && seen.query.is_empty(),
            Step::Delete,
            true,
            1,
        ),
    ];
    for (asks, step, left, removed) in steps {
        let fake = stand(move |seen| asks(seen).then(|| refusal(403, "AccessDenied")));
        let checked = fake.client().check().await;
        assert_eq!(checked.failed, Some((step, Fault::Denied)));
        assert_eq!((checked.left, deletes(&fake)), (left, removed), "{step:?}");
    }
    let other =
        stand(|seen| (seen.method == "GET" && seen.query.is_empty()).then(|| xml(200, "other")));
    let checked = other.client().check().await;
    assert_eq!(checked.failed, Some((Step::Read, Fault::Mismatch)));
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut gone = stand(|_| None);
    gone.port = nobody.local_addr().unwrap().port();
    drop(nobody);
    let checked = gone.client().check().await;
    assert_eq!(checked.failed, Some((Step::Address, Fault::Unreachable)));
}

#[tokio::test]
async fn a_storage_that_wants_the_bucket_in_the_name_is_asked_that_way() {
    let fake = stand(|seen| {
        let is_hosted = seen
            .header("host")
            .starts_with("copies.storage.example.com");
        (!is_hosted).then(|| refusal(403, "SecondLevelDomainForbidden"))
    });
    let checked = fake.client().check().await;
    assert_eq!((checked.failed, checked.style), (None, Style::Host));
    assert!(fake.seen()[2].path.starts_with("/keel/site/check/"));

    let neither = stand(|_| Some(refusal(403, "SecondLevelDomainForbidden")));
    let checked = neither.client().check().await;
    let fault = Fault::Refused {
        status: 403,
        code: Some("SecondLevelDomainForbidden".to_owned()),
    };
    assert_eq!(checked.failed, Some((Step::List, fault)));
    assert_eq!(checked.style, Style::Path);
}

#[tokio::test]
async fn an_own_certificate_is_trusted_only_when_it_is_given() {
    let fake = Fake::start_secure(|_| refusal(404, "NoSuchBucket"));
    let checked = fake.secure_client(None).check().await;
    assert_eq!(checked.failed, Some((Step::Tls, Fault::Certificate)));
    assert!(fake.seen().is_empty());
    let checked = fake.secure_client(Some(&fake.ca)).check().await;
    assert_eq!(checked.failed, Some((Step::List, Fault::Bucket)));

    let plain = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!(
        "https://storage.example.com:{}",
        plain.local_addr().unwrap().port()
    );
    thread::spawn(move || {
        for mut socket in plain.incoming().flatten() {
            let _ = socket.read(&mut [0; 4096]);
            let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        }
    });
    let client = client_at(&endpoint, None, vec![Ipv4Addr::LOCALHOST.into()]);
    let checked = client.check().await;
    assert_eq!(checked.failed, Some((Step::Tls, Fault::Handshake)));
}
