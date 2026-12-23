use keel::prelude::*;
use keel_testkit::{Who, tokio};

use crate::support::{boot, data};

const READER: &str = "import.reader";
const ADD: &str = "import.source.add";
const COMMAND: &str = "ssh root@old 'python3 - --parts users,dns' < read-mgr5.py > old.tar";

fn file() -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("reader/read-mgr5.py");
    std::fs::read(path).expect("the reader file is read")
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> &'a str {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
        .unwrap_or_else(|| panic!("no header {name}: {headers:?}"))
}

#[tokio::test]
async fn the_reader_download_is_the_file_of_the_tree_and_is_served_by_get() {
    let harness = boot().await;
    let mut reply = harness
        .call_as_principal(harness.principal(Who::Admin), READER, json!({}))
        .await;
    assert_eq!(
        *data(&reply),
        json!({ "filename": "read-mgr5.py", "contentType": "text/x-python; charset=utf-8" })
    );
    let body = reply.download.take().expect("a body");
    assert_eq!(body.collect().await.expect("the body"), file());

    let http = harness.http().await;
    let answer = http.get(Who::Admin, "/api/v1/x/import/reader").await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.body.as_bytes(), file().as_slice());
    assert_eq!(
        header(&answer.headers, "content-type"),
        "text/x-python; charset=utf-8"
    );
    assert!(header(&answer.headers, "content-disposition").contains("read-mgr5.py"));
    harness.finish().await;
}

#[tokio::test]
async fn the_add_wizard_shows_the_command_and_offers_the_reader_on_its_file_page() {
    let harness = boot().await;
    let http = harness.http().await;
    let answer = http
        .get(Who::Admin, &format!("/api/v1/functions/{ADD}"))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let descriptor: Value = serde_json::from_str(&answer.body).expect("a descriptor");
    let pages = descriptor["ui"]["pages"].as_array().expect("pages");
    assert_eq!(
        pages[0]["note"],
        json!({
            "text": "import.source.add.note.file",
            "command": COMMAND,
            "download": READER,
            "download_label": "import.source.add.note.file_download"
        })
    );
    assert_eq!(pages[0]["id"], json!("file"));
    assert!(pages[1].get("note").is_none(), "{}", pages[1]);
    harness.finish().await;
}
