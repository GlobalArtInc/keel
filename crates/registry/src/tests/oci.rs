use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::server::{AUTH, Fake, INSIDE, NAME, Reply, Seen, TRAP, challenge, json};
use crate::client::{Client, digest_of};
use crate::fault::{FileFault, Invalid};
use crate::login::Login;
use crate::oci::{OCI_LIMIT, TAG_LIMIT};
use crate::reference::Repository;

const PASSWORD: &str = "hunter2";
const BEARER: &str = "Bearer the-token";
const KIND: &str = "application/vnd.cncf.helm.config.v1+json";
const FACTS: &str = "{\"name\":\"shop\"}";
const LIST: &str = "/v2/charts/shop/tags/list";
const MANIFEST: &str = "/v2/charts/shop/manifests/1.0.0_a";
const HASTY: Duration = Duration::from_secs(2);

fn login() -> Login {
    Login::new("ci", PASSWORD).unwrap()
}

fn basic() -> String {
    format!("Basic {}", STANDARD.encode(format!("ci:{PASSWORD}")))
}

fn shop(fake: &Fake) -> Repository {
    Repository::parse(&format!("{}/charts/shop", fake.host())).unwrap()
}

fn manifest(kind: &str, digest: &str) -> Reply {
    let config = format!("{{\"mediaType\":\"{kind}\",\"digest\":\"{digest}\",\"size\":15}}");
    json(200, &format!("{{\"config\":{config},\"layers\":[]}}"))
}

fn moved(place: String) -> Reply {
    Reply::Answer(307, vec![("Location", place)], Vec::new())
}

fn listed(tags: &str, link: Option<String>) -> Reply {
    let body = format!("{{\"name\":\"charts/shop\",\"tags\":{tags}}}");
    let links = link.map(|link| ("Link", link)).into_iter().collect();
    Reply::Answer(200, links, body.into_bytes())
}

async fn tags(client: &Client, fake: &Fake) -> Result<Vec<String>, FileFault> {
    client.tags(&shop(fake), Some(&login()), OCI_LIMIT).await
}

async fn config(client: &Client, fake: &Fake) -> Result<Option<Vec<u8>>, FileFault> {
    client
        .config(&shop(fake), "1.0.0_a", KIND, Some(&login()), OCI_LIMIT)
        .await
}

fn passes(seen: &[Seen]) -> Vec<Option<&str>> {
    seen.iter().map(Seen::pass).collect()
}

#[tokio::test]
async fn every_page_of_tags_is_asked_of_the_registry_itself_with_one_token() {
    let fake = Fake::start(|seen| {
        let port = seen.header("host").unwrap().rsplit(':').next().unwrap();
        if seen.target.starts_with("/token") {
            return json(200, "{\"token\":\"the-token\"}");
        }
        if seen.pass() != Some(BEARER) {
            return challenge(format!("Bearer realm=\"https://{NAME}:{port}/token\""));
        }
        match seen.target.strip_prefix(LIST) {
            Some("?n=1000") => listed(
                "[\"1.0.0\",\"bad tag\"]",
                Some(format!(
                    "<https://{INSIDE}/first>; rel=\"first\", <https://{INSIDE}/v2/other?last=a,b&n=2>; rel=\"next\""
                )),
            ),
            Some("?last=a,b&n=2") => {
                listed("[\"1.1.0_b\"]", Some("</v2/x?last=c>; rel=next".to_owned()))
            }
            Some("?last=c") => listed("null", None),
            _ => json(404, "{}"),
        }
    });
    let client = Fake::guarded_client(&[&fake]);
    let found = tags(&client, &fake).await;
    assert_eq!(found, Ok(vec!["1.0.0".to_owned(), "1.1.0_b".to_owned()]));
    let seen = fake.seen();
    let basic = basic();
    assert_eq!(
        passes(&seen),
        [
            None,
            Some(basic.as_str()),
            Some(BEARER),
            Some(BEARER),
            Some(BEARER)
        ]
    );
    assert!(
        seen[1]
            .target
            .contains("scope=repository%3Acharts%2Fshop%3Apull"),
        "{}",
        seen[1].target
    );
}

#[tokio::test]
async fn a_login_leaves_the_registry_neither_for_a_foreign_realm_nor_with_a_blob() {
    let far = Fake::start(|_| Reply::Answer(200, Vec::new(), FACTS.as_bytes().to_vec()));
    let port = far.port;
    let near = Fake::start(move |seen| {
        if seen.target.starts_with(LIST) {
            return challenge(format!("Bearer realm=\"https://{AUTH}:{port}/token\""));
        }
        if seen.pass() != Some(basic().as_str()) {
            return challenge("Basic realm=\"charts\"");
        }
        if seen.target == MANIFEST {
            manifest(KIND, &digest_of(FACTS.as_bytes()))
        } else {
            moved(format!("https://{AUTH}:{port}/kept?signature=a"))
        }
    });
    let client = Fake::guarded_client(&[&near, &far]);
    assert_eq!(tags(&client, &near).await, Err(FileFault::LoginElsewhere));
    assert!(far.seen().is_empty());
    assert_eq!(passes(&near.seen()), [None]);
    assert_eq!(
        config(&client, &near).await,
        Ok(Some(FACTS.as_bytes().to_vec()))
    );
    assert_eq!(passes(&far.seen()), [None]);
}

#[tokio::test]
async fn a_config_is_taken_only_from_a_chart_and_only_as_the_manifest_names_it() {
    let own = digest_of(FACTS.as_bytes());
    let other = digest_of(b"{}");
    for (kind, digest, blob, expected) in [
        (
            KIND,
            own.as_str(),
            None,
            Ok(Some(FACTS.as_bytes().to_vec())),
        ),
        (
            "application/vnd.oci.image.config.v1+json",
            own.as_str(),
            None,
            Ok(None),
        ),
        (KIND, other.as_str(), None, Err(FileFault::NotFile)),
        (KIND, "sha256:../../secret", None, Err(FileFault::NotFile)),
        (KIND, own.as_str(), Some(INSIDE), Err(FileFault::Redirect)),
        (KIND, own.as_str(), Some(TRAP), Err(FileFault::Redirect)),
    ] {
        let named = digest.to_owned();
        let fake = Fake::start(move |seen| match (seen.target.as_str(), blob) {
            (MANIFEST, _) => manifest(kind, &named),
            (_, Some(place)) => moved(format!("https://{place}/blob")),
            _ => Reply::Answer(200, Vec::new(), FACTS.as_bytes().to_vec()),
        });
        let client = Fake::guarded_client(&[&fake]);
        assert_eq!(
            config(&client, &fake).await,
            expected,
            "{kind} {digest} {blob:?}"
        );
    }
}

#[tokio::test]
async fn a_list_without_an_end_and_a_config_over_the_limit_are_refused() {
    let endless = Fake::start(|_| listed("[]", Some("</v2/x?last=a>; rel=\"next\"".to_owned())));
    let many = Fake::start(|_| {
        let tags: Vec<String> = (0..=TAG_LIMIT)
            .map(|tag| format!("\"1.0.{tag}\""))
            .collect();
        listed(&format!("[{}]", tags.join(",")), None)
    });
    let astray = Fake::start(|_| listed("[]", Some("</v2/x>; rel=\"next\"".to_owned())));
    for (fake, expected) in [
        (&endless, FileFault::TooManyTags),
        (&many, FileFault::TooManyTags),
        (&astray, FileFault::NotFile),
    ] {
        let client = Fake::guarded_client(&[fake]);
        assert_eq!(tags(&client, fake).await, Err(expected));
    }
    let large = Fake::start(|_| Reply::Answer(200, Vec::new(), vec![b' '; (1 << 20) + 1]));
    let client = Fake::guarded_client(&[&large]);
    assert_eq!(config(&client, &large).await, Err(FileFault::TooLarge));
}

#[tokio::test]
async fn a_registry_that_refuses_or_keeps_silent_is_told_apart() {
    for (reply, login, expected) in [
        ("missing", None, FileFault::LoginMissing),
        ("missing", Some(login()), FileFault::LoginWrong),
        ("403", Some(login()), FileFault::Denied),
        ("404", None, FileFault::NotFound),
        ("302", None, FileFault::NotFile),
        ("500", None, FileFault::Unreachable),
        ("200", None, FileFault::NotFile),
        ("silent", None, FileFault::Slow),
    ] {
        let fake = Fake::start(move |_| match reply {
            "missing" => challenge("Basic realm=\"charts\""),
            "silent" => Reply::Silence,
            status => json(status.parse().unwrap(), "<html>"),
        });
        let client = Fake::guarded_client(&[&fake]);
        let started = Instant::now();
        let answer = client.tags(&shop(&fake), login.as_ref(), HASTY).await;
        assert_eq!(answer, Err(expected), "{reply}");
        assert!(started.elapsed() < HASTY * 3);
    }
    let idle = Fake::start(|_| Reply::Silence);
    let client = Fake::guarded_client(&[&idle]);
    for place in ["127.0.0.2", "169.254.169.254", "100.100.100.200", TRAP] {
        let closed = Repository::parse(&format!("{place}/charts/shop")).unwrap();
        let answer = client.tags(&closed, None, OCI_LIMIT).await;
        assert_eq!(answer, Err(FileFault::Forbidden), "{place}");
        assert_eq!(
            client.admits(&closed.door()).await,
            Err(FileFault::Forbidden)
        );
    }
    assert!(idle.seen().is_empty());
}

#[test]
fn a_repository_is_a_host_and_a_path_without_a_tag() {
    let hub = Repository::parse("registry-1.docker.io/charts/shop").unwrap();
    assert_eq!(hub.to_string(), "docker.io/charts/shop");
    assert_eq!(hub.door(), "https://registry-1.docker.io:443/v2/");
    for text in [
        "registry.example.com",
        "registry.example.com/",
        "registry.example.com/charts/shop:1.0.0",
        "registry.example.com/charts/../shop",
        "registry.example.com/charts//shop",
        "registry.example.com/charts/shop?a",
        "registry.example.com/Charts",
    ] {
        assert_eq!(Repository::parse(text), Err(Invalid::Reference), "{text}");
    }
    assert_eq!(
        Repository::parse("ci@registry.example.com/shop"),
        Err(Invalid::Host)
    );
}
