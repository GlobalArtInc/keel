use std::time::Duration;

use bytes::Bytes;

use super::server::{Fake, Reply, refusal, xml};
use crate::fault::Fault;
use crate::object::Edition;

const TEXT: &str = "copy of a site";
const FROM: usize = 4;
const LEFT: Duration = Duration::from_secs(30);

fn tag(tag: &str) -> (&'static str, String) {
    ("ETag", tag.to_owned())
}

fn range(range: &str) -> (&'static str, String) {
    ("Content-Range", format!("bytes {range}"))
}

fn rest(headers: Vec<(&'static str, String)>) -> Reply {
    Reply::Answer(206, headers, TEXT[FROM..].to_owned())
}

fn broken() -> Reply {
    let size = ("Content-Length", TEXT.len().to_string());
    Reply::Answer(200, vec![tag("\"one\""), size], TEXT[..FROM].to_owned())
}

async fn marked(fake: &Fake) -> Edition {
    let mut object = fake.client().get("a").await.unwrap();
    assert_eq!(
        object.chunk().await,
        Ok(Some(Bytes::from(&TEXT.as_bytes()[..FROM])))
    );
    assert_eq!(object.chunk().await, Err(Fault::Unreachable));
    object.mark().unwrap().clone()
}

#[tokio::test]
async fn an_object_goes_on_from_the_place_where_it_broke_off() {
    let fake = Fake::start(|seen| match seen.header("range") {
        "" => broken(),
        _ => rest(vec![tag("\"one\""), range("4-13/14")]),
    });
    let mark = marked(&fake).await;
    let mut object = fake
        .client()
        .get_from("a", FROM as u64, &mark, LEFT)
        .await
        .unwrap();
    assert_eq!((object.size(), object.mark()), (14, Some(&mark)));
    assert!(object.patience() < LEFT);
    let mut read = Vec::new();
    while let Some(chunk) = object.chunk().await.unwrap() {
        read.extend_from_slice(&chunk);
    }
    assert_eq!(read, TEXT.as_bytes()[FROM..]);
    let seen = &fake.seen()[1];
    assert_eq!(seen.header("range"), "bytes=4-");
    assert_eq!(seen.header("if-match"), "\"one\"");
    assert!(
        seen.header("authorization")
            .contains("SignedHeaders=host;if-match;range;x-amz-content-sha256;x-amz-date,")
    );
}

#[tokio::test]
async fn an_answer_that_is_not_the_rest_of_the_same_object_is_refused_at_once() {
    type Answer = fn() -> Reply;
    let answers: [(Answer, Fault); 10] = [
        (|| xml(200, TEXT), Fault::NoRange),
        (|| xml(204, ""), Fault::NotStorage),
        (|| rest(vec![]), Fault::NotStorage),
        (|| rest(vec![range("3-13/14")]), Fault::NotStorage),
        (|| rest(vec![range("4-14/15")]), Fault::NotStorage),
        (|| rest(vec![range("4-13/*")]), Fault::NotStorage),
        (
            || rest(vec![tag("\"two\""), range("4-13/14")]),
            Fault::Replaced,
        ),
        (|| refusal(412, "PreconditionFailed"), Fault::Replaced),
        (|| refusal(416, "InvalidRange"), Fault::Replaced),
        (|| refusal(404, "NoSuchKey"), Fault::Missing),
    ];
    for (answer, expected) in answers {
        let fake = Fake::start(move |seen| match seen.header("range") {
            "" => broken(),
            _ => answer(),
        });
        let mark = marked(&fake).await;
        let client = fake.client();
        let rest = client.get_from("a", FROM as u64, &mark, LEFT).await;
        assert_eq!(rest.unwrap_err(), expected);
        assert_eq!(fake.seen().len(), 2, "{expected:?}");
    }
}

#[tokio::test]
async fn the_rest_is_waited_for_no_longer_than_is_left() {
    let fake = Fake::start(|seen| match seen.header("range") {
        "" => broken(),
        _ => Reply::Silence,
    });
    let mark = marked(&fake).await;
    let left = Duration::from_millis(50);
    let rest = fake.client().get_from("a", FROM as u64, &mark, left).await;
    assert_eq!(rest.unwrap_err(), Fault::Slow);
}

#[tokio::test]
async fn only_a_tag_that_names_the_very_bytes_is_a_mark() {
    for (told, is_mark) in [("\"one\"", true), ("W/\"one\"", false), ("o ne", false)] {
        let fake = Fake::start(move |_| Reply::Answer(200, vec![tag(told)], TEXT.to_owned()));
        let object = fake.client().get("a").await.unwrap();
        assert_eq!(object.mark().is_some(), is_mark, "{told}");
    }
}
