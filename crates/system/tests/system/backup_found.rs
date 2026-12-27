use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use keel_age::{Identity, Opener, Sealer, description_key};
use keel_sdk::prelude::*;
use keel_sdk::serde_json;
use keel_system::backup::api::{
    CopyKind, FoundCopies, PanelCopies, Parcel, UnreadCopy, Unreadable,
};
use keel_system::backup::storage::PASSWORD as REPLACE;
use keel_testkit::{Passphrase, Restore};
use zeroize::Zeroizing;

use crate::backup_archives::{sent, standing};
use crate::backup_copies::{PASSWORD, Stand, hex, limited};
use crate::backup_storages::data;

const STATES: &str = "SELECT state FROM backup_copy";
const ARCHIVE: &str =
    "SELECT json_build_object('digest', digest, 'details', details)::text FROM backup_archive";

async fn looked(stand: &Stand, only: Option<Id>) -> Box<dyn FoundCopies> {
    let finder = stand.service::<dyn PanelCopies>();
    finder.look(stand.access(), only).await.expect("looks")
}

async fn found(stand: &Stand, password: &str) -> Box<dyn FoundCopies> {
    let mut found = looked(stand, None).await;
    let password = Zeroizing::new(password.to_owned());
    assert!(found.unlock(&password).await.expect("opens the keys"));
    found
}

fn why(found: &dyn FoundCopies) -> Vec<Unreadable> {
    found.unread().iter().map(|copy| copy.why).collect()
}

fn described(stand: &Stand) -> String {
    let mut names = stand.shelved().into_keys();
    names
        .find(|name| name.contains("/panel/") && name.ends_with(".json"))
        .expect("a description")
}

fn opens(stand: &Stand, archive: &Path, phrase: &str) {
    let restore = Restore::open(archive, stand.harness.data_dir()).expect("an archive");
    let key = restore.secret_key(&Passphrase::new(phrase)).expect("opens");
    assert!(key == *stand.harness.key());
    restore.close().expect("closes");
}

fn is_empty(directory: &Path) -> bool {
    let mut entries = std::fs::read_dir(directory).expect("the directory");
    entries.next().is_none()
}

fn relabelled(stand: &Stand, identity: &Identity, label: &str) {
    let name = described(stand);
    let read = |text: &[u8]| -> Value { serde_json::from_slice(text).expect("a document") };
    let mut envelope = read(&stand.shelved()[&name]);
    let mut body = read(envelope["body"].as_str().expect("a body").as_bytes());
    let sealed = STANDARD
        .decode(body["sealed"].as_str().expect("a sealed part"))
        .expect("base64");
    let mut text = Vec::new();
    let mut opener = Opener::with(identity);
    opener.update(&sealed, &mut text).expect("opens");
    opener.finish(&mut text).expect("ends");
    let mut contents = read(&text);
    contents["label"] = json!(label);
    let (mut sealed, mut sealer) = Sealer::to(&identity.recipient()).expect("a sealer");
    let text = contents.to_string();
    sealer.update(text.as_bytes(), &mut sealed).expect("seals");
    sealer.finish(&mut sealed).expect("ends");
    body["sealed"] = json!(STANDARD.encode(sealed));
    let body = body.to_string();
    envelope["mac"] = json!(hex(&description_key(identity).sign(body.as_bytes())));
    envelope["body"] = json!(body);
    stand.shelve(&name, Some(envelope.to_string().into_bytes()));
}

#[test]
fn a_copy_of_the_panel_comes_back_from_its_storage_alone() {
    limited(async || {
        let stand = standing().await;
        let path = sent(&stand).await;
        let within = format!("v1/{}/panel", stand.harness.instance());
        let (bare, later) = (Id::generate(), Id::generate());
        stand.shelve(&format!("{within}/{bare}.age"), Some(vec![0; 9]));
        stand.shelve(&format!("{within}/{later}.age"), Some(vec![0; 9]));
        let format = br#"{"format":2}"#.to_vec();
        stand.shelve(&format!("{within}/{later}.json"), Some(format));
        let mut names = stand.shelved().into_keys();
        let key = names.find(|name| name.starts_with("v1/keys/") && !name.contains(".copy."));
        stand.shelve(&key.expect("a key file"), Some(b"not a key".to_vec()));
        let before = stand.shelved();

        let access = format!("{:?}", stand.access());
        let secret = stand.access().secret_key;
        assert!(!access.contains(secret.as_str()), "{access}");
        let mut found = looked(&stand, None).await;
        assert!(found.is_locked() && found.copies().is_empty());
        let wrong = Zeroizing::new("another password".to_owned());
        assert!(!found.unlock(&wrong).await.expect("is tried"));
        let right = Zeroizing::new(PASSWORD.to_owned());
        assert!(found.unlock(&right).await.expect("is tried"));
        let mut unread = found.unread();
        unread.sort_by_key(|copy| copy.object.clone());
        let row = |id: Id, why: Unreadable| UnreadCopy {
            object: format!("{within}/{id}.age"),
            why,
        };
        let wanted = [
            row(bare, Unreadable::NotDescribed),
            row(later, Unreadable::Format),
        ];
        assert_eq!(unread, wanted);
        let copies = found.copies();
        let [copy] = &copies[..] else {
            panic!("one copy is there: {copies:?}");
        };
        let text = std::fs::read(&path).expect("the archive");
        let file = path.file_name().and_then(|name| name.to_str());
        assert_eq!(Some(copy.file.as_str()), file);
        assert_eq!(copy.size, text.len() as u64);
        assert_eq!(copy.instance, stand.harness.instance());
        assert!(copy.secret_key && !copy.customer_data);

        let directory = stand.harness.data_dir().join("new/backups");
        let into = directory.join(&copy.file);
        let fetched = found.fetch(copy.id, &into, &|| false).await;
        fetched.expect("is fetched");
        assert!(std::fs::read(&into).expect("the archive") == text);
        let mode = |path: &Path| {
            let found = std::fs::metadata(path).expect("is there");
            found.permissions().mode() & 0o777
        };
        assert_eq!((mode(&into), mode(&directory)), (0o600, 0o700));
        let phrase = found.passphrase(copy.id).expect("a passphrase");
        opens(&stand, &into, &phrase);
        let again = found.fetch(copy.id, &into, &|| false).await;
        assert_eq!(stand.refusal(again), "backup.found.error.exists");
        std::fs::remove_file(&into).expect("is removed");
        let halted = found.fetch(copy.id, &into, &|| true).await;
        assert_eq!(stand.refusal(halted), "backup.copy.error.halted");
        assert!(is_empty(&directory));

        let one = looked(&stand, Some(copy.id)).await;
        assert!(one.is_locked() && one.unread().is_empty());
        let finder = stand.service::<dyn PanelCopies>();
        let none = finder.look(stand.access(), Some(Id::generate())).await;
        assert_eq!(
            stand.refusal(none.map(|_| ())),
            "backup.found.error.nothing"
        );
        assert!(stand.shelved() == before);
        stand.harness.finish().await;
    });
}

#[test]
fn the_passphrase_belongs_to_the_key_the_archive_names() {
    limited(async || {
        let stand = standing().await;
        let path = sent(&stand).await;
        let first = described(&stand);
        let password = "strangers do not know this";
        let form = json!({ "id": stand.id, "mode": "leaked", "password": password, "saved": true });
        data(&stand.harness, REPLACE, form).await;
        let row: Value = serde_json::from_str(&stand.rows(ARCHIVE).await[0]).expect("a row");
        let parcel = Parcel {
            kind: CopyKind::Panel,
            source: "panel.again".to_owned(),
            source_id: "again".to_owned(),
            account_id: None,
            label: "again.tar.zst".to_owned(),
            path: path.clone(),
            size: std::fs::metadata(&path).expect("the archive").len(),
            digest: row["digest"].as_str().expect("a digest").to_owned(),
            details: row["details"].clone(),
        };
        stand.queue(parcel).await.expect("is queued");
        stand.until(STATES, &["stored", "stored"]).await;
        stand.shelve(&first.replace(".json", ".age"), None);
        stand.shelve(&first, None);
        let body = |name: &str| stand.shelved()[name].clone();
        let description = String::from_utf8(body(&described(&stand))).expect("a text");
        let earlier = row["details"]["keyId"].as_str().expect("a key");
        assert!(!description.contains(earlier), "{description}");

        let found = found(&stand, password).await;
        let copy = found.copies().remove(0);
        let phrase = found.passphrase(copy.id).expect("a passphrase");
        opens(&stand, &path, &phrase);
        stand.harness.finish().await;
    });
}

#[test]
fn a_copy_that_was_tampered_with_leaves_no_file() {
    limited(async || {
        let stand = standing().await;
        sent(&stand).await;
        let whole = stand.shelved();
        let directory = stand.harness.data_dir().join("new");
        std::fs::create_dir(&directory).expect("a directory");
        let into = directory.join("copy.tar.zst");

        stand.damage();
        let damaged = found(&stand, PASSWORD).await;
        let id = damaged.copies()[0].id;
        let refused = damaged.fetch(id, &into, &|| false).await;
        assert_eq!(stand.refusal(refused), "backup.copy.error.damaged");
        assert!(is_empty(&directory));
        let phrase = damaged.passphrase(id).expect("a passphrase");
        let identity: Identity = phrase.parse().expect("a key");

        let name = described(&stand);
        let object = name.replace(".json", ".age");
        relabelled(&stand, &identity, "../../outside.tar.zst");
        let outside = found(&stand, PASSWORD).await;
        assert_eq!(why(outside.as_ref()), [Unreadable::Fields]);

        let text = String::from_utf8(whole[&name].clone()).expect("a text");
        let changed = text.replace("\\\"kind\\\":\\\"panel\\\"", "\\\"kind\\\":\\\"other\\\"");
        assert_ne!(changed, text);
        stand.shelve(&name, Some(changed.into_bytes()));
        let changed = found(&stand, PASSWORD).await;
        assert_eq!(why(changed.as_ref()), [Unreadable::Signature]);

        let elsewhere = format!("v1/{}/panel/{}", stand.harness.instance(), Id::generate());
        for (from, ending) in [(&name, "json"), (&object, "age")] {
            stand.shelve(from, None);
            stand.shelve(&format!("{elsewhere}.{ending}"), Some(whole[from].clone()));
        }
        let moved = found(&stand, PASSWORD).await;
        assert_eq!(why(moved.as_ref()), [Unreadable::Place]);
        for search in [&outside, &changed, &moved] {
            assert!(search.copies().is_empty());
        }
        stand.harness.finish().await;
    });
}
