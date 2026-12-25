#[path = "support/s3.rs"]
mod support;

use std::io::Write;
use std::time::{Duration, Instant};

use axum::http::Method;
use keel_storage::{Body, Error, Features, Kept, Limits, Lock, LockMode, PUT_MAX, Storage, Target};
use support::{BUCKET, FakeS3, KEY, REGION, Reply, SECRET};
use tokio::time::timeout;

const PREFIX: &str = "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one";

fn target(endpoint: &str, prefix: &str) -> Target {
    Target::S3 {
        endpoint: endpoint.to_owned(),
        region: REGION.to_owned(),
        bucket: BUCKET.to_owned(),
        prefix: prefix.to_owned(),
        path_style: true,
        key: KEY.to_owned(),
        secret: SECRET.to_owned(),
    }
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.backoff = Duration::from_millis(1);
    limits.plain_loopback = true;
    limits
}

fn storage(fake: &FakeS3) -> Storage {
    Storage::open(target(&fake.endpoint, PREFIX), limits()).unwrap()
}

fn impatient(fake: &FakeS3, attempts: u32) -> Storage {
    let mut limits = limits();
    limits.idle = Duration::from_millis(150);
    limits.attempts = attempts;
    Storage::open(target(&fake.endpoint, ""), limits).unwrap()
}

async fn put(storage: &Storage, name: &str, content: &[u8]) -> Result<(), Error> {
    let body = Body::from(content.to_vec());
    storage.put(name, body, content.len() as u64).await?;
    Ok(())
}

async fn read(storage: &Storage, name: &str) -> Result<Vec<u8>, Error> {
    let mut copy = storage.get(name).await?;
    let mut content = Vec::new();
    while let Some(chunk) = copy.chunk().await? {
        content.extend_from_slice(&chunk);
    }
    Ok(content)
}

async fn folders(storage: &Storage, prefix: &str) -> Result<(Vec<Vec<String>>, u64), Error> {
    let mut list = storage.folders(prefix)?;
    let (mut pages, mut skipped) = (Vec::new(), 0);
    while let Some(page) = list.next().await? {
        pages.push(page.names);
        skipped += page.skipped;
    }
    Ok((pages, skipped))
}

fn file(content: &[u8]) -> Body {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(content).unwrap();
    file.into()
}

#[tokio::test]
async fn a_copy_goes_under_a_prefix_with_a_plus_a_space_and_another_alphabet_and_comes_back() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    let long: Vec<u8> = (0..600_001u32).map(|n| (n % 251) as u8).collect();
    let stored = storage.put("a/long.sealed", file(&long), 600_001).await;
    let stored = stored.unwrap();
    assert_eq!((stored.size, stored.sha256.len()), (600_001, 64));
    put(&storage, "a/empty", b"").await.unwrap();
    let keys: Vec<String> = fake.bucket().objects.keys().cloned().collect();
    assert_eq!(
        keys,
        [
            format!("{PREFIX}/a/empty"),
            format!("{PREFIX}/a/long.sealed")
        ]
    );
    assert_eq!(read(&storage, "a/long.sealed").await.unwrap(), long);
    assert_eq!(read(&storage, "a/empty").await.unwrap(), b"");
    let head = storage.head("a/long.sealed").await.unwrap().unwrap();
    let at = "2026-12-25T10:00:00Z".parse().ok();
    assert_eq!((head.size, head.modified), (600_001, at));
    storage.delete("a/long.sealed").await.unwrap();
    assert_eq!(storage.head("a/long.sealed").await, Ok(None));
    assert_eq!(read(&storage, "a/long.sealed").await, Err(Error::Missing));
}

#[tokio::test]
async fn a_list_of_two_pages_comes_whole_and_a_name_that_leads_elsewhere_is_only_counted() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    let names: Vec<String> = (0..1001).map(|n| format!("copy-{n:04}")).collect();
    {
        let mut bucket = fake.bucket();
        for name in &names {
            bucket.objects.insert(format!("{PREFIX}/{name}"), vec![7]);
        }
        bucket.objects.insert(format!("{PREFIX}/other"), vec![7]);
        bucket.foreign = vec![
            "../../x",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/copy-/../../x",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/copy- 1",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/other",
        ];
    }
    let mut list = storage.list("copy-").unwrap();
    let first = list.next().await.unwrap().unwrap();
    let second = list.next().await.unwrap().unwrap();
    assert_eq!(list.next().await, Ok(None));
    assert_eq!((first.entries.len(), first.skipped), (1000, 4));
    assert_eq!((second.entries.len(), second.skipped), (1, 0));
    let listed = first.entries.iter().chain(&second.entries);
    assert!(listed.map(|entry| &entry.name).eq(&names));
}

#[tokio::test]
async fn the_folders_right_under_a_prefix_come_once_and_what_they_hold_is_not_asked_for() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    let names: Vec<String> = (0..2500).map(|n| format!("m-{n:04}")).collect();
    {
        let mut bucket = fake.bucket();
        for name in &names {
            for inside in ["config", "data/00/ff", "data/01/ff"] {
                let key = format!("{PREFIX}/machines/{name}/{inside}");
                bucket.objects.insert(key, vec![7]);
            }
        }
        for beside in ["machines/readme", "machines/z 1", "other/folder/x"] {
            bucket.objects.insert(format!("{PREFIX}/{beside}"), vec![7]);
        }
        bucket.foreign = vec![
            "../../x/",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/machines/../",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/machines/a b/",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/machines/a/b/",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/machines/no-slash",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/other/",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/machines/",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/machines/m-0000/",
            "\u{43a}\u{43e}\u{43f}\u{438}\u{438} a+b/panel one/machines/m-1500/",
        ];
    }
    let (pages, skipped) = folders(&storage, "machines/").await.unwrap();
    assert_eq!((pages.len(), skipped), (3, 7));
    let mut found = pages.concat();
    assert_eq!(found.remove(1000), "m-1500");
    let once = names.iter().filter(|name| *name != "m-1500");
    assert!(found.iter().eq(once));
    assert_eq!(fake.bucket().asked, [Method::GET, Method::GET, Method::GET]);
    fake.bucket().foreign.clear();
    let all = folders(&storage, "").await.unwrap();
    assert_eq!(all, (vec![vec!["machines".into(), "other".into()]], 0));
    assert_eq!(folders(&storage, "none/").await, Ok((vec![vec![]], 0)));
}

#[tokio::test]
async fn an_empty_page_is_not_the_end_of_the_folders() {
    let fake = FakeS3::start().await;
    let more = |token: &str, rows: &str| {
        Reply::Say(format!(
            "<ListBucketResult>{rows}<IsTruncated>true</IsTruncated><NextContinuationToken>{token}</NextContinuationToken></ListBucketResult>"
        ))
    };
    let grouped = "<CommonPrefixes><Prefix>a/</Prefix><Prefix>b/</Prefix></CommonPrefixes>";
    fake.reply([
        more("1", ""),
        more("2", "<Contents><Key>readme</Key></Contents>"),
        more("3", grouped),
        Reply::Say("<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>".into()),
    ]);
    let (pages, skipped) = folders(&impatient(&fake, 1), "").await.unwrap();
    let both = vec!["a".to_owned(), "b".to_owned()];
    assert_eq!((pages, skipped), (vec![vec![], vec![], both, vec![]], 0));
}

#[tokio::test]
async fn a_get_cut_in_the_middle_is_an_error_and_not_a_short_copy() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    put(&storage, "copy", &[7; 100_000]).await.unwrap();
    fake.reply([Reply::CutAnswer]);
    let mut copy = storage.get("copy").await.unwrap();
    let mut got = 0;
    let error = loop {
        match copy.chunk().await {
            Ok(chunk) => got += chunk.expect("an end that is not one").len(),
            Err(error) => break error,
        }
    };
    assert_eq!((error, copy.size()), (Error::Unreachable, 100_000));
    assert!(got <= 50_000);
    assert!(copy.chunk().await.is_err());
    assert_eq!(fake.bucket().asked, [Method::GET]);
}

#[tokio::test]
async fn a_put_cut_in_the_middle_goes_again_whole_and_after_three_cuts_nothing_is_stored() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    let content = vec![7; 3 << 20];
    fake.reply([Reply::CutRequest]);
    let sent = storage.put("copy", file(&content), 3 << 20).await;
    assert!(sent.is_ok());
    assert_eq!(fake.bucket().asked.len(), 2);
    assert_eq!(read(&storage, "copy").await.unwrap(), content);
    fake.bucket().objects.clear();
    fake.reply([Reply::CutRequest, Reply::CutRequest, Reply::CutRequest]);
    let sent = storage.put("copy", file(&content), 3 << 20).await;
    assert_eq!(sent, Err(Error::Unreachable));
    assert_eq!(fake.bucket().asked.len(), 3);
    assert!(fake.bucket().objects.is_empty());
}

#[tokio::test]
async fn each_refusal_has_its_own_name_and_tells_neither_the_key_nor_the_address() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    for (status, code, expected) in [
        (403, "AccessDenied", Error::Denied),
        (403, "RequestTimeTooSkewed", Error::Clock),
        (404, "NoSuchBucket", Error::Missing),
        (409, "ObjectLockedByRetention", Error::Locked),
        (507, "NoSpace", Error::Full),
        (
            400,
            "KEYFORTESTS <secret>",
            Error::Other("http_400".to_owned()),
        ),
        (
            400,
            "KEYFORTESTS secret",
            Error::Other("http_400".to_owned()),
        ),
    ] {
        fake.reply([Reply::Refuse(status, code)]);
        assert_eq!(put(&storage, "copy", b"x").await, Err(expected.clone()));
        fake.reply([Reply::Refuse(status, code)]);
        let error = storage.delete("copy").await.unwrap_err();
        assert_eq!(error, expected);
        for hidden in [KEY, SECRET, "127.0.0.1"] {
            assert!(!format!("{error} {error:?} {storage:?}").contains(hidden));
        }
    }
    let wrong = Target::S3 {
        endpoint: fake.endpoint.clone(),
        region: REGION.to_owned(),
        bucket: BUCKET.to_owned(),
        prefix: String::new(),
        path_style: true,
        key: KEY.to_owned(),
        secret: "another".to_owned(),
    };
    let wrong = Storage::open(wrong, limits()).unwrap();
    assert_eq!(put(&wrong, "copy", b"x").await, Err(Error::Denied));
    assert_eq!(wrong.features().await, Err(Error::Denied));
}

#[tokio::test]
async fn a_success_that_confirms_nothing_is_an_error() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    put(&storage, "copy", b"x").await.unwrap();
    for status in [200, 202] {
        let expected = Err(Error::Other(format!("http_{status}")));
        fake.reply([Reply::Refuse(status, "InternalError")]);
        assert_eq!(put(&storage, "copy", b"y").await, expected);
        fake.reply([Reply::Refuse(status, "InternalError")]);
        assert_eq!(storage.delete("copy").await, expected);
    }
    for status in [203, 206] {
        let expected = Err(Error::Other(format!("http_{status}")));
        fake.reply([Reply::Refuse(status, "InternalError")]);
        assert_eq!(read(&storage, "copy").await.map(|_| ()), expected);
        fake.reply([Reply::Refuse(status, "InternalError")]);
        assert_eq!(storage.head("copy").await.map(|_| ()), expected);
    }
    fake.reply([Reply::Say(String::new())]);
    assert_eq!(storage.delete("copy").await, Ok(()));
}

#[tokio::test]
async fn a_busy_storage_is_asked_three_times_and_a_deletion_goes_once() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    let busy = |times: usize| (0..times).map(|_| Reply::Refuse(503, "SlowDown"));
    fake.reply(busy(2));
    put(&storage, "copy", b"x").await.unwrap();
    fake.reply(busy(2));
    assert_eq!(read(&storage, "copy").await.unwrap(), b"x");
    fake.reply(busy(2));
    assert!(storage.head("copy").await.unwrap().is_some());
    fake.reply(busy(2));
    let page = storage.list("").unwrap().next().await.unwrap().unwrap();
    assert_eq!(page.entries.len(), 1);
    fake.reply(busy(3));
    let slow = Error::Other("SlowDown".to_owned());
    assert_eq!(put(&storage, "copy", b"y").await, Err(slow.clone()));
    fake.reply(busy(1));
    assert_eq!(storage.delete("copy").await, Err(slow));
    assert_eq!(fake.bucket().asked, [Method::DELETE]);
}

#[tokio::test]
async fn a_storage_that_falls_silent_is_broken_off() {
    let fake = FakeS3::start().await;
    let storage = impatient(&fake, 1);
    fake.reply([Reply::Silence, Reply::Silence]);
    assert_eq!(put(&storage, "copy", b"x").await, Err(Error::Unreachable));
    assert_eq!(storage.head("copy").await, Err(Error::Unreachable));
    let storage = impatient(&fake, 3);
    put(&storage, "copy", b"halves").await.unwrap();
    fake.reply([Reply::HalfAnswer, Reply::HalfAnswer, Reply::HalfAnswer]);
    let halted = timeout(Duration::from_secs(10), read(&storage, "copy")).await;
    assert_eq!(halted, Ok(Err(Error::Unreachable)));
}

#[tokio::test]
async fn a_storage_has_longer_to_answer_once_the_whole_body_was_handed_over() {
    let fake = FakeS3::start().await;
    fake.reply([Reply::Late(Duration::from_millis(200))]);
    let sent = put(&impatient(&fake, 1), "copy", b"x").await;
    assert_eq!(sent, Ok(()));
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let (fake, other) = (FakeS3::start().await, FakeS3::start().await);
    fake.reply([Reply::Redirect(format!("{}/{BUCKET}/copy", other.endpoint))]);
    let error = read(&storage(&fake), "copy").await.unwrap_err();
    assert_eq!(error, Error::Other("http_302".to_owned()));
    assert!(other.bucket().asked.is_empty());
}

#[tokio::test]
async fn an_answer_that_is_not_a_list_is_never_an_empty_list() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    for answer in [
        "",
        "<html><body>Welcome</body></html>",
        "<ListBucketResult/>",
        "<ListBucketResult><IsTruncated>true</IsTruncated></ListBucketResult>",
        "<ListBucketResult><IsTruncated>false</IsTruncated>",
        &"<ListBucketResult>".repeat(100_000),
        &" ".repeat((8 << 20) + 1),
    ] {
        fake.reply([Reply::Say(answer.to_owned())]);
        let mut list = storage.list("").unwrap();
        assert!(list.next().await.is_err(), "{}", answer.len());
        fake.reply([Reply::Say(answer.to_owned())]);
        let folders = folders(&storage, "").await;
        assert!(folders.is_err(), "{}", answer.len());
    }
    fake.reply([Reply::Say(
        "<ListBucketResult><Contents><Key>a/b</Key></Contents><IsTruncated>false</IsTruncated></ListBucketResult>".to_owned(),
    )]);
    let ungrouped = folders(&impatient(&fake, 1), "").await;
    let unreadable = Err(Error::Other("unreadable_answer".to_owned()));
    assert_eq!(ungrouped, unreadable);
}

#[tokio::test]
async fn a_list_that_comes_back_to_a_page_is_an_error() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    for tokens in [&["a", "a"][..], &["a", "b", "a"]] {
        let pages = || {
            tokens.iter().map(|token| {
                Reply::Say(format!(
                    "<ListBucketResult><IsTruncated>true</IsTruncated><NextContinuationToken>{token}</NextContinuationToken></ListBucketResult>"
                ))
            })
        };
        fake.reply(pages());
        let mut list = storage.list("").unwrap();
        for _ in 1..tokens.len() {
            assert!(list.next().await.unwrap().is_some());
        }
        let endless = Err(Error::Other("endless_list".to_owned()));
        assert_eq!(list.next().await, endless, "{tokens:?}");
        fake.reply(pages());
        let endless = Err(Error::Other("endless_list".to_owned()));
        assert_eq!(folders(&storage, "").await, endless, "{tokens:?}");
        assert_eq!(fake.bucket().asked.len(), tokens.len());
    }
}

#[tokio::test]
async fn a_page_of_too_many_rows_does_not_hold_the_thread() {
    let fake = FakeS3::start().await;
    let rows = "<Contents><Key>a</Key></Contents>".repeat(30_000);
    fake.reply([Reply::Say(format!(
        "<ListBucketResult>{rows}<IsTruncated>false</IsTruncated></ListBucketResult>"
    ))]);
    let mut list = storage(&fake).list("").unwrap();
    let asked = Instant::now();
    let page = list.next().await.unwrap().unwrap();
    assert_eq!(page.skipped, 30_000);
    assert!(asked.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn the_storage_says_what_protects_the_copies_and_what_it_will_not_say_is_unknown() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    let locked =
        "<Rule><DefaultRetention><Mode>COMPLIANCE</Mode><Days>30</Days></DefaultRetention></Rule>";
    let lock = Some(Lock::new(LockMode::Compliance, 30));
    let old = |prefix: &str, days: u32| {
        format!(
            "<Rule><Filter><Prefix>{prefix}</Prefix></Filter><Status>Enabled</Status><NoncurrentVersionExpiration><NoncurrentDays>{days}</NoncurrentDays></NoncurrentVersionExpiration></Rule>"
        )
    };
    let own = old(&format!("{PREFIX}/"), 7);
    let foreign = old("panel two/", 1);
    let (yes, no, week) = (Some(true), Some(false), Some(Kept::Days(7)));
    let forever = Some(Kept::Forever);
    for (versions, rule, rules, denied, expected) in [
        (false, None, None, "", (no, None, no, None, yes)),
        (false, None, Some(&own), "", (no, None, no, None, yes)),
        (true, Some(""), None, "", (yes, forever, yes, None, yes)),
        (
            true,
            Some(locked),
            Some(&own),
            "",
            (yes, week, yes, lock, yes),
        ),
        (
            true,
            None,
            Some(&foreign),
            "",
            (yes, forever, no, None, yes),
        ),
        (true, None, None, "DELETE", (yes, forever, no, None, no)),
        (
            true,
            Some(locked),
            None,
            "versioning",
            (None, None, yes, lock, yes),
        ),
        (
            true,
            Some(locked),
            None,
            "lifecycle",
            (yes, None, yes, lock, yes),
        ),
        (
            true,
            Some(locked),
            None,
            "object-lock",
            (yes, forever, None, None, yes),
        ),
    ] {
        {
            let mut bucket = fake.bucket();
            (bucket.versions, bucket.lock) = (versions, rule);
            (bucket.rules, bucket.denied) = (rules.cloned(), vec![denied]);
        }
        let found = storage.features().await.unwrap();
        let found = (
            found.versions,
            found.old_versions,
            found.object_lock,
            found.lock,
            found.can_delete,
        );
        assert_eq!(found, expected, "{denied}");
    }
}

#[tokio::test]
async fn a_bucket_that_may_leave_the_prefix_out_is_not_known_to_keep_versions() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    let kept = (Some(true), Some(Kept::Forever));
    for (beside, expected) in [
        ("<MfaDelete>Disabled</MfaDelete>", kept),
        (
            "<ExcludedPrefixes><Prefix>panel/</Prefix></ExcludedPrefixes>",
            (None, None),
        ),
        ("<ExcludeFolders>true</ExcludeFolders>", (None, None)),
    ] {
        fake.reply([Reply::Say(format!(
            "<VersioningConfiguration><Status>Enabled</Status>{beside}</VersioningConfiguration>"
        ))]);
        let found = storage.features().await.unwrap();
        assert_eq!((found.versions, found.old_versions), expected, "{beside}");
    }
}

#[tokio::test]
async fn a_default_term_in_a_bucket_whose_lock_is_not_on_is_not_a_lock() {
    let fake = FakeS3::start().await;
    fake.reply([
        Reply::Say("<VersioningConfiguration/>".to_owned()),
        Reply::Say(
            "<ObjectLockConfiguration><Rule><DefaultRetention><Mode>COMPLIANCE</Mode><Days>30</Days></DefaultRetention></Rule></ObjectLockConfiguration>".to_owned(),
        ),
    ]);
    let found = storage(&fake).features().await.unwrap();
    assert_eq!((found.object_lock, found.lock), (Some(false), None));
}

#[tokio::test]
async fn old_versions_are_kept_forever_only_when_the_storage_says_it_has_no_rules() {
    let fake = FakeS3::start().await;
    let mut limits = limits();
    limits.attempts = 1;
    let storage = Storage::open(target(&fake.endpoint, PREFIX), limits).unwrap();
    let say = |text: &str| Reply::Say(text.to_owned());
    for (answer, expected) in [
        (
            Reply::Refuse(404, "NoSuchLifecycleConfiguration"),
            Ok(Some(Kept::Forever)),
        ),
        (say("<LifecycleConfiguration/>"), Ok(Some(Kept::Forever))),
        (Reply::Refuse(404, "NoSuchKey"), Ok(None)),
        (Reply::Refuse(404, ""), Ok(None)),
        (Reply::Refuse(501, "NotImplemented"), Ok(None)),
        (Reply::Refuse(405, "MethodNotAllowed"), Ok(None)),
        (say(""), Ok(None)),
        (say("<html><br></html>"), Ok(None)),
        (say("<ListBucketResult/>"), Ok(None)),
        (
            say("<Error><Code>NoSuchLifecycleConfiguration</Code></Error>"),
            Ok(None),
        ),
        (Reply::Refuse(400, "InvalidArgument"), Ok(None)),
        (Reply::Refuse(403, "SignatureDoesNotMatch"), Ok(None)),
        (Reply::Refuse(403, ""), Ok(None)),
        (Reply::Refuse(400, "NoSuchLifecycleConfiguration"), Ok(None)),
        (
            Reply::Refuse(503, "SlowDown"),
            Err(Error::Other("SlowDown".to_owned())),
        ),
        (Reply::CutRequest, Err(Error::Unreachable)),
    ] {
        let enabled = "<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>";
        fake.reply([say(enabled), answer]);
        let found = storage.features().await;
        assert_eq!(found.map(|found| found.old_versions), expected);
    }
}

#[tokio::test]
async fn an_answer_to_another_question_leaves_the_protection_unknown() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    let say = |text: &str| Reply::Say(text.to_owned());
    for answer in [
        "<Error><Code>AccessDenied</Code></Error>",
        "<ListBucketResult/>",
        "<html><body>Welcome</body></html>",
    ] {
        fake.reply([say(answer), say(answer), say(answer)]);
        let found = storage.features().await;
        assert_eq!(found, Ok(Features::default()), "{answer}");
    }
    for deletion in [say(""), Reply::Refuse(404, "NoSuchKey")] {
        fake.reply([
            say("<VersioningConfiguration/>"),
            say("<ObjectLockConfiguration/>"),
            deletion,
        ]);
        let found = storage.features().await.unwrap();
        let found = (found.versions, found.object_lock, found.can_delete);
        assert_eq!(found, (Some(false), Some(false), None));
    }
}

#[tokio::test]
async fn a_name_or_a_length_that_is_not_right_never_reaches_the_storage() {
    let fake = FakeS3::start().await;
    let storage = storage(&fake);
    assert_eq!(
        put(&storage, "../x", b"x").await,
        Err(Error::Invalid("name"))
    );
    assert_eq!(read(&storage, "a//b").await, Err(Error::Invalid("name")));
    assert_eq!(storage.head("a b").await, Err(Error::Invalid("name")));
    assert_eq!(storage.delete("").await, Err(Error::Invalid("name")));
    assert_eq!(storage.list("../").err(), Some(Error::Invalid("prefix")));
    assert_eq!(storage.folders("a").err(), Some(Error::Invalid("prefix")));
    for len in [0, 2] {
        let sent = storage.put("copy", file(b"x"), len).await;
        assert_eq!(sent, Err(Error::Invalid("length")));
    }
    let huge = tempfile::tempfile().unwrap();
    huge.set_len(PUT_MAX + 1).unwrap();
    let sent = storage.put("copy", huge.into(), PUT_MAX + 1).await;
    assert_eq!(sent, Err(Error::Invalid("length")));
    assert!(fake.bucket().asked.is_empty());
}

#[test]
fn a_target_that_would_send_the_key_in_the_clear_or_elsewhere_is_refused() {
    let endpoint =
        |endpoint: &str, limits: Limits| Storage::open(target(endpoint, ""), limits).map(|_| ());
    assert_eq!(
        endpoint("https://s3.example.net", Limits::default()),
        Ok(())
    );
    assert_eq!(endpoint("http://127.0.0.1:9000", limits()), Ok(()));
    for (address, limits) in [
        ("http://127.0.0.1:9000", Limits::default()),
        ("http://s3.example.net", limits()),
        ("http://127.0.0.1.example.net", limits()),
        ("https://user:word@s3.example.net", limits()),
        ("https://user@s3.example.net", limits()),
        ("https://s3.example.net/path", limits()),
        ("https://s3.example.net/?a=b", limits()),
        ("ftp://s3.example.net", limits()),
        ("s3.example.net", limits()),
    ] {
        assert_eq!(
            endpoint(address, limits),
            Err(Error::Invalid("endpoint")),
            "{address}"
        );
    }
    for (what, region, bucket, prefix, key, secret, path_style) in [
        ("bucket", REGION, "x@evil.example/", "", KEY, SECRET, true),
        ("bucket", REGION, "a..b", "", KEY, SECRET, true),
        ("region", "a/b", BUCKET, "", KEY, SECRET, true),
        ("region", "", BUCKET, "", KEY, SECRET, true),
        ("prefix", REGION, BUCKET, "a/../b", KEY, SECRET, true),
        ("prefix", REGION, BUCKET, "a\nb", KEY, SECRET, true),
        ("key", REGION, BUCKET, "", "a,b", SECRET, true),
        ("secret", REGION, BUCKET, "", KEY, "", true),
        ("secret", REGION, BUCKET, "", KEY, "word\n", true),
        ("path_style", REGION, BUCKET, "", KEY, SECRET, false),
    ] {
        let target = Target::S3 {
            endpoint: "https://192.0.2.1".to_owned(),
            region: region.to_owned(),
            bucket: bucket.to_owned(),
            prefix: prefix.to_owned(),
            path_style,
            key: key.to_owned(),
            secret: secret.to_owned(),
        };
        let opened = Storage::open(target, Limits::default());
        assert_eq!(opened.err(), Some(Error::Invalid(what)));
    }
}

#[test]
fn every_call_can_run_in_a_spawned_task() {
    fn is_send(_: impl Send) {}
    let path = "/srv/copies".into();
    let folder = Storage::open(Target::Folder { path }, limits()).unwrap();
    let bucket = Storage::open(target("https://s3.example.net", ""), limits()).unwrap();
    for storage in [folder, bucket] {
        is_send(storage.put("copy", Vec::new().into(), 0));
        is_send(read(&storage, "copy"));
        is_send(storage.head("copy"));
        is_send(storage.delete("copy"));
        is_send(storage.features());
        is_send(storage.list("").unwrap().next());
        is_send(storage.folders("").unwrap().next());
    }
}

#[test]
fn a_target_is_printed_without_its_key_and_its_secret() {
    let printed = format!("{:?}", target("https://s3.example.net", "panel"));
    assert!(printed.contains("https://s3.example.net") && printed.contains("panel"));
    let logged = format!("{:?}", target("https://user:word@s3.example.net", ""));
    for hidden in [KEY, SECRET, "word"] {
        assert!(
            !printed.contains(hidden) && !logged.contains(hidden),
            "{hidden}"
        );
    }
}
