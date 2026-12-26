use std::net::Ipv4Addr;
use std::process::Command;

use chrono::{DateTime, Utc};
use serde_json::json;

use super::server::{
    Ca, Cluster, Reply, TOKEN, client, hasty_to_connect, here, name, patient, shop, token,
};
use crate::address::Server;
use crate::client::Client;
use crate::credential::{Credential, SecretText};
use crate::error::{Error, Outcome};
use crate::model::Kind;
use crate::tls::{Authority, Certificate, CertificateFault, Names};

fn version() -> Reply {
    Reply::Json(200, json!({ "gitVersion": "v1.33.6" }))
}

#[tokio::test]
async fn only_a_certificate_of_the_given_authority_for_the_given_name_is_accepted() {
    let good = Cluster::start(|_| version());
    assert_eq!(good.client().version().await.unwrap().text, "1.33.6");
    let stranger = client(&good.address, &Ca::new(), token(), patient());
    let expired = |params: &mut rcgen::CertificateParams| {
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(2021, 1, 1);
    };
    let early = |params: &mut rcgen::CertificateParams| {
        params.not_before = rcgen::date_time_ymd(2090, 1, 1);
        params.not_after = rcgen::date_time_ymd(2091, 1, 1);
    };
    let bad = |host: &str, change: &dyn Fn(&mut rcgen::CertificateParams)| {
        let ca = Ca::new();
        let pair = ca.issue(host, change);
        Cluster::with(ca, &pair, |_| version())
    };
    let other_name = bad("kubernetes.default.svc", &|_| {});
    let other_address = bad("127.0.0.2", &|_| {});
    let expired = bad("127.0.0.1", &expired);
    let early = bad("127.0.0.1", &early);
    for (client, cluster, fault) in [
        (stranger, None, CertificateFault::UnknownIssuer),
        (
            other_name.client(),
            Some(&other_name),
            CertificateFault::WrongName,
        ),
        (
            other_address.client(),
            Some(&other_address),
            CertificateFault::WrongName,
        ),
        (expired.client(), Some(&expired), CertificateFault::Expired),
        (early.client(), Some(&early), CertificateFault::NotYetValid),
    ] {
        let error = client
            .restart(Kind::Deployment, &shop(), &name("checkout"))
            .await
            .unwrap_err();
        assert_eq!(error, Error::Certificate(fault));
        assert_eq!(error.outcome(), Outcome::NotSent);
        assert!(cluster.is_none_or(|cluster| cluster.seen().is_empty()));
    }
    assert_eq!(good.seen().len(), 1);
}

#[tokio::test]
async fn only_the_verified_addresses_are_connected_to_and_the_name_is_not_looked_up() {
    let named = |host: &str| {
        let ca = Ca::new();
        let pair = ca.issue(host, |_| {});
        let cluster = Cluster::with(ca, &pair, |_| version());
        let (_, port) = cluster.address.rsplit_once(':').unwrap();
        let place = format!("{host}:{port}");
        (cluster, place)
    };
    let (cluster, place) = named("cluster.invalid");
    let address = format!("https://{place}");
    let client = client(&address, &cluster.ca, token(), patient());
    assert_eq!(client.version().await.unwrap().text, "1.33.6");
    assert_eq!(cluster.seen()[0].header("host"), Some(place.as_str()));

    let (cluster, place) = named("localhost");
    let elsewhere = Server::parse(&format!("https://{place}"))
        .unwrap()
        .pinned(vec![Ipv4Addr::new(127, 0, 0, 2).into()])
        .unwrap();
    let authority = Authority::from_pem(&cluster.ca.pem()).unwrap();
    let client = Client::limited(
        elsewhere,
        &authority,
        token(),
        Names::Address,
        hasty_to_connect(),
    )
    .unwrap();
    let refused = client.version().await.unwrap_err();
    assert!(
        matches!(refused, Error::Unreachable { .. } | Error::Timeout { .. }),
        "{refused:?}"
    );
    assert!(cluster.seen().is_empty());
}

#[test]
fn an_address_is_pinned_to_at_least_one_place_and_an_ip_only_to_itself() {
    let (own, other) = (Ipv4Addr::new(10, 0, 0, 7), Ipv4Addr::new(10, 0, 0, 8));
    for (address, places, accepted) in [
        ("https://cluster.example.com", vec![own, other], true),
        ("https://cluster.example.com", vec![], false),
        ("https://10.0.0.7:6443", vec![own], true),
        ("https://10.0.0.7:6443", vec![own, other], false),
        ("https://[::1]:6443", vec![own], false),
    ] {
        let places = places.into_iter().map(Into::into).collect();
        let pinned = Server::parse(address).unwrap().pinned(places);
        assert_eq!(pinned.is_ok(), accepted, "{address}");
    }
}

#[tokio::test]
async fn the_key_reaches_the_cluster_and_nothing_it_points_to() {
    let elsewhere = Cluster::start(|_| version());
    let target = format!("{}/version", elsewhere.address);
    let cluster = Cluster::start(move |seen| match seen.target.as_str() {
        "/version" => version(),
        _ => Reply::Raw(
            format!("HTTP/1.1 307 Moved\r\nLocation: {target}\r\nContent-Length: 0\r\n\r\n")
                .into_bytes(),
        ),
    });
    let client = cluster.client();
    client.version().await.unwrap();
    let seen = cluster.seen();
    assert_eq!(
        seen[0].header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    let error = client
        .restart(Kind::Deployment, &shop(), &name("checkout"))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        Error::Broken {
            status: Some(307),
            ..
        }
    ));
    assert_eq!(error.outcome(), Outcome::Refused);
    assert!(elsewhere.seen().is_empty());
}

#[tokio::test]
async fn the_certificate_of_the_cluster_is_the_one_shown_in_the_connection() {
    let shown = async |common: Option<&str>| {
        let ca = Ca::new();
        let pair = ca.issue("127.0.0.1", |params| {
            let host = "kubernetes.default".try_into().unwrap();
            params.subject_alt_names.push(rcgen::SanType::DnsName(host));
            params.not_after = rcgen::date_time_ymd(2090, 2, 3);
            params.distinguished_name = rcgen::DistinguishedName::new();
            if let Some(common) = common {
                let name = rcgen::DnType::CommonName;
                params.distinguished_name.push(name, common);
            }
        });
        let cluster = Cluster::with(ca, &pair, |_| version());
        cluster.client().certificate().await.unwrap()
    };
    for (common, name) in [
        (Some("kube-apiserver"), "kube-apiserver"),
        (None, "kubernetes.default"),
    ] {
        let expected = Certificate {
            name: name.to_owned(),
            not_after: "2090-02-03T00:00:00Z".parse().unwrap(),
        };
        assert_eq!(shown(common).await, expected);
    }
}

#[tokio::test]
async fn a_server_that_has_to_name_a_kubernetes_api_gets_no_key_until_it_does() {
    let asked = async |host: &str, name: Option<&str>| {
        let ca = Ca::new();
        let pair = ca.issue(host, |params| {
            if let Some(name) = name {
                let name = name.try_into().unwrap();
                params.subject_alt_names.push(rcgen::SanType::DnsName(name));
            }
        });
        let cluster = Cluster::with(ca, &pair, |_| version());
        let authority = Authority::from_pem(&cluster.ca.pem()).unwrap();
        let names = Names::AddressAndKubernetes;
        let client = Client::named(here(&cluster.address), &authority, token(), names).unwrap();
        let answer = client.version().await.map(|version| version.text);
        (answer, cluster.seen().len())
    };
    let own = "127.0.0.1";
    for name in [
        "kubernetes.default.svc",
        "kubernetes.default.svc.cluster.local",
    ] {
        let expected = (Ok("1.33.6".to_owned()), 1);
        assert_eq!(asked(own, Some(name)).await, expected, "{name}");
    }
    let (api, any) = (Some("kubernetes.default.svc"), Some("*.default.svc"));
    for (host, name, fault) in [
        (own, None, CertificateFault::NotKubernetes),
        (own, any, CertificateFault::NotKubernetes),
        ("127.0.0.2", api, CertificateFault::WrongName),
    ] {
        let (answer, seen) = asked(host, name).await;
        let error = answer.expect_err("a refusal");
        assert_eq!(error.cause(), &Error::Certificate(fault), "{host} {name:?}");
        assert_eq!(seen, 0, "{host} {name:?}");
    }
}

#[test]
fn an_authority_says_how_many_certificates_it_holds_and_until_when_the_last_one_lasts() {
    let (ca, early, late) = (Ca::new(), 2030, 2040);
    let until = |year| {
        let pair = ca.issue("kubernetes", |params| {
            params.not_after = rcgen::date_time_ymd(year, 2, 3);
        });
        pair.cert
    };
    let day = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
    let one = Authority::from_pem(&until(early)).unwrap();
    assert!(one.is_single());
    assert_eq!(one.until(), Some(day("2030-02-03T00:00:00Z")));
    let bundle = format!("{}{}", until(late), until(early));
    let several = Authority::from_pem(&bundle).unwrap();
    assert!(!several.is_single());
    assert!(!several.holds_the_same(&one) && !one.holds_the_same(&several));
    let titled = Authority::from_pem(&format!("office\n{}\n", one.pem())).unwrap();
    assert_ne!(one, titled);
    assert!(one.holds_the_same(&titled));
    assert_eq!(several.until(), Some(day("2040-02-03T00:00:00Z")));
}

#[test]
fn an_authority_of_several_certificates_lasts_as_long_as_the_last_of_them() {
    let ca = Ca::new();
    let until = |year: i32| {
        let pair = ca.issue("kubernetes", |params| {
            params.not_after = rcgen::date_time_ymd(year, 2, 3);
        });
        pair.cert
    };
    let authority = Authority::from_pem(&format!("{}{}", until(2091), until(2090))).unwrap();
    let last: chrono::DateTime<chrono::Utc> = "2091-02-03T00:00:00Z".parse().unwrap();
    assert_eq!(authority.until(), Some(last));
}

#[test]
fn proxies_of_the_environment_are_ignored() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::trust::the_key_reaches_the_cluster_and_nothing_it_points_to",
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

#[tokio::test]
async fn a_client_certificate_replaces_the_token() {
    let cluster = Cluster::start(|_| version());
    let pair = cluster.ca.issue("admin", |_| {});
    let other = cluster.ca.issue("admin", |_| {});
    let client = cluster.client_with(Credential::ClientCertificate {
        cert: pair.cert.clone(),
        key: SecretText::new(pair.key.clone()),
    });
    client.version().await.unwrap();
    let seen = cluster.seen();
    assert!(seen[0].certified);
    assert_eq!(seen[0].header("authorization"), None);

    let server = here(&cluster.address);
    let authority = Authority::from_pem(&cluster.ca.pem()).unwrap();
    let both = format!("{}{}", pair.cert, pair.key);
    for (cert, key, fault) in [
        (&both, &pair.key, CertificateFault::ClientCertificate),
        (&pair.cert, &other.key, CertificateFault::ClientKey),
        (&pair.cert, &pair.cert, CertificateFault::ClientKey),
        (&pair.key, &pair.key, CertificateFault::ClientCertificate),
    ] {
        let credential = Credential::ClientCertificate {
            cert: cert.clone(),
            key: SecretText::new(key.clone()),
        };
        let refused = Client::new(server.clone(), &authority, credential).unwrap_err();
        assert_eq!(refused, Error::Certificate(fault));
    }
}

#[test]
fn addresses_authorities_and_tokens_are_checked_before_any_connection() {
    for (address, accepted) in [
        ("https://198.51.100.80:6443", true),
        ("https://[2001:db8::1]:6443/", true),
        ("https://proxy.example.com/k8s/clusters/c-1", true),
        ("http://198.51.100.80:6443", false),
        ("https://admin:hunter2@198.51.100.80:6443", false),
        ("https://198.51.100.80:6443/?token=hunter2", false),
        ("https://198.51.100.80:6443/#hunter2", false),
        ("198.51.100.80:6443", false),
        ("", false),
    ] {
        match Server::parse(address) {
            Ok(_) => assert!(accepted, "{address}"),
            Err(error) => {
                assert!(!accepted, "{address}");
                assert!(!format!("{error:?}").contains("hunter2"));
            }
        }
    }
    let ca = Ca::new();
    let pair = ca.issue("127.0.0.1", |_| {});
    for refused in [
        String::new(),
        "nothing".to_owned(),
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n".to_owned(),
        format!("{}{}", ca.pem(), pair.key),
    ] {
        assert_eq!(
            Authority::from_pem(&refused),
            Err(CertificateFault::Authority)
        );
    }
    let authority = Authority::from_pem(&ca.pem()).unwrap();
    for token in [
        "",
        "two words",
        "line\nbreak",
        "\u{43a}\u{43b}\u{44e}\u{447}",
    ] {
        let refused = Client::new(
            here("https://127.0.0.1:1"),
            &authority,
            Credential::Token(SecretText::new(token)),
        )
        .unwrap_err();
        assert!(matches!(refused, Error::Invalid { .. }), "{token:?}");
        assert!(token.is_empty() || !format!("{refused:?}{refused}").contains(token));
    }
}
