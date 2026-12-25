use keel::prelude::*;
use keel_testkit::{Who, tokio};

use crate::support::{Site, composed, create, data};

const DNSSEC_GET: &str = "dns.zone.dnssec.get";

#[tokio::test]
async fn dns_zone_dnssec_get_answers_unsigned_for_a_zone_never_signed() {
    let site = Site::new();
    let harness = composed(&site).boot().await;
    let zone = create(&harness, Who::A1, "open.example").await;

    let served = harness
        .call(Who::A1, DNSSEC_GET, json!({ "id": zone }))
        .await;
    assert_eq!(data(&served), &json!({ "state": "unsigned" }));
    harness.finish().await;
}
