use std::time::Duration;

use bytes::Bytes;

use super::server::{BUCKET, Fake, PREFIX, Reply, SECRET, Seen, refusal, xml};
use crate::fault::{Fault, Invalid};
use crate::listing::{After, Stored};
use crate::sign::hash_of;

fn refused(status: u16, code: Option<&str>) -> Fault {
    Fault::Refused {
        status,
        code: code.map(str::to_owned),
    }
}

async fn put_to(answer: impl Fn() -> Reply + Send + Sync + 'static) -> (Fault, Vec<Seen>) {
    let fake = Fake::start(move |_| answer());
    let fault = fake.client().put("a", Bytes::from("copy")).await;
    (fault.unwrap_err(), fake.seen())
}

#[tokio::test]
async fn every_refusal_has_its_own_name_and_is_not_repeated() {
    let long = "A".repeat(65);
    for (status, code, expected) in [
        (403, "InvalidAccessKeyId", Fault::AccessKey),
        (403, "SignatureDoesNotMatch", Fault::SecretKey),
        (404, "NoSuchBucket", Fault::Bucket),
        (400, "InvalidBucketName", Fault::Bucket),
        (301, "PermanentRedirect", Fault::Region { found: None }),
        (
            400,
            "AuthorizationHeaderMalformed",
            Fault::Region { found: None },
        ),
        (
            400,
            "IllegalLocationConstraintException",
            Fault::Region { found: None },
        ),
        (403, "AccessDenied", Fault::Denied),
        (403, "QuotaExceeded", Fault::NoRoom),
        (507, "Anything", Fault::NoRoom),
        (400, "InvalidStorageClass", Fault::Class),
        (403, "InvalidObjectState", Fault::Class),
        (409, "Odd1", refused(409, Some("Odd1"))),
        (501, "NotImplemented", refused(501, Some("NotImplemented"))),
        (400, "words of it", refused(400, None)),
        (400, long.as_str(), refused(400, None)),
    ] {
        let code = code.to_owned();
        let (fault, seen) = put_to(move || refusal(status, &code)).await;
        assert_eq!(fault, expected);
        assert_eq!(seen.len(), 1, "{expected:?}");
    }
}

#[tokio::test]
async fn a_bare_404_means_a_missing_object_only_where_no_words_can_come() {
    let fake = Fake::start(|_| xml(404, "<html/>"));
    let client = fake.client();
    assert_eq!(client.head("a").await, Ok(None));
    assert_eq!(client.delete("a").await, Err(Fault::NotStorage));
    assert_eq!(client.abort("a", "up").await, Err(Fault::NotStorage));
    assert_eq!(client.get("a").await.unwrap_err(), Fault::NotStorage);
    let put = client.put("a", Bytes::new()).await;
    assert_eq!(put, Err(Fault::NotStorage));
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let place = "http://storage.example.com/elsewhere".to_owned();
    let (fault, seen) =
        put_to(move || Reply::Answer(307, vec![("Location", place.clone())], String::new())).await;
    assert_eq!((fault, seen.len()), (refused(307, None), 1));
}

#[tokio::test]
async fn the_storage_class_is_signed_and_goes_only_with_a_new_object() {
    let fake = Fake::start(|seen| match seen.method.as_str() {
        "POST" => xml(
            200,
            "<InitiateMultipartUploadResult><UploadId>up</UploadId></InitiateMultipartUploadResult>",
        ),
        _ => Reply::Answer(200, vec![("ETag", "\"one\"".to_owned())], String::new()),
    });
    let client = fake.client().with_class(Some("COLD_1")).unwrap();
    client.put("a", Bytes::from("copy")).await.unwrap();
    client.begin("a").await.unwrap();
    let part = client
        .part("a", "up", 1, Bytes::from("copy"))
        .await
        .unwrap();
    let _ = client.complete("a", "up", &[part]).await;
    client.head("a").await.unwrap();
    client.delete("a").await.unwrap();
    let told: Vec<(String, bool)> = fake
        .seen()
        .iter()
        .map(|seen| {
            let is_signed = seen
                .header("authorization")
                .contains("x-amz-date;x-amz-storage-class,");
            (seen.header("x-amz-storage-class").to_owned(), is_signed)
        })
        .collect();
    let with = ("COLD_1".to_owned(), true);
    let without = (String::new(), false);
    assert_eq!(told[..2], [with.clone(), with]);
    assert_eq!(told.len(), 6);
    assert!(told[2..].iter().all(|told| *told == without));
    for class in ["", "cold", "A B", &"A".repeat(33)] {
        let class = fake.client().with_class(Some(class));
        assert_eq!(class.err(), Some(Invalid::Class));
    }
}

#[tokio::test]
async fn a_passing_failure_is_repeated_five_times() {
    for (status, code) in [
        (500, "InternalError"),
        (503, "SlowDown"),
        (400, "RequestTimeout"),
    ] {
        let (fault, seen) = put_to(move || refusal(status, code)).await;
        assert_eq!(fault, refused(status, Some(code)));
        assert_eq!(seen.len(), 6, "{code}");
        assert!(seen.iter().all(|seen| seen.body == b"copy"));
    }
    let fake = Fake::start(|_| Reply::Silence);
    let mut client = fake.client();
    client.limit = Duration::from_millis(300);
    assert_eq!(client.head("a").await, Err(Fault::Slow));
    assert_eq!(fake.seen().len(), 6);
}

#[tokio::test]
async fn an_object_is_asked_for_once_when_nobody_waits_for_repeats() {
    let fake = Fake::start(|_| refusal(503, "SlowDown"));
    let slow = refused(503, Some("SlowDown"));
    assert_eq!(fake.client().get_once("a").await.unwrap_err(), slow);
    assert_eq!(fake.seen().len(), 1);
    assert_eq!(fake.client().get("a").await.unwrap_err(), slow);
    assert_eq!(fake.seen().len(), 7);
}

#[tokio::test]
async fn a_foreign_clock_is_shown_with_the_refusal() {
    let (fault, _) = put_to(|| {
        let date = ("Date", "Sun, 27 Dec 2026 10:00:00 GMT".to_owned());
        let body = "<Error><Code>RequestTimeTooSkewed</Code><ServerTime>2026-12-27T10:00:01Z</ServerTime></Error>";
        Reply::Answer(403, vec![date], body.to_owned())
    })
    .await;
    assert_eq!(
        fault,
        Fault::Clock {
            server: "2026-12-27T10:00:01Z".parse().ok(),
            date: "2026-12-27T10:00:00Z".parse().ok(),
        }
    );
}

#[tokio::test]
async fn a_found_region_is_tried_once_at_the_same_address() {
    let malformed =
        "<Error><Code>AuthorizationHeaderMalformed</Code><Region>eu-test-1</Region></Error>";
    let moved = "<Error><Code>PermanentRedirect</Code><Endpoint>copies.s3.eu-test-1.example.org</Endpoint></Error>";
    let header = ("x-amz-bucket-region", "eu-test-1".to_owned());
    for (status, headers, body) in [
        (400, vec![], malformed),
        (301, vec![], moved),
        (
            403,
            vec![header],
            "<Error><Code>AccessDenied</Code></Error>",
        ),
    ] {
        let fake = Fake::start(move |seen| {
            if seen.header("authorization").contains("/eu-test-1/s3/") {
                xml(200, "")
            } else {
                Reply::Answer(status, headers.clone(), body.to_owned())
            }
        });
        let client = fake.client();
        client.put("a", Bytes::from("copy")).await.unwrap();
        assert_eq!(client.region(), "eu-test-1");
        client.put("b", Bytes::new()).await.unwrap();
        assert_eq!(fake.seen().len(), 3, "{body}");
    }
    let (fault, seen) = put_to(|| {
        xml(
            400,
            "<Error><Code>AuthorizationHeaderMalformed</Code><Region>eu-test-1</Region></Error>",
        )
    })
    .await;
    assert_eq!((fault, seen.len()), (Fault::Region { found: None }, 2));
}

#[tokio::test]
async fn an_object_is_written_signed_and_read_whole() {
    let fake = Fake::start(|seen| match seen.method.as_str() {
        "GET" => xml(200, "copy"),
        "HEAD" if seen.path.ends_with("/none") => xml(404, ""),
        "HEAD" => Reply::Answer(200, vec![("Content-Length", "7".to_owned())], String::new()),
        "DELETE" => refusal(404, "NoSuchKey"),
        _ => xml(200, ""),
    });
    let client = fake.client();
    client.put("a", Bytes::from("copy")).await.unwrap();
    let mut object = client.get("a").await.unwrap();
    assert_eq!(object.size(), 4);
    let mut read = Vec::new();
    while let Some(chunk) = object.chunk().await.unwrap() {
        read.extend_from_slice(&chunk);
    }
    assert_eq!(read, b"copy");
    assert_eq!(client.head("a").await, Ok(Some(7)));
    assert_eq!(client.head("none").await, Ok(None));
    assert_eq!(client.delete("a").await, Ok(()));
    let seen = fake.seen();
    assert_eq!(seen[0].header("x-amz-content-sha256"), hash_of(b"copy"));
    assert_eq!(
        seen[0].header("host"),
        format!("storage.example.com:{}", fake.port)
    );
    let shown = format!("{client:?} {object:?}");
    let pass = seen[0].header("authorization");
    let signature = pass.rsplit('=').next().unwrap();
    assert!(!shown.contains(SECRET) && !shown.contains(signature));

    let broken = Fake::start(|_| {
        Reply::Answer(200, vec![("Content-Length", "9".to_owned())], "copy".into())
    });
    let mut object = broken.client().get("a").await.unwrap();
    object.chunk().await.unwrap();
    assert_eq!(object.chunk().await, Err(Fault::Unreachable));
}

#[tokio::test]
async fn a_list_gives_only_the_keys_under_the_prefix() {
    let page = |keys: &[&str], cut: bool| {
        let entries: String = keys
            .iter()
            .map(|key| {
                format!("<Contents><Key>{key}</Key><Size>5</Size><LastModified>2026-12-27T10:00:00.000Z</LastModified></Contents>")
            })
            .collect();
        format!(
            "<?xml version=\"1.0\"?>\n<ListBucketResult xmlns=\"urn:s3\"><EncodingType>url</EncodingType><IsTruncated>{cut}</IsTruncated>{entries}</ListBucketResult>"
        )
    };
    let body = page(
        &[
            "keel/site/a+b%2Bc",
            "keel/site/x//y",
            "keel/other",
            "%2Fetc%2Fpasswd",
            "keel/site/%2E%2E/z",
            "keel/site/z",
        ],
        true,
    );
    let fake = Fake::start(move |_| xml(200, &body));
    let listed = fake.client().list("", None).await.unwrap();
    let stored = |key: &str| Stored {
        key: key.to_owned(),
        size: 5,
        changed: "2026-12-27T10:00:00Z".parse().ok(),
    };
    assert_eq!(listed.objects, [stored("a b+c"), stored("z")]);
    assert_eq!(listed.skipped, 4);
    assert_eq!(listed.next, Some(After::key("z")));
    let again = fake.client().list("", listed.next.as_ref()).await;
    assert_eq!(again, Err(Fault::NotStorage));
    let query = &fake.seen()[1].query;
    assert_eq!(
        query,
        "encoding-type=url&list-type=2&max-keys=200&prefix=keel%2Fsite%2F&start-after=keel%2Fsite%2Fz"
    );
    assert_eq!(fake.seen()[0].path, format!("/{BUCKET}"));

    let foreign = page(&["elsewhere"], true);
    let foreign = Fake::start(move |_| xml(200, &foreign));
    assert_eq!(
        foreign.client().list("", None).await,
        Err(Fault::NotStorage)
    );
}

#[tokio::test]
async fn a_list_goes_on_by_the_token_of_the_storage() {
    let page = |token: &str, key: &str| {
        format!(
            "<ListBucketResult><IsTruncated>{}</IsTruncated><NextContinuationToken>{token}</NextContinuationToken>{key}</ListBucketResult>",
            !token.is_empty()
        )
    };
    let last = "<Contents><Key>keel/site/a</Key><Size>5</Size></Contents>";
    let fake = Fake::start(move |seen| {
        let is_second = seen.query.contains("continuation-token=one%2F%2B%3D");
        xml(
            200,
            &if is_second {
                page("", last)
            } else {
                page("one/+=", "")
            },
        )
    });
    let client = fake.client();
    let all = client.list_all("", 2).await.unwrap();
    assert_eq!((all.objects.len(), all.next), (1, None));
    assert!(!fake.seen()[1].query.contains("start-after"));
    assert_eq!(client.list_all("", 1).await, Err(Fault::TooMany));

    let long = "t".repeat(4097);
    for (token, asked) in [("same", 2), (long.as_str(), 1)] {
        let body = page(token, "");
        let fake = Fake::start(move |_| xml(200, &body));
        let all = fake.client().list_all("", 9).await;
        assert_eq!((all, fake.seen().len()), (Err(Fault::NotStorage), asked));
    }
}

#[tokio::test]
async fn unfinished_uploads_are_listed_page_by_page() {
    let fake = Fake::start(|seen| {
        let (id, cut) = if seen.query.contains("upload-id-marker=one") {
            ("two", "<IsTruncated>false</IsTruncated>")
        } else {
            (
                "one",
                "<IsTruncated>true</IsTruncated><NextKeyMarker>keel/site/a</NextKeyMarker><NextUploadIdMarker>one</NextUploadIdMarker>",
            )
        };
        xml(
            200,
            &format!(
                "<ListMultipartUploadsResult>{cut}<Upload><Key>{PREFIX}/a</Key><UploadId>{id}</UploadId></Upload><Upload><Key>b</Key><UploadId>x</UploadId></Upload></ListMultipartUploadsResult>"
            ),
        )
    });
    let client = fake.client();
    let first = client.uploads("", None).await.unwrap();
    let second = client.uploads("", first.next.as_ref()).await.unwrap();
    let found = |page: &crate::Uploads| (page.uploads[0].id.clone(), page.uploads.len());
    assert_eq!(found(&first), ("one".to_owned(), 1));
    assert_eq!(found(&second), ("two".to_owned(), 1));
    assert_eq!((second.skipped, second.next), (1, None));
    let all = client.uploads_all("", 2).await.unwrap();
    assert_eq!((all.uploads.len(), all.skipped), (2, 2));
    assert_eq!(client.uploads_all("", 1).await, Err(Fault::TooMany));

    let circle = Fake::start(|seen| {
        let next = if seen.query.contains("upload-id-marker=one") {
            "two"
        } else {
            "one"
        };
        xml(
            200,
            &format!(
                "<ListMultipartUploadsResult><IsTruncated>true</IsTruncated><NextKeyMarker>keel/site/a</NextKeyMarker><NextUploadIdMarker>{next}</NextUploadIdMarker></ListMultipartUploadsResult>"
            ),
        )
    });
    let all = circle.client().uploads_all("", 9).await;
    assert_eq!((all, circle.seen().len()), (Err(Fault::NotStorage), 3));
}

#[tokio::test]
async fn an_answer_that_would_hurt_the_reader_is_refused() {
    let deep = "<a>".repeat(200_000);
    let hidden = "<a b='\"' c=\"/>\">".repeat(50_000);
    let commented = "<a><!-- </a></a> -->".repeat(40_000);
    let wide = " ".repeat(crate::xml::BODY_CAP + 1);
    let entity = "<!DOCTYPE a [<!ENTITY b 'c'>]><ListBucketResult/>".to_owned();
    for body in [deep, hidden, commented, wide, entity, "<html/>".to_owned()] {
        let fake = Fake::start(move |_| xml(200, &body));
        assert_eq!(fake.client().list("", None).await, Err(Fault::NotStorage));
    }
}
