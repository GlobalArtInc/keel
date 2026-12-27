use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use keel_age::{Identity, Opener, Sealer, description_key, seal_with_passphrase};
use keel_sdk::prelude::*;
use keel_sdk::serde_json;
use keel_system::backup::api::{
    CopyKind, FoundCopies, PanelCopies, Parcel, Sought, UnreadCopy, Unreadable,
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

async fn looked(stand: &Stand, sought: Sought) -> Box<dyn FoundCopies> {
    let finder = stand.service::<dyn PanelCopies>();
    finder.look(stand.access(), sought).await.expect("looks")
}

async fn unfound(stand: &Stand, sought: Sought) -> String {
    let finder = stand.service::<dyn PanelCopies>();
    let looked = finder.look(stand.access(), sought).await;
    stand.refusal(looked.map(|_| ()))
}

async fn found(stand: &Stand, password: &str) -> Box<dyn FoundCopies> {
    opened(stand, Sought::All, password).await
}

async fn opened(stand: &Stand, sought: Sought, password: &str) -> Box<dyn FoundCopies> {
    let mut found = looked(stand, sought).await;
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

fn read(text: &[u8]) -> Value {
    serde_json::from_slice(text).expect("a document")
}

fn unsealed(identity: &Identity, sealed: &[u8]) -> Vec<u8> {
    let (mut opener, mut text) = (Opener::with(identity), Vec::new());
    opener.update(sealed, &mut text).expect("opens");
    opener.finish(&mut text).expect("ends");
    text
}

fn sealed(identity: &Identity, text: &[u8]) -> Vec<u8> {
    let (mut sealed, mut sealer) = Sealer::to(&identity.recipient()).expect("a sealer");
    sealer.update(text, &mut sealed).expect("seals");
    sealer.finish(&mut sealed).expect("ends");
    sealed
}

fn rewritten(
    description: &[u8],
    (opens, seals): (&Identity, &Identity),
    change: impl FnOnce(&mut Value, &mut Value),
) -> Vec<u8> {
    let mut envelope = read(description);
    let mut body = read(envelope["body"].as_str().expect("a body").as_bytes());
    let kept = STANDARD
        .decode(body["sealed"].as_str().expect("a sealed part"))
        .expect("base64");
    let mut contents = read(&unsealed(opens, &kept));
    change(&mut body, &mut contents);
    let contents = sealed(seals, contents.to_string().as_bytes());
    body["sealed"] = json!(STANDARD.encode(contents));
    let body = body.to_string();
    envelope["mac"] = json!(hex(&description_key(seals).sign(body.as_bytes())));
    envelope["body"] = json!(body);
    envelope.to_string().into_bytes()
}

fn relabelled(stand: &Stand, identity: &Identity, label: &str) {
    let name = described(stand);
    let text = rewritten(
        &stand.shelved()[&name],
        (identity, identity),
        |_, contents| {
            contents["label"] = json!(label);
        },
    );
    stand.shelve(&name, Some(text));
}

fn repeated(stand: &Stand, name: &str, keys: (&Identity, &Identity)) -> (Id, String) {
    let (id, key) = (Id::generate(), Id::generate());
    let shelved = stand.shelved();
    let text = rewritten(&shelved[name], keys, |body, _| {
        body["id"] = json!(id);
        body["keyId"] = json!(key);
    });
    let archive = unsealed(keys.0, &shelved[&name.replace(".json", ".age")]);
    let within = format!("v1/{}/panel/{id}", stand.harness.instance());
    stand.shelve(&format!("{within}.json"), Some(text));
    stand.shelve(&format!("{within}.age"), Some(sealed(keys.1, &archive)));
    let file = seal_with_passphrase(keys.1.to_text().as_bytes(), PASSWORD);
    let key = format!("v1/keys/{key}.age");
    stand.shelve(&key, Some(file.expect("a key file")));
    (id, key)
}

fn numbered(found: &dyn FoundCopies) -> Vec<(Id, usize)> {
    let copies = found.copies().into_iter();
    copies.map(|copy| (copy.id, copy.key)).collect()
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
        let mut found = looked(&stand, Sought::All).await;
        assert!(found.is_locked() && found.copies().is_empty());
        let wrong = Zeroizing::new("another password".to_owned());
        assert!(!found.unlock(&wrong).await.expect("is tried"));
        let right = Zeroizing::new(PASSWORD.to_owned());
        assert!(found.unlock(&right).await.expect("is tried"));
        let mut unread = found.unread();
        unread.sort_by_key(|copy| copy.object.clone());
        let row = |id: Id, why: Unreadable| UnreadCopy {
            instance: stand.harness.instance(),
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

        let one = looked(&stand, Sought::Copy(copy.id)).await;
        assert!(one.is_locked() && one.unread().is_empty());
        let none = unfound(&stand, Sought::Copy(Id::generate())).await;
        assert_eq!(none, "backup.found.error.missing");
        let none = unfound(&stand, Sought::Server(Id::generate())).await;
        assert_eq!(none, "backup.found.error.nothing");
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

#[test]
fn copies_are_told_apart_by_the_key_that_opens_them_and_not_by_its_id() {
    limited(async || {
        let stand = standing().await;
        sent(&stand).await;
        let name = described(&stand);
        let first = found(&stand, PASSWORD).await;
        let earliest = first.copies()[0].id;
        let phrase = first.passphrase(earliest).expect("a passphrase");
        let own: Identity = phrase.parse().expect("a key");
        let other = Identity::generate().expect("a key");
        let (twin, _) = repeated(&stand, &name, (&own, &own));
        let (stranger, key) = repeated(&stand, &name, (&own, &other));

        let instance = Sought::Server(stand.harness.instance());
        let all = opened(&stand, instance, PASSWORD).await;
        let wanted = [(stranger, 1), (twin, 2), (earliest, 2)];
        assert_eq!(numbered(all.as_ref()), wanted);

        let into = stand.harness.data_dir().join("new/copy.tar.zst");
        let one = opened(&stand, Sought::Copy(stranger), PASSWORD).await;
        assert_eq!(numbered(one.as_ref()), [(stranger, 1)]);
        let fetched = one.fetch(stranger, &into, &|| false).await;
        fetched.expect("is fetched");

        stand.shelve(&key, Some(b"not a key".to_vec()));
        let rest = found(&stand, PASSWORD).await;
        assert_eq!(numbered(rest.as_ref()), [(twin, 1), (earliest, 1)]);
        assert_eq!(why(rest.as_ref()), [Unreadable::Key]);
        assert_eq!(rest.unread()[0].instance, stand.harness.instance());
        let one = opened(&stand, Sought::Copy(twin), PASSWORD).await;
        assert_eq!(numbered(one.as_ref()), [(twin, 1)]);
        assert!(one.unread().is_empty());
        stand.harness.finish().await;
    });
}

#[test]
fn too_many_keys_or_servers_are_refused_until_one_is_named() {
    limited(async || {
        let stand = standing().await;
        sent(&stand).await;
        let own = stand.harness.instance();
        let locked = |instance: Id| {
            let (id, body) = (Id::generate(), json!({ "keyId": Id::generate() }));
            let text = json!({ "format": 1, "body": body.to_string(), "mac": "00" });
            let within = format!("v1/{instance}/panel/{id}");
            stand.shelve(&format!("{within}.age"), Some(vec![0; 9]));
            stand.shelve(
                &format!("{within}.json"),
                Some(text.to_string().into_bytes()),
            );
            id
        };
        for _ in 0..15 {
            locked(own);
        }
        assert!(looked(&stand, Sought::All).await.is_locked());
        let last = locked(own);
        let keys = "backup.found.error.too_many_keys";
        assert_eq!(unfound(&stand, Sought::All).await, keys);
        assert!(looked(&stand, Sought::Copy(last)).await.is_locked());

        let other = Id::generate();
        locked(other);
        assert!(looked(&stand, Sought::Server(other)).await.is_locked());
        for _ in 0..199 {
            let name = format!("v1/{}/panel/a.json", Id::generate());
            stand.shelve(&name, Some(Vec::new()));
        }
        let servers = "backup.found.error.too_many_servers";
        assert_eq!(unfound(&stand, Sought::All).await, servers);
        assert!(looked(&stand, Sought::Server(other)).await.is_locked());
        stand.harness.finish().await;
    });
}
