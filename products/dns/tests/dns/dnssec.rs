use keel::prelude::*;
use keel_testkit::{Who, tokio};

use crate::support::{Site, composed, create, data};

const DNSSEC_GET: &str = "dns.zone.dnssec.get";
const DNSSEC: &str = "dns.dnssec";

#[tokio::test]
async fn dns_zone_dnssec_get_answers_without_a_license_key() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let http = harness.http().await;
    let zone = create(&harness, Who::A1, "open.example").await;

    let served = harness
        .call(Who::A1, DNSSEC_GET, json!({ "id": zone }))
        .await;
    assert_eq!(data(&served), &json!({ "state": "unsigned" }));
    let boot = http.get(Who::A1, "/api/v1/boot").await;
    assert_eq!(boot.status, 200, "{}", boot.body);
    assert!(
        boot.json()["features"]
            .as_array()
            .expect("features")
            .contains(&json!(DNSSEC))
    );
    harness.finish().await;
}
