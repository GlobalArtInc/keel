use keel::prelude::*;
use keel_testkit::{Who, tokio};

use crate::support::{boot, data};

const FUNCTIONS: [&str; 15] = [
    "import.source.upload",
    "import.file.options",
    "import.source.check",
    "import.source.add",
    "import.source.list",
    "import.source.get",
    "import.source.delete",
    "import.plan.refresh",
    "import.object.list",
    "import.object.get",
    "import.object.choose",
    "import.object.rename",
    "import.run.secrets",
    "import.run",
    "import.reader",
];

#[tokio::test]
async fn nobody_below_admin_calls_or_sees_any_import_function() {
    let harness = boot().await;
    let http = harness.http().await;
    for who in [Who::Reseller, Who::A1] {
        for name in FUNCTIONS {
            let reply = harness
                .call(
                    who,
                    name,
                    json!({ "id": "01J00000000000000000000000", "name": "old.tar" }),
                )
                .await;
            assert!(
                matches!(reply.status(), 403 | 404),
                "{who:?} {name}: {} {:?}",
                reply.status(),
                reply.error()
            );
        }
        let listed = http.get(who, "/api/v1/functions").await;
        assert_eq!(listed.status, 200, "{}", listed.body);
        assert!(
            !listed.body.contains("\"import."),
            "{who:?}: {}",
            listed.body
        );
        let booted = http.get(who, "/api/v1/boot").await;
        assert!(!booted.body.contains(keel_import::MENU_PATH), "{who:?}");
    }
    for name in [
        "import.snapshot.open",
        "import.snapshot.fail",
        "import.run.open",
        "import.run.close",
        "import.apply",
        "import.object.fail",
    ] {
        let answer = http
            .post(Who::Admin, &format!("/api/v1/call/{name}"), &json!({}))
            .await;
        assert_eq!(answer.status, 403, "{name}: {}", answer.body);
        assert!(
            answer.body.contains("keel.error.internal_only"),
            "{}",
            answer.body
        );
    }
    let admin = http.get(Who::Admin, "/api/v1/functions").await;
    assert!(admin.body.contains("import.source.list"));
    let reply = harness
        .call(
            Who::Admin,
            "import.source.list",
            json!({ "page": 1, "pageSize": 5 }),
        )
        .await;
    data(&reply);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn the_audit_row_of_an_upload_masks_the_archive() {
    let harness = crate::support::boot_audited().await;
    let http = harness.http().await;
    let archive = crate::support::Source::hosting().archive();
    let answer = http
        .upload(
            Who::Admin,
            "/api/v1/x/import/source.upload",
            &json!({ "name": "new.tar" }),
            &[keel_testkit::UploadPart::new(
                "archive",
                "a.tar",
                "application/x-tar",
                &archive,
            )],
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    harness
        .registry()
        .services()
        .get::<keel_system::audit::api::Flush>()
        .expect("the audit module provides Flush")
        .flush()
        .await
        .expect("the audit rows are written");
    let audited = crate::support::rows(
        &harness,
        "SELECT params_redacted FROM audit_call WHERE function = 'import.source.upload'",
    )
    .await;
    assert_eq!(audited.len(), 1, "{audited:?}");
    let params = &audited[0]["params_redacted"];
    assert_eq!(params["name"], json!("new.tar"));
    assert_eq!(params["archive"], json!("***"));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
