use std::io::Read as _;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::server::{AUTH, Fake, INSIDE, NAME, Reply, SPLIT, Seen, TRAP, challenge, json};
use crate::address;
use crate::client::Client;
use crate::fault::FileFault;
use crate::file::{FILE_CAP, FILE_LIMIT, Fetched, enters_private};
use crate::login::Login;

const PASSWORD: &str = "hunter2";
const TAG: &str = "W/\"5f1c-a\"";
const PACKED: &[u8] = &[0x1f, 0x8b, 8, 0, 1, 2, 3];
const HASTY: Duration = Duration::from_secs(2);

fn login() -> Login {
    Login::new("ci", PASSWORD).unwrap()
}

fn basic() -> String {
    format!("Basic {}", STANDARD.encode(format!("ci:{PASSWORD}")))
}

fn at(fake: &Fake, path: &str) -> String {
    format!("https://{NAME}:{}{path}", fake.port)
}

fn moved(place: impl Into<String>) -> Reply {
    Reply::Answer(302, vec![("Location", place.into())], Vec::new())
}

fn plain(body: &str) -> Reply {
    Reply::Answer(200, Vec::new(), body.as_bytes().to_vec())
}

fn chunked(body: &str) -> Reply {
    let kind = ("Transfer-Encoding", "chunked".to_owned());
    Reply::Answer(200, vec![kind], body.as_bytes().to_vec())
}

async fn asked(client: &Client, url: &str, login: Option<&Login>) -> Result<Vec<u8>, FileFault> {
    asked_within(client, url, login, FILE_CAP).await
}

async fn asked_within(
    client: &Client,
    url: &str,
    login: Option<&Login>,
    cap: u64,
) -> Result<Vec<u8>, FileFault> {
    match client.file(url, None, login, cap, FILE_LIMIT).await? {
        Fetched::NotModified => panic!("nothing was known of the file"),
        Fetched::File { mut body, .. } => {
            let mut read = Vec::new();
            body.read_to_end(&mut read).unwrap();
            Ok(read)
        }
    }
}

#[tokio::test]
async fn a_file_comes_as_it_was_sent_and_only_when_it_has_changed() {
    let fake = Fake::start(|seen| {
        if seen.header("if-none-match") == Some(TAG) {
            return Reply::Answer(304, Vec::new(), Vec::new());
        }
        let headers = vec![
            ("ETag", TAG.to_owned()),
            ("Content-Encoding", "gzip".to_owned()),
        ];
        Reply::Answer(200, headers, PACKED.to_vec())
    });
    let client = Fake::guarded_client(&[&fake]);
    let url = at(&fake, "/index.yaml");
    let first = client.file(&url, None, None, FILE_CAP, FILE_LIMIT).await;
    let (etag, mut body) = match first {
        Ok(Fetched::File { etag, body }) => (etag, body),
        other => panic!("{other:?}"),
    };
    let mut read = Vec::new();
    body.read_to_end(&mut read).unwrap();
    assert_eq!((etag.as_deref(), read.as_slice()), (Some(TAG), PACKED));
    let again = client
        .file(&url, Some(TAG), None, FILE_CAP, FILE_LIMIT)
        .await;
    assert!(matches!(again, Ok(Fetched::NotModified)), "{again:?}");
    let seen = fake.seen();
    assert_eq!(seen[0].header("if-none-match"), None);
    assert!(
        seen.iter()
            .all(|seen| seen.header("accept-encoding") == Some("gzip"))
    );

    let sly = Fake::start(|_| {
        let known = vec![("ETag", "*".to_owned())];
        Reply::Answer(304, known, Vec::new())
    });
    let client = Fake::guarded_client(&[&sly]);
    for etag in [None, Some("*"), Some("\"a\"\r\nb: c")] {
        let answer = client
            .file(&at(&sly, "/"), etag, None, FILE_CAP, FILE_LIMIT)
            .await;
        assert_eq!(answer.err(), Some(FileFault::NotFile), "{etag:?}");
    }
    let seen = sly.seen();
    assert!(
        seen.iter()
            .all(|seen| seen.header("if-none-match").is_none())
    );
}

#[tokio::test]
async fn a_login_stays_with_the_address_it_was_given_for() {
    for name in [NAME, AUTH] {
        let far = Fake::start(|seen| {
            let port = seen.target.rsplit('?').next().unwrap();
            moved(format!("https://{NAME}:{port}/back"))
        });
        let port = far.port;
        let near = Fake::start(move |seen| match seen.target.as_str() {
            "/start" => moved("near"),
            "/near" => {
                let own = seen.header("host").unwrap().rsplit(':').next().unwrap();
                moved(format!("https://{name}:{port}/far?{own}"))
            }
            _ => plain("entries: {}"),
        });
        let client = Fake::guarded_client(&[&near, &far]);
        assert_eq!(
            asked(&client, &at(&near, "/start"), Some(&login())).await,
            Ok(b"entries: {}".to_vec())
        );
        let (near, far) = (near.seen(), far.seen());
        let passes: Vec<Option<&str>> = near.iter().map(Seen::pass).collect();
        let basic = basic();
        assert_eq!(passes, [Some(basic.as_str()), Some(basic.as_str()), None]);
        assert_eq!(far.len(), 1);
        assert_eq!(far[0].pass(), None);
    }
}

#[tokio::test]
async fn a_redirect_leads_only_to_an_address_that_is_as_open_and_as_safe() {
    for place in [
        format!("http://{NAME}/"),
        format!("https://ci:other@{NAME}/"),
        format!("https://{NAME}/#entries"),
        format!("https://{INSIDE}/"),
        format!("https://{SPLIT}/"),
        format!("https://{TRAP}/"),
        "https://10.0.0.7/".to_owned(),
        "https://[fd00::7]/".to_owned(),
        "https://127.0.0.2/".to_owned(),
        "https://0x7f000002/".to_owned(),
        "https://[::1]/".to_owned(),
        "https://[::ffff:127.0.0.2]/".to_owned(),
        "https://localhost/".to_owned(),
        "https://169.254.169.254/".to_owned(),
        "https://100.100.100.200/".to_owned(),
        "https://".to_owned(),
    ] {
        let told = place.clone();
        let fake = Fake::start(move |_| moved(told.clone()));
        let client = Fake::guarded_client(&[&fake]);
        assert_eq!(
            asked(&client, &at(&fake, "/"), Some(&login())).await,
            Err(FileFault::Redirect),
            "{place}"
        );
        assert_eq!(fake.seen().len(), 1, "{place}");
    }
    let places = |given: &[&str]| -> Vec<IpAddr> {
        given.iter().map(|place| place.parse().unwrap()).collect()
    };
    for (from, to, refused) in [
        (vec![], vec!["10.0.0.7"], false),
        (vec!["10.0.0.7"], vec!["192.168.1.5"], false),
        (vec!["10.0.0.7"], vec!["198.51.100.7"], false),
        (vec!["198.51.100.7"], vec!["2001:db8::7"], false),
        (vec!["198.51.100.7"], vec!["100.64.0.7"], true),
        (vec!["198.51.100.7"], vec!["64:ff9b::a00:7"], true),
        (vec!["198.51.100.7"], vec!["2002:a00:7::1"], true),
        (vec!["198.51.100.7", "10.0.0.7"], vec!["10.0.0.7"], true),
    ] {
        let judged = enters_private(&places(&from), &places(&to));
        assert_eq!(judged, refused, "{from:?} {to:?}");
    }
}

#[tokio::test]
async fn three_redirects_are_followed_and_the_fourth_is_not() {
    let fake = Fake::start(|seen| match seen.target.as_str() {
        "/4" => moved("/3"),
        "/3" => moved("/2"),
        "/2" => moved("/1"),
        "/1" => moved("/0"),
        _ => plain("end"),
    });
    let client = Fake::guarded_client(&[&fake]);
    assert_eq!(
        asked(&client, &at(&fake, "/3"), None).await,
        Ok(b"end".to_vec())
    );
    assert_eq!(
        asked(&client, &at(&fake, "/4"), None).await,
        Err(FileFault::Redirects)
    );
    assert_eq!(fake.seen().len(), 8);
}

#[tokio::test]
async fn an_address_is_https_open_and_holds_no_login() {
    let fake = Fake::start(|_| plain("end"));
    let client = Fake::guarded_client(&[&fake]);
    for (url, expected) in [
        ("index.yaml", FileFault::Address),
        ("http://registry.example.com/", FileFault::Address),
        ("https://ci@registry.example.com/", FileFault::Address),
        ("https://:pw@registry.example.com/", FileFault::Address),
        ("https://registry.example.com/#a", FileFault::Address),
        ("https://trap.example.com/", FileFault::Forbidden),
        ("https://localhost/", FileFault::Forbidden),
        ("https://127.0.0.2/", FileFault::Forbidden),
        ("https://[::1]/", FileFault::Forbidden),
        ("https://169.254.169.254/latest/", FileFault::Forbidden),
        ("https://100.100.100.200/latest/", FileFault::Forbidden),
        ("https://[fd00:ec2::254]/latest/", FileFault::Forbidden),
        ("https://[64:ff9b::6464:64c8]/", FileFault::Forbidden),
        ("https://unknown.example.com/", FileFault::Unreachable),
    ] {
        assert_eq!(asked(&client, url, None).await, Err(expected), "{url}");
    }
    assert!(fake.seen().is_empty());
    for open in ["10.0.0.7", "100.64.0.7", "198.51.100.7", "fd00::7"] {
        assert!(!address::is_metadata(open.parse().unwrap()), "{open}");
    }
}

#[tokio::test]
async fn an_address_is_judged_without_being_asked() {
    let fake = Fake::start(|_| plain("index"));
    let client = Fake::guarded_client(&[&fake]);
    assert_eq!(client.admits(&at(&fake, "/index.yaml")).await, Ok(()));
    assert!(fake.seen().is_empty());
    for (url, fault) in [
        ("http://charts.example.com/index.yaml", FileFault::Address),
        (
            "https://ci:key@charts.example.com/index.yaml",
            FileFault::Address,
        ),
        ("https://localhost/index.yaml", FileFault::Forbidden),
        ("https://127.0.0.2/index.yaml", FileFault::Forbidden),
        ("https://169.254.169.254/index.yaml", FileFault::Forbidden),
        ("https://100.100.100.200/index.yaml", FileFault::Forbidden),
    ] {
        assert_eq!(client.admits(url).await, Err(fault), "{url}");
    }
}

#[tokio::test]
async fn a_byte_over_the_limit_is_an_error() {
    let fake = Fake::start(|seen| match seen.target.as_str() {
        "/fits" => plain("0123456789"),
        "/fits-in-chunks" => chunked("4\r\n0123\r\n6\r\n456789\r\n0\r\n\r\n"),
        "/announced" => plain("0123456789a"),
        "/in-chunks" => chunked("4\r\n0123\r\n7\r\n456789a\r\n0\r\n\r\n"),
        "/broken-off" => chunked("4\r\n0123\r\n"),
        "/many-headers" => {
            let headers = (0..101).map(|_| ("X-More", "a".to_owned())).collect();
            Reply::Answer(200, headers, Vec::new())
        }
        _ => Reply::Answer(200, vec![("X-Long", "a".repeat(1 << 20))], Vec::new()),
    });
    let client = Fake::guarded_client(&[&fake]);
    let whole = || Ok(b"0123456789".to_vec());
    for (path, expected) in [
        ("/fits", whole()),
        ("/fits-in-chunks", whole()),
        ("/announced", Err(FileFault::TooLarge)),
        ("/in-chunks", Err(FileFault::TooLarge)),
        ("/broken-off", Err(FileFault::Unreachable)),
        ("/many-headers", Err(FileFault::Unreachable)),
        ("/long-header", Err(FileFault::Unreachable)),
    ] {
        let answer = asked_within(&client, &at(&fake, path), None, 10).await;
        assert_eq!(answer, expected, "{path}");
    }
}

#[tokio::test]
async fn a_file_that_does_not_come_in_time_is_given_up() {
    let fake = Fake::start(|_| Reply::Silence);
    let client = Fake::guarded_client(&[&fake]);
    let started = Instant::now();
    let answer = client
        .file(&at(&fake, "/"), None, None, FILE_CAP, HASTY)
        .await;
    assert_eq!(answer.err(), Some(FileFault::Slow));
    assert!(started.elapsed() < HASTY * 3);
}

#[tokio::test]
async fn a_refusal_says_what_is_wanted() {
    let bearer = "Bearer realm=\"https://auth.example.com/token\"";
    let both = "Bearer realm=\"https://auth.example.com/token\", Basic realm=\"a\"";
    let far = Fake::start(|_| challenge("Basic realm=\"a\""));
    let port = far.port;
    let fake = Fake::start(move |seen| match seen.target.as_str() {
        "/basic" => challenge("Basic realm=\"a\""),
        "/bearer" => challenge(bearer),
        "/both" => challenge(both),
        "/far" => moved(format!("https://{AUTH}:{port}/")),
        status => json(status[1..].parse().unwrap(), "{}"),
    });
    let client = Fake::guarded_client(&[&fake, &far]);
    let login = login();
    for (path, login, expected) in [
        ("/basic", None, FileFault::LoginMissing),
        ("/basic", Some(&login), FileFault::LoginWrong),
        ("/both", Some(&login), FileFault::LoginWrong),
        ("/bearer", None, FileFault::LoginToken),
        ("/bearer", Some(&login), FileFault::LoginToken),
        ("/far", Some(&login), FileFault::LoginElsewhere),
        ("/403", Some(&login), FileFault::Denied),
        ("/404", None, FileFault::NotFound),
        ("/206", None, FileFault::NotFile),
        ("/503", None, FileFault::Unreachable),
    ] {
        let answer = asked(&client, &at(&fake, path), login).await;
        assert_eq!(answer, Err(expected), "{path}");
    }
    assert_eq!(far.seen()[0].pass(), None);
}
