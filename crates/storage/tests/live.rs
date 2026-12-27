use std::env;
use std::future::ready;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use keel_storage::{After, Client, Fault, Keys, Place, Style, Unsent, Why};
use ring::digest::{SHA256, digest};
use tokio::io::{AsyncWriteExt as _, duplex};

const LARGE: usize = (40 << 20) + 7;
const PART: usize = 16 << 20;

fn setting(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn client_of(bucket: &str, prefix: &str, secret: &str) -> Client {
    let endpoint = setting("KEEL_TEST_STORAGE");
    let place = Place::new(&endpoint, bucket, prefix, None, Style::Path).unwrap();
    let keys = Keys::new(&setting("KEEL_TEST_STORAGE_ACCESS"), secret).unwrap();
    Client::new(place, keys, None).unwrap()
}

async fn client(prefix: &str) -> Client {
    let bucket = setting("KEEL_TEST_STORAGE_BUCKET");
    let client = client_of(&bucket, prefix, &setting("KEEL_TEST_STORAGE_SECRET"));
    let checked = client.check().await;
    assert_eq!((checked.failed, checked.left), (None, false));
    assert_eq!(checked.region, setting("KEEL_TEST_STORAGE_REGION"));
    assert_eq!(checked.style, Style::Path);
    client
}

fn bytes(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at / 7 % 251) as u8).collect()
}

async fn read(client: &Client, key: &str) -> Vec<u8> {
    let mut object = client.get(key).await.unwrap();
    let mut read = Vec::new();
    while let Some(chunk) = object.chunk().await.unwrap() {
        read.extend_from_slice(&chunk);
    }
    assert_eq!(object.size(), read.len() as u64);
    read
}

#[tokio::test]
#[ignore = "needs a storage: tests/live.sh"]
async fn objects_of_any_size_come_back_as_they_were_sent() {
    let client = client("live/objects").await;
    let small = Bytes::from_static(b"a small copy");
    client.put("a b+c%41é.tar", small.clone()).await.unwrap();
    assert_eq!(read(&client, "a b+c%41é.tar").await, small);

    let large = bytes(LARGE);
    let source = Cursor::new(large.clone());
    client
        .send(
            "sub/large.tar",
            LARGE as u64,
            source,
            || false,
            |_| ready(true),
            |_| ready(true),
        )
        .await
        .unwrap();
    assert_eq!(client.head("sub/large.tar").await, Ok(Some(LARGE as u64)));
    let back = read(&client, "sub/large.tar").await;
    assert_eq!(
        digest(&SHA256, &back).as_ref(),
        digest(&SHA256, &large).as_ref()
    );

    let object = client.get("sub/large.tar").await.unwrap();
    let (mark, patience) = (object.mark().unwrap().clone(), object.patience());
    drop(object);
    let last = LARGE - 9;
    let mut rest = client
        .get_from("sub/large.tar", last as u64, &mark, patience)
        .await
        .unwrap();
    assert_eq!(rest.chunk().await.unwrap().unwrap(), &large[last..]);
    client.put("sub/large.tar", small).await.unwrap();
    let other = client.get_from("sub/large.tar", 9, &mark, patience).await;
    assert_eq!(other.unwrap_err(), Fault::Replaced);

    let keys = |listed: keel_storage::Listed| -> Vec<String> {
        listed
            .objects
            .into_iter()
            .map(|object| object.key)
            .collect()
    };
    let listed = client.list("", None).await.unwrap();
    assert_eq!((listed.skipped, &listed.next), (0, &None));
    assert_eq!(keys(listed), ["a b+c%41é.tar", "sub/large.tar"]);
    let rest = client
        .list("", Some(&After::key("a b+c%41é.tar")))
        .await
        .unwrap();
    assert_eq!(keys(rest), ["sub/large.tar"]);

    for key in ["a b+c%41é.tar", "sub/large.tar", "never/was"] {
        client.delete(key).await.unwrap();
        assert_eq!(client.head(key).await, Ok(None));
    }
}

#[tokio::test]
#[ignore = "needs a storage: tests/live.sh"]
async fn a_stopped_upload_leaves_nothing_unfinished() {
    let client = client("live/stopped").await;
    let known = client.begin("known.tar").await.unwrap();
    let found = client.uploads("", None).await.unwrap().uploads;
    assert_eq!(found.len(), 1);
    assert_eq!((&found[0].key[..], &found[0].id), ("known.tar", &known));
    assert!(found[0].started.is_some());
    client.abort("known.tar", &known).await.unwrap();

    let (source, mut feed) = duplex(1 << 20);
    let stopped = AtomicBool::new(false);
    let sending = client.send(
        "large.tar",
        LARGE as u64,
        source,
        || stopped.load(Ordering::SeqCst),
        |_| ready(true),
        |_| ready(true),
    );
    let feeding = async {
        feed.write_all(&bytes(PART + 5)).await.unwrap();
        while client.uploads("", None).await.unwrap().uploads.is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stopped.store(true, Ordering::SeqCst);
    };
    let (sent, ()) = tokio::join!(sending, feeding);
    let expected = Unsent {
        why: Why::Stopped,
        stored: false,
        left: None,
    };
    assert_eq!(sent, Err(expected));
    assert_eq!(client.uploads("", None).await.unwrap().uploads, []);
    assert_eq!(client.head("large.tar").await, Ok(None));
}

#[tokio::test]
#[ignore = "needs a storage: tests/live.sh"]
async fn a_wrong_secret_and_a_missing_bucket_are_told_apart() {
    let bucket = setting("KEEL_TEST_STORAGE_BUCKET");
    let wrong = client_of(&bucket, "live", "another-secret");
    assert_eq!(wrong.list("", None).await, Err(Fault::SecretKey));
    let secret = setting("KEEL_TEST_STORAGE_SECRET");
    let nowhere = client_of("no-such-bucket", "live", &secret);
    assert_eq!(nowhere.list("", None).await, Err(Fault::Bucket));
}
