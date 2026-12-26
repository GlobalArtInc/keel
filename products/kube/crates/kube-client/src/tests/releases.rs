use std::io::{self, Read};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};

use super::server::{Cluster, Reply, name, shop};
use crate::error::Error;
use crate::releases::ReleaseChart;

fn gzip(mut body: impl Read) -> Vec<u8> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    io::copy(&mut body, &mut packed).unwrap();
    packed.finish().unwrap()
}

fn packed(body: &str) -> String {
    STANDARD.encode(gzip(body.as_bytes()))
}

fn release(metadata: &Value) -> String {
    json!({
        "name": "traefik",
        "info": { "notes": "hunter2" },
        "chart": {
            "metadata": metadata,
            "templates": [{ "name": "a", "data": "aHVudGVyMg==" }],
            "values": { "password": "hunter2" },
        },
        "config": { "password": "hunter2", "deep": [[{ "chart": null }]] },
        "manifest": "hunter2",
    })
    .to_string()
}

#[tokio::test]
async fn the_chart_of_a_release_is_read_out_of_its_secret() {
    let body = release(&json!({
        "name": "traefik", "version": "37.1.0", "appVersion": "v3.5.0", "description": "hunter2",
    }));
    let data = STANDARD.encode(packed(&body));
    let cluster = Cluster::start(move |seen| {
        let kind = if seen.target.ends_with("/traefik") {
            "helm.sh/release.v1"
        } else {
            "Opaque"
        };
        let metadata = json!({ "name": "traefik", "labels": { "owner": "helm" } });
        let secret = json!({
            "kind": "Secret", "metadata": metadata, "type": kind, "data": { "release": data },
        });
        Reply::Json(200, secret)
    });
    let client = cluster.client();
    assert_eq!(
        client.release_chart(&shop(), &name("traefik")).await,
        Ok(ReleaseChart {
            name: "traefik".to_owned(),
            version: "37.1.0".to_owned(),
            app_version: Some("v3.5.0".to_owned()),
        })
    );
    assert!(matches!(
        client.release_chart(&shop(), &name("other")).await,
        Err(Error::NotFound { .. })
    ));
}

#[test]
fn the_words_of_a_chart_are_cleaned_and_clipped() {
    let body = release(&json!({
        "name": " tra\u{202e}ef\u{0}ik ", "version": "1".repeat(300), "appVersion": "\u{200b}",
    }));
    let chart = ReleaseChart::unpack(packed(&body).as_bytes()).unwrap();
    assert_eq!(chart.name, "traef ik");
    assert_eq!(chart.version, "1".repeat(253));
    assert_eq!(chart.app_version, None);
}

#[test]
fn a_release_that_unpacks_beyond_the_limit_is_refused_before_its_end() {
    let body = release(&json!({ "name": "traefik", "version": "37.1.0" }));
    let size = body.len() as u64;
    let whole = packed(&body);
    assert!(ReleaseChart::unpack_within(whole.as_bytes(), size).is_ok());
    assert_eq!(
        ReleaseChart::unpack_within(whole.as_bytes(), size - 1),
        Err(Error::TooLarge)
    );

    let head: &[u8] = br#"{"chart":{"metadata":{"name":"traefik","version":"1"}},"manifest":""#;
    let mut bomb = gzip(head.chain(io::repeat(b'a').take(33 << 20)));
    bomb.truncate(bomb.len() - 8);
    let bomb = STANDARD.encode(bomb);
    assert!(bomb.len() < 1 << 20);
    assert_eq!(ReleaseChart::unpack(bomb.as_bytes()), Err(Error::TooLarge));

    let long = "A".repeat((1 << 20) + 4);
    assert_eq!(ReleaseChart::unpack(long.as_bytes()), Err(Error::TooLarge));
}

#[test]
fn garbage_in_the_place_of_a_release_is_refused_without_repeating_it() {
    let whole = packed(&release(&json!({ "name": "traefik", "version": "1" })));
    for garbage in [
        String::new(),
        "hunter2!".to_owned(),
        STANDARD.encode("hunter2"),
        whole[..whole.len() / 2].to_owned(),
        packed("hunter2"),
        packed(r#"{"chart":"hunter2"}"#),
        packed(r#"{"chart":{"metadata":{"name":["hunter2"]}}}"#),
        packed(r#"{"chart":{"metadata":{"version":"1"}},"manifest":"hunter2"}"#),
        packed(r#"{"manifest":"hunter2"}"#),
        packed(&(release(&json!({ "name": "traefik" })) + "hunter2")),
    ] {
        let error = ReleaseChart::unpack(garbage.as_bytes()).unwrap_err();
        assert!(matches!(error, Error::Broken { .. }), "{garbage}");
        assert!(
            !format!("{error:?} {error}").contains("hunter2"),
            "{garbage}"
        );
    }
}
