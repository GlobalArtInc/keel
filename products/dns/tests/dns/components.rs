use std::fs;
use std::os::unix::fs::PermissionsExt;

use keel::prelude::*;
use keel::sdk::runtime::CallBuilder;
use keel_testkit::{Who, tokio};

use crate::support::{Site, composed, create};

#[tokio::test]
async fn keeldns_declares_dns_and_it_says_the_bind_it_runs_on_and_the_zones_it_holds() {
    let site = Site::new();
    let dpkg = site.path("bin").join("dpkg-query");
    fs::write(
        &dpkg,
        "#!/bin/sh\nprintf 'bind9\\tii \\t1:9.20.11-4+deb13u1\\n'\n",
    )
    .expect("the stub");
    fs::set_permissions(&dpkg, fs::Permissions::from_mode(0o755)).expect("the stub mode");
    let policy = format!(
        "policy:
  packages: {{ allow: [bind9] }}
  products:
    dns: {{ drop_in_prefix: keel-dns- }}
  tools: {{ dpkg_query: {} }}
",
        dpkg.display()
    );
    let harness = composed(&site).agent(&policy).boot().await;
    create(&harness, Who::A1, "example.net").await;
    let components = harness.registry().components();
    let declared: Vec<&str> = components
        .definitions()
        .iter()
        .map(|def| def.id())
        .collect();
    assert_eq!(declared, ["dns"]);
    let call = CallBuilder::new(harness.principal(Who::Admin).clone(), "facts")
        .services(harness.registry().services().clone())
        .read(harness.db().clone())
        .call(());
    let facts = components.definitions()[0]
        .gather(call)
        .await
        .expect("the facts");
    assert_eq!(
        facts,
        Some(
            ComponentFacts::new()
                .package("BIND", "9.20.11".to_owned())
                .holds("dns.component.zones", 1)
        )
    );
    harness.finish().await;
}
