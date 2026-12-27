use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::server::{BUCKET, Fake, PREFIX, client_at, client_by, xml};
use crate::address::LookUp;
use crate::fault::{Fault, Invalid};
use crate::keys::Keys;
use crate::place::{Place, Style};

fn place(endpoint: &str, bucket: &str, prefix: &str) -> Result<Place, Invalid> {
    Place::new(endpoint, bucket, prefix, None, Style::Path)
}

#[test]
fn a_place_is_judged_before_anything_is_sent() {
    let endpoint = "https://storage.example.com";
    let long = "b".repeat(64);
    for bucket in ["abc", "my.copies-1", &long[1..]] {
        assert!(place(endpoint, bucket, "").is_ok(), "{bucket}");
    }
    for bucket in ["ab", "Copies", "a..b", "-abc", "192.168.5.4", "a/b", &long] {
        assert_eq!(
            place(endpoint, bucket, ""),
            Err(Invalid::Bucket),
            "{bucket}"
        );
    }
    assert!(place(endpoint, BUCKET, "keel/site é").is_ok());
    for prefix in ["/keel", "keel/", "a//b", "a/../b", "a/./b", "a\nb"] {
        assert_eq!(
            place(endpoint, BUCKET, prefix),
            Err(Invalid::Prefix),
            "{prefix:?}"
        );
    }
    for endpoint in [
        "storage.example.com",
        "ftp://storage.example.com",
        "https://ci@storage.example.com",
        "https://:pw@storage.example.com",
        "https://storage.example.com/?a=b",
        "https://storage.example.com/#a",
        "https://storage.example.com/a%20b",
    ] {
        assert_eq!(
            place(endpoint, BUCKET, ""),
            Err(Invalid::Endpoint),
            "{endpoint}"
        );
    }
    let hosted = Place::new("https://10.0.0.7", BUCKET, "", None, Style::Host);
    assert_eq!(hosted, Err(Invalid::Style));
    let region = Place::new(endpoint, BUCKET, "", Some("a/b"), Style::Path);
    assert_eq!(region, Err(Invalid::Region));
    assert_eq!(Keys::new("a/b", "s").err(), Some(Invalid::Access));
    assert_eq!(Keys::new("a", "s\n").err(), Some(Invalid::Secret));
}

#[tokio::test]
async fn an_address_of_a_cloud_or_of_a_link_is_never_connected_to() {
    for closed in [
        "169.254.169.254",
        "100.100.100.200",
        "fd00:ec2::254",
        "fe80::1",
        "0.0.0.0",
        "224.0.0.1",
        "255.255.255.255",
        "64:ff9b::a9fe:a9fe",
    ] {
        let place = closed.parse().unwrap();
        let named = client_at("https://storage.example.com", None, vec![place]);
        assert_eq!(named.head("a").await, Err(Fault::Forbidden), "{closed}");
        let literal = match place {
            IpAddr::V4(v4) => format!("https://{v4}"),
            IpAddr::V6(v6) => format!("https://[{v6}]"),
        };
        let literal = client_at(&literal, None, Vec::new());
        assert_eq!(literal.head("a").await, Err(Fault::Forbidden), "{closed}");
    }
    let trap = vec!["10.0.0.7".parse().unwrap(), "169.254.1.1".parse().unwrap()];
    let trap = client_at("https://storage.example.com", None, trap);
    assert_eq!(trap.head("a").await, Err(Fault::Forbidden));
    let nowhere = client_at("https://storage.example.com", None, Vec::new());
    assert_eq!(nowhere.head("a").await, Err(Fault::Unknown));
}

#[tokio::test]
async fn a_name_that_turns_to_a_closed_address_is_not_followed() {
    let fake = Fake::start(|_| xml(200, ""));
    let asked = AtomicBool::new(false);
    let look_up: LookUp = Arc::new(move |_| {
        let place: IpAddr = if asked.swap(true, Ordering::SeqCst) {
            [169, 254, 169, 254].into()
        } else {
            [127, 0, 0, 1].into()
        };
        Box::pin(async move { Ok(vec![place]) })
    });
    let endpoint = format!("http://storage.example.com:{}", fake.port);
    let client = client_by(&endpoint, None, look_up);
    assert_eq!(client.head("a").await, Ok(Some(0)));
    assert_eq!(client.head("a").await, Err(Fault::Forbidden));
    assert_eq!(fake.seen().len(), 1);
}

#[tokio::test]
async fn http_stays_inside_the_own_network() {
    let fake = Fake::start(|_| xml(200, ""));
    let endpoint = format!("http://storage.example.com:{}", fake.port);
    let own = "127.0.0.1".parse().unwrap();
    assert_eq!(fake.client().head("a").await, Ok(Some(0)));
    let split = client_at(&endpoint, None, vec![own, "198.51.100.7".parse().unwrap()]);
    assert_eq!(split.head("a").await, Err(Fault::Plain));
    let literal = client_at("http://198.51.100.7", None, Vec::new());
    assert_eq!(literal.head("a").await, Err(Fault::Plain));
    assert_eq!(fake.seen().len(), 1);
}

#[tokio::test]
async fn a_key_stays_under_the_prefix_and_is_encoded_once() {
    let fake = Fake::start(|_| xml(200, ""));
    let client = fake.client();
    for key in ["", "/a", "a/", "../a", "a/../../b", "a\u{7f}"] {
        assert_eq!(client.head(key).await, Err(Fault::Name), "{key:?}");
    }
    assert!(fake.seen().is_empty());
    client.delete("2026/a b+c%2e%.tar").await.unwrap();
    let seen = fake.seen();
    assert_eq!(
        seen[0].path,
        format!("/{BUCKET}/{PREFIX}/2026/a%20b%2Bc%252e%25.tar")
    );
}
