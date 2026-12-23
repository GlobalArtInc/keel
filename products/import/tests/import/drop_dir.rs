use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

use keel::prelude::*;
use keel_testkit::{UploadPart, Who, tokio};

use crate::support::{Source, boot, data, drop_dir, files, put, refusal, rows};

const UPLOAD: &str = "/api/v1/x/import/source.upload";

fn mode(path: &std::path::Path) -> u32 {
    fs::metadata(path)
        .expect("the directory")
        .permissions()
        .mode()
        & 0o7777
}

#[tokio::test]
async fn the_drop_directory_is_created_and_kept_private_to_the_process() {
    let harness = boot().await;
    let dir = drop_dir(&harness);
    assert!(!dir.exists());
    assert!(files(&harness).await.is_empty());
    assert_eq!(mode(&dir), 0o700);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("widened");
    files(&harness).await;
    assert_eq!(mode(&dir), 0o700);
    harness.finish().await;
}

#[tokio::test]
async fn a_name_outside_the_grammar_is_refused_before_anything_is_opened() {
    let harness = boot().await;
    let archive = Source::hosting().archive();
    fs::write(harness.data_dir().join("outside.tar"), &archive).expect("an archive outside");
    for name in ["../outside.tar", ".", "..", "a/b", ".upload-x"] {
        let reply = harness
            .call(Who::Admin, "import.source.check", json!({ "name": name }))
            .await;
        let (key, _, _) = refusal(&reply);
        assert_eq!(key, "import.error.name", "{name}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_link_a_second_link_or_a_directory_is_not_read_as_an_archive() {
    let harness = boot().await;
    let archive = Source::hosting().archive();
    put(&harness, "real.tar", &archive).await;
    let dir = drop_dir(&harness);
    let outside = harness.data_dir().join("outside.tar");
    fs::write(&outside, &archive).expect("an archive outside");
    symlink(&outside, dir.join("link.tar")).expect("a symbolic link");
    fs::create_dir(dir.join("dir.tar")).expect("a directory");
    let check = |name: &'static str| {
        let harness = &harness;
        async move {
            let reply = harness
                .call(Who::Admin, "import.source.check", json!({ "name": name }))
                .await;
            refusal(&reply).0
        }
    };
    assert_eq!(check("link.tar").await, "import.error.not_file");
    assert_eq!(check("dir.tar").await, "import.error.not_file");
    fs::hard_link(dir.join("real.tar"), dir.join("hard.tar")).expect("a hard link");
    assert_eq!(check("real.tar").await, "import.error.links");
    assert_eq!(check("hard.tar").await, "import.error.links");
    assert!(files(&harness).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn an_upload_appears_only_complete_and_never_replaces_a_file() {
    let harness = boot().await;
    let http = harness.http().await;
    let first = Source::hosting().archive();
    let answer = http
        .upload(
            Who::Admin,
            UPLOAD,
            &json!({ "name": "new.tar" }),
            &[UploadPart::new(
                "archive",
                "a.tar",
                "application/x-tar",
                &first,
            )],
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let refused = http
        .upload(
            Who::Admin,
            UPLOAD,
            &json!({ "name": "../up.tar" }),
            &[UploadPart::new(
                "archive",
                "a.tar",
                "application/x-tar",
                &first,
            )],
        )
        .await;
    assert_eq!(refused.status, 422, "{}", refused.body);
    let dir = drop_dir(&harness);
    assert_eq!(fs::read(dir.join("new.tar")).expect("the upload"), first);
    let answer = http
        .upload(
            Who::Admin,
            UPLOAD,
            &json!({ "name": "new.tar" }),
            &[UploadPart::new(
                "archive",
                "b.tar",
                "application/x-tar",
                b"other bytes",
            )],
        )
        .await;
    assert_eq!(answer.status, 422, "{}", answer.body);
    assert!(
        answer.body.contains("import.error.exists"),
        "{}",
        answer.body
    );
    assert_eq!(
        fs::read(dir.join("new.tar")).expect("the first upload"),
        first
    );
    let names: Vec<String> = fs::read_dir(&dir)
        .expect("the directory")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["new.tar"]);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn delete_removes_its_own_file_and_rows_and_nothing_else() {
    let harness = boot().await;
    let archive = Source::hosting().archive();
    put(&harness, "a.tar", &archive).await;
    put(&harness, "other.tar", &archive).await;
    let outside = harness.data_dir().join("outside.tar");
    fs::write(&outside, &archive).expect("an archive outside");
    let (state, detail) = crate::support::add(&harness, json!({ "name": "a.tar" })).await;
    assert_eq!(state.as_str(), "done", "{detail}");
    let source = detail["result"]["source"]
        .as_str()
        .expect("a source")
        .to_owned();
    crate::support::execute(
        &harness,
        &format!(
            "INSERT INTO import_snapshot (id, source_id, file, sha256, size, parts, options, state, created_at) \
             SELECT '01J0000000000000000000000X', source_id, '../outside.tar', sha256, size, parts, options, 'ready', now() \
             FROM import_snapshot WHERE source_id = '{source}';
             INSERT INTO import_source (id, source_key, flavour, label, created_at) \
             VALUES ('01J0000000000000000000000Y', 'fedcba9876543210', 'dns', 'kept', now())"
        ),
    )
    .await;
    let reply = harness
        .call(
            Who::Admin,
            "import.source.delete",
            json!({ "ids": [source] }),
        )
        .await;
    assert_eq!(data(&reply)["deleted"], json!(1));
    let dir = drop_dir(&harness);
    gone(&dir.join("a.tar")).await;
    assert!(dir.join("other.tar").exists());
    assert!(outside.exists());
    let left = rows(
        &harness,
        "SELECT 'source' AS what, id FROM import_source UNION ALL SELECT 'snapshot', id FROM import_snapshot \
         UNION ALL SELECT 'object', id FROM import_object",
    )
    .await;
    assert_eq!(
        left,
        [json!({ "what": "source", "id": "01J0000000000000000000000Y" })]
    );
    harness.finish().await;
}

async fn gone(path: &std::path::Path) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while path.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the file of the source is removed after commit");
}

async fn two_snapshots(harness: &keel_testkit::Harness) -> String {
    let archive = Source::hosting().archive();
    put(harness, "a.tar", &archive).await;
    put(harness, "b.tar", &archive).await;
    crate::support::add(harness, json!({ "name": "a.tar" })).await;
    let (_, detail) = crate::support::add(harness, json!({ "name": "b.tar" })).await;
    detail["result"]["source"]
        .as_str()
        .expect("a source")
        .to_owned()
}

#[tokio::test]
async fn delete_leaves_a_file_whose_content_is_no_longer_the_one_read() {
    let harness = boot().await;
    let source = two_snapshots(&harness).await;
    let dir = drop_dir(&harness);
    let mut changed = fs::read(dir.join("a.tar")).expect("the archive");
    if let Some(last) = changed.last_mut() {
        *last ^= 1;
    }
    fs::write(dir.join("a.tar"), &changed).expect("changed in place");
    let reply = harness
        .call(
            Who::Admin,
            "import.source.delete",
            json!({ "ids": [source] }),
        )
        .await;
    assert_eq!(data(&reply)["deleted"], json!(1));
    gone(&dir.join("b.tar")).await;
    assert_eq!(fs::read(dir.join("a.tar")).expect("kept"), changed);
    harness.finish().await;
}

#[tokio::test]
async fn delete_leaves_a_file_another_source_names() {
    let harness = boot().await;
    let source = two_snapshots(&harness).await;
    crate::support::execute(
        &harness,
        &format!(
            "INSERT INTO import_source (id, source_key, flavour, label, created_at) \
             VALUES ('01J0000000000000000000000Y', 'fedcba9876543210', 'dns', 'other', now()); \
             INSERT INTO import_snapshot (id, source_id, file, sha256, size, parts, options, state, created_at) \
             SELECT '01J0000000000000000000000X', '01J0000000000000000000000Y', file, sha256, size, parts, \
             options, 'ready', now() FROM import_snapshot WHERE source_id = '{source}' AND file = 'a.tar'"
        ),
    )
    .await;
    let reply = harness
        .call(
            Who::Admin,
            "import.source.delete",
            json!({ "ids": [source] }),
        )
        .await;
    assert_eq!(data(&reply)["deleted"], json!(1));
    let dir = drop_dir(&harness);
    gone(&dir.join("b.tar")).await;
    assert!(dir.join("a.tar").exists());
    harness.finish().await;
}
