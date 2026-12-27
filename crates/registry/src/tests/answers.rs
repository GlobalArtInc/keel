use std::net::IpAddr;
use std::process::Command;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::server::{AUTH, Fake, NAME, Reply, Seen, challenge, json};
use crate::fault::{Fault, Invalid, Refused};
use crate::login::Login;
use crate::reference::{Host, Reference};

const PASSWORD: &str = "hunter2 \u{43f}\u{430}\u{440}\u{43e}\u{43b}\u{44c}";
const TOKEN: &str = "eyJhbGciOiJSUzI1NiJ9.token.signature";
const BEARER: &str = "Bearer eyJhbGciOiJSUzI1NiJ9.token.signature";
const DIGEST: &str = "sha256:d7651a0bea498cc758e97b83fd83bfd43971169f4a5ef8009ccda1cec48813e7";
const INDEX: &str = "application/vnd.oci.image.index.v1+json";
const EMPTY_DIGEST: &str =
    "sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
const METADATA: &str = "100.100.100.200";
const HASTY: Duration = Duration::from_secs(2);

fn login() -> Login {
    Login::new("ci", PASSWORD).unwrap()
}

fn basic() -> String {
    format!("Basic {}", STANDARD.encode(format!("ci:{PASSWORD}")))
}

fn wrong() -> Fault {
    Fault::LoginRefused(Refused::Wrong)
}

fn behind_basic(seen: &Seen) -> Reply {
    if seen.pass() == Some(basic().as_str()) {
        json(200, "{}")
    } else {
        challenge("Basic realm=\"registry\"")
    }
}

fn port_of(seen: &Seen) -> &str {
    seen.header("host").unwrap().rsplit(':').next().unwrap()
}

fn behind_tokens(seen: &Seen) -> Reply {
    if seen.target.starts_with("/token") {
        return match seen.pass() {
            Some(pass) if pass != basic() => json(401, "{}"),
            _ => json(
                200,
                &format!("{{\"token\":\"\",\"access_token\":\"{TOKEN}\"}}"),
            ),
        };
    }
    if seen.pass() != Some(BEARER) {
        let port = port_of(seen);
        return challenge(format!(
            "Bearer realm=\"https://{NAME}:{port}/token?kept=1\",service=\"the registry\""
        ));
    }
    if seen.target == "/v2/" {
        json(200, "{}")
    } else {
        let told = ("Docker-Content-Digest", DIGEST.to_owned());
        Reply::Answer(200, vec![told], Vec::new())
    }
}

fn reference(fake: &Fake) -> Reference {
    Reference::parse(&format!("{}/team/web:1.29", fake.host())).unwrap()
}

#[tokio::test]
async fn a_login_is_proved_by_the_password_itself() {
    let fake = Fake::start(behind_basic);
    let (client, host) = (fake.client(), fake.host());
    assert_eq!(client.check(&host, None, Some(&login())).await, Ok(()));
    let seen = fake.seen();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|seen| seen.target == "/v2/"));
    assert_eq!(seen[0].pass(), None);

    let other = Login::new("ci", "other").unwrap();
    assert_eq!(client.check(&host, None, Some(&other)).await, Err(wrong()));
    assert_eq!(
        client.check(&host, None, None).await,
        Err(Fault::LoginRefused(Refused::Missing))
    );
}

#[tokio::test]
async fn a_login_is_proved_by_a_token_that_only_the_registry_gets() {
    let fake = Fake::start(behind_tokens);
    let (client, host) = (fake.client(), fake.host());
    assert_eq!(client.check(&host, None, Some(&login())).await, Ok(()));
    let seen = fake.seen();
    let passes: Vec<Option<&str>> = seen.iter().map(Seen::pass).collect();
    assert_eq!(passes, [None, Some(basic().as_str()), Some(BEARER)]);
    assert_eq!(
        seen[1].target,
        "/token?kept=1&service=the+registry&account=ci"
    );
    let other = Login::new("ci", "other").unwrap();
    assert_eq!(client.check(&host, None, Some(&other)).await, Err(wrong()));
    assert_eq!(client.check(&host, None, None).await, Ok(()));
}

#[tokio::test]
async fn a_registry_open_to_everyone_still_judges_the_login() {
    let fake = Fake::start(|seen| match seen.pass() {
        Some(pass) if pass != basic() => json(401, "{}"),
        _ => {
            let version = ("Docker-Distribution-Api-Version", "registry/2.0".to_owned());
            Reply::Answer(200, vec![version], b"{}".to_vec())
        }
    });
    let (client, host) = (fake.client(), fake.host());
    assert_eq!(client.check(&host, None, None).await, Ok(()));
    assert_eq!(client.check(&host, None, Some(&login())).await, Ok(()));
    let other = Login::new("ci", "other").unwrap();
    assert_eq!(client.check(&host, None, Some(&other)).await, Err(wrong()));
}

fn issuer() -> Fake {
    Fake::start(|_| json(200, &format!("{{\"token\":\"{TOKEN}\"}}")))
}

fn sending_to(port: u16) -> Fake {
    Fake::start(move |seen| {
        if seen.pass() == Some(BEARER) {
            json(200, "{}")
        } else {
            challenge(format!("Bearer realm=\"https://{AUTH}:{port}/token\""))
        }
    })
}

#[tokio::test]
async fn neither_a_foreign_realm_nor_a_redirect_gets_the_password() {
    let elsewhere = issuer();
    let port = elsewhere.port;
    let foreign = sending_to(port);
    let client = foreign.client_trusting(&elsewhere);
    let place = elsewhere.host_named(AUTH);
    let portless = Host::parse(AUTH).unwrap();
    for (login_host, login) in [
        (None, Some(&login())),
        (None, None),
        (Some(&portless), Some(&login())),
        (Some(&elsewhere.host()), Some(&login())),
    ] {
        assert_eq!(
            client.check(&foreign.host(), login_host, login).await,
            Err(Fault::LoginRefused(Refused::Elsewhere(place.clone())))
        );
    }
    let moved = Fake::start(move |_| {
        let place = format!("https://{NAME}:{port}/v2/");
        Reply::Answer(307, vec![("Location", place)], Vec::new())
    });
    let client = moved.client_trusting(&elsewhere);
    assert_eq!(
        client.check(&moved.host(), None, Some(&login())).await,
        Err(Fault::NotRegistry)
    );
    assert!(elsewhere.seen().is_empty());
    let seen = [foreign.seen(), moved.seen()].concat();
    assert_eq!(seen.len(), 5);
    assert!(seen.iter().all(|seen| seen.pass().is_none()), "{seen:?}");
}

#[tokio::test]
async fn a_named_login_host_gets_the_password_and_the_registry_only_the_token() {
    let elsewhere = issuer();
    let foreign = sending_to(elsewhere.port);
    let client = foreign.client_trusting(&elsewhere);
    let named = elsewhere.host_named(AUTH);
    assert_eq!(
        client
            .check(&foreign.host(), Some(&named), Some(&login()))
            .await,
        Ok(())
    );
    let (asked, told) = (foreign.seen(), elsewhere.seen());
    let passes: Vec<Option<&str>> = asked.iter().map(Seen::pass).collect();
    assert_eq!(passes, [None, Some(BEARER)]);
    let passes: Vec<Option<&str>> = told.iter().map(Seen::pass).collect();
    assert_eq!(passes, [Some(basic().as_str())]);
}

#[tokio::test]
async fn a_registry_that_gives_no_token_without_a_scope_is_open_without_a_login() {
    for status in [401, 403] {
        let fake = Fake::start(move |seen| {
            if seen.target.starts_with("/token") {
                json(status, "{}")
            } else {
                challenge(format!(
                    "Bearer realm=\"https://{NAME}:{}/token\"",
                    port_of(seen)
                ))
            }
        });
        let (client, host) = (fake.client(), fake.host());
        assert_eq!(client.check(&host, None, None).await, Ok(()));
        assert_eq!(fake.seen().len(), 2);
        assert_eq!(
            client.check(&host, None, Some(&login())).await,
            Err(wrong())
        );
        assert_eq!(
            client.digest(&reference(&fake), None, None).await,
            Err(Fault::LoginRefused(Refused::Missing))
        );
    }
}

#[tokio::test]
async fn a_site_that_is_no_registry_never_sees_the_password() {
    let page = Fake::start(|_| Reply::Answer(200, Vec::new(), b"<html></html>".to_vec()));
    let large = Fake::start(|_| json(200, &" ".repeat((1 << 20) + 1)));
    let endless = Fake::start(|_| {
        let chunk = format!("100001\r\n{}\r\n0\r\n\r\n", " ".repeat((1 << 20) + 1));
        let chunked = ("Transfer-Encoding", "chunked".to_owned());
        Reply::Answer(200, vec![chunked], chunk.into_bytes())
    });
    let absent = Fake::start(|_| json(404, "{}"));
    for fake in [page, large, endless, absent] {
        for login in [Some(&login()), None] {
            assert_eq!(
                fake.client().check(&fake.host(), None, login).await,
                Err(Fault::NotRegistry)
            );
        }
        assert!(fake.seen().iter().all(|seen| seen.pass().is_none()));
    }
    let unnamed = Fake::start(|_| json(200, "{}"));
    let (client, host) = (unnamed.client(), unnamed.host());
    assert_eq!(
        client.check(&host, None, Some(&login())).await,
        Err(Fault::NotRegistry)
    );
    assert_eq!(client.check(&host, None, None).await, Ok(()));
    let seen = unnamed.seen();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|seen| seen.pass().is_none()), "{seen:?}");
}

#[tokio::test]
async fn a_registry_that_is_down_or_slow_is_unreachable_within_the_limit() {
    let down = Fake::start(|_| json(503, "{}"));
    assert_eq!(
        down.client().check(&down.host(), None, None).await,
        Err(Fault::Unreachable)
    );
    let slow = Fake::start(|_| Reply::Silence);
    let started = Instant::now();
    assert_eq!(
        slow.client_within(HASTY)
            .check(&slow.host(), None, None)
            .await,
        Err(Fault::Unreachable)
    );
    assert!(started.elapsed() < HASTY * 3);
}

#[tokio::test]
async fn a_certificate_of_another_name_or_authority_is_not_trusted() {
    let fake = Fake::start(behind_basic);
    let stranger = Fake::start(behind_basic);
    for (client, host) in [
        (fake.client(), fake.host_named("other.example.com")),
        (stranger.client(), fake.host()),
    ] {
        assert_eq!(
            client.check(&host, None, Some(&login())).await,
            Err(Fault::Certificate)
        );
    }
    assert!(fake.seen().is_empty());
}

#[tokio::test]
async fn an_address_of_the_server_itself_is_never_connected_to() {
    let fake = Fake::start(behind_basic);
    for places in [
        vec!["127.0.0.1"],
        vec!["198.51.100.7", "127.0.0.9"],
        vec!["169.254.169.254"],
        vec!["0.0.0.0"],
        vec!["::1"],
        vec!["::"],
        vec!["fe80::1"],
        vec!["::ffff:127.0.0.1"],
        vec!["::ffff:169.254.169.254"],
        vec!["64:ff9b::7f00:1"],
        vec!["::127.0.0.1"],
        vec!["2002:7f00:1::1"],
        vec!["2002:a9fe:a9fe::"],
        vec!["64:ff9b:1::7f00:1"],
        vec!["64:ff9b:1:7f00:0:100::"],
        vec!["64:ff9b:1:a9:fe:a9fe::"],
        vec!["64:ff9b:1::"],
    ] {
        let places: Vec<IpAddr> = places.iter().map(|ip| ip.parse().unwrap()).collect();
        assert_eq!(
            fake.strict_client(places.clone())
                .check(&fake.host(), None, Some(&login()))
                .await,
            Err(Fault::Forbidden),
            "{places:?}"
        );
    }
    let strict = fake.strict_client(Vec::new());
    for name in ["127.0.0.1", "169.254.169.254", "localhost", "a.localhost"] {
        assert_eq!(
            strict.check(&fake.host_named(name), None, None).await,
            Err(Fault::Forbidden),
            "{name}"
        );
    }
    assert!(fake.seen().is_empty());
    for open in [
        "10.0.0.7",
        "192.168.1.5",
        "fd00::7",
        "198.51.100.7",
        "2002:a00:7::1",
        "64:ff9b:1::a00:7",
    ] {
        assert!(!keel_types::net::is_closed(open.parse().unwrap()), "{open}");
    }
}

#[tokio::test]
async fn the_metadata_of_a_cloud_is_asked_for_neither_an_image_nor_a_token() {
    let fake = Fake::start(|_| challenge(format!("Bearer realm=\"https://{METADATA}/token\"")));
    for place in [
        METADATA,
        "168.63.129.16",
        "192.0.0.192",
        "fd00:ec2::254",
        "fd20:ce::254",
        "::ffff:100.100.100.200",
        "64:ff9b::6464:64c8",
        "64:ff9b:1::6464:64c8",
        "2002:6464:64c8::1",
    ] {
        let client = fake.strict_client(vec![place.parse().unwrap()]);
        assert_eq!(
            client.check(&fake.host(), None, Some(&login())).await,
            Err(Fault::Forbidden),
            "{place}"
        );
        assert_eq!(
            client.digest(&reference(&fake), None, None).await,
            Err(Fault::Forbidden),
            "{place}"
        );
    }
    let client = Fake::guarded_client(&[&fake]);
    let metadata = Host::parse(METADATA).unwrap();
    assert_eq!(
        client.check(&metadata, None, Some(&login())).await,
        Err(Fault::Forbidden)
    );
    assert!(fake.seen().is_empty());
    assert_eq!(
        client
            .check(&fake.host(), Some(&metadata), Some(&login()))
            .await,
        Err(Fault::Forbidden)
    );
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].pass(), None);
}

#[tokio::test]
async fn the_digest_of_a_tag_is_asked_for_and_checked() {
    let fake = Fake::start(behind_tokens);
    let digest = fake
        .client()
        .digest(&reference(&fake), None, Some(&login()))
        .await;
    assert_eq!(digest.as_deref(), Ok(DIGEST));
    let seen = fake.seen();
    assert_eq!(seen[2].method, "HEAD");
    assert_eq!(seen[2].target, "/v2/team/web/manifests/1.29");
    assert!(seen[2].header("accept").unwrap().contains(INDEX));
    assert!(
        seen[1]
            .target
            .contains("&scope=repository%3Ateam%2Fweb%3Apull&")
    );

    let silent = Fake::start(|_| {
        let kind = ("Content-Type", INDEX.to_owned());
        Reply::Answer(200, vec![kind], b"{}".to_vec())
    });
    let broken = Fake::start(|_| {
        let told = ("Docker-Content-Digest", "sha256:abc".to_owned());
        Reply::Answer(200, vec![told], Vec::new())
    });
    let page = Fake::start(|_| Reply::Answer(200, Vec::new(), b"<html></html>".to_vec()));
    let absent = Fake::start(|_| json(404, "{}"));
    for (fake, expected) in [
        (silent, Ok(EMPTY_DIGEST.to_owned())),
        (broken, Err(Fault::NotRegistry)),
        (page, Err(Fault::NotRegistry)),
        (absent, Err(Fault::NotFound)),
    ] {
        assert_eq!(
            fake.client().digest(&reference(&fake), None, None).await,
            expected
        );
    }
}

#[test]
fn proxies_of_the_environment_are_ignored() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::answers::a_login_is_proved_by_the_password_itself",
        ])
        .envs(
            ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
                .map(|key| (key, "http://127.0.0.1:1")),
        )
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{said}");
    assert!(said.contains("1 passed"), "{said}");
}

#[test]
fn hosts_and_references_are_read_strictly() {
    for (text, kept) in [
        ("docker.io", "docker.io"),
        ("index.docker.io", "docker.io"),
        ("registry-1.docker.io", "docker.io"),
        ("registry.example.com:5000", "registry.example.com:5000"),
        ("10.0.0.7:5000", "10.0.0.7:5000"),
        ("registry.example.com:443", "registry.example.com"),
        ("registry.example.com:05000", "registry.example.com:5000"),
        ("docker.io:443", "docker.io"),
    ] {
        assert_eq!(Host::parse(text).unwrap().as_str(), kept);
    }
    for text in [
        "",
        "https://a.example.com",
        "a.example.com/v2",
        "ci@a.example.com",
        "a.example.com:",
        "a.example.com:0",
        "a.example.com:+1",
        "a.example.com:70000",
        "A.example.com",
        "2130706433",
        "127.1",
        "0x7f.0.0.1",
        "[::1]:5000",
        "-a.example.com",
    ] {
        assert_eq!(Host::parse(text), Err(Invalid::Host), "{text}");
    }
    let hub = Reference::parse("docker.io/nginx:1.29").unwrap();
    assert_eq!(
        hub.url().unwrap().as_str(),
        "https://registry-1.docker.io/v2/library/nginx/manifests/1.29"
    );
    for text in [
        "docker.io/library/nginx",
        "docker.io/../nginx:1",
        "docker.io/library/nginx:1/../2",
        "docker.io/library/nginx:1?a",
        "docker.io//nginx:1",
    ] {
        assert_eq!(Reference::parse(text), Err(Invalid::Reference), "{text}");
    }
}

#[test]
fn a_login_hides_its_password() {
    let login = login();
    assert_eq!(login.password(), PASSWORD);
    let said = format!("{login:?} {:?}", login.basic());
    assert!(said.contains("ci"), "{said}");
    assert!(!said.contains("hunter2"), "{said}");
    assert!(!said.contains(&basic()), "{said}");
    for (user, password, expected) in [
        ("", "a", Invalid::User),
        ("a:b", "a", Invalid::User),
        ("a\r\nb", "a", Invalid::User),
        ("a", "", Invalid::Password),
        ("a", "b\0", Invalid::Password),
    ] {
        assert_eq!(Login::new(user, password).err(), Some(expected));
    }
}
