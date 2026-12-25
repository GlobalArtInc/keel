use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use keel_storage::{Body, Error, Limits, PAGE, Storage, Target};

fn storage(path: &Path) -> Storage {
    let path = path.to_owned();
    Storage::open(Target::Folder { path }, Limits::default()).unwrap()
}

async fn put(storage: &Storage, name: &str, content: &[u8]) -> Result<(), Error> {
    let body = Body::from(content.to_vec());
    storage.put(name, body, content.len() as u64).await?;
    Ok(())
}

async fn read(storage: &Storage, name: &str) -> Result<Vec<u8>, Error> {
    let mut copy = storage.get(name).await?;
    let mut content = Vec::new();
    while let Some(chunk) = copy.chunk().await? {
        content.extend_from_slice(&chunk);
    }
    Ok(content)
}

async fn names(storage: &Storage, prefix: &str) -> (Vec<String>, u64) {
    let mut list = storage.list(prefix).unwrap();
    let (mut names, mut skipped) = (Vec::new(), 0);
    while let Some(page) = list.next().await.unwrap() {
        assert!(page.entries.len() <= PAGE);
        names.extend(page.entries.into_iter().map(|entry| entry.name));
        skipped += page.skipped;
    }
    (names, skipped)
}

#[tokio::test]
async fn a_copy_goes_into_a_folder_and_comes_back_and_only_its_owner_reads_it() {
    let root = tempfile::tempdir().unwrap();
    let storage = storage(root.path());
    let long: Vec<u8> = (0..600_001u32).map(|n| (n % 251) as u8).collect();
    put(&storage, "a/b/long", &long).await.unwrap();
    put(&storage, "a/b/empty", b"").await.unwrap();
    assert_eq!(read(&storage, "a/b/long").await.unwrap(), long);
    assert_eq!(read(&storage, "a/b/empty").await.unwrap(), b"");
    let head = storage.head("a/b/long").await.unwrap().unwrap();
    assert_eq!((head.size, head.modified.is_some()), (600_001, true));
    let mode = |path: &str| {
        let about = fs::metadata(root.path().join(path)).unwrap();
        about.permissions().mode() & 0o777
    };
    assert_eq!((mode("a"), mode("a/b/long")), (0o700, 0o600));
    storage.delete("a/b/long").await.unwrap();
    storage.delete("a/b/long").await.unwrap();
    assert_eq!(storage.head("a/b/long").await, Ok(None));
    assert_eq!(storage.head("a/b").await, Ok(None));
    assert_eq!(read(&storage, "a/b/long").await, Err(Error::Missing));
    let found = storage.features().await.unwrap();
    assert_eq!(
        (found.versions, found.can_delete),
        (Some(false), Some(true))
    );
}

#[tokio::test]
async fn a_folder_is_listed_in_the_order_of_a_bucket_and_page_by_page() {
    let root = tempfile::tempdir().unwrap();
    let storage = storage(root.path());
    for name in ["a/b", "a-b", "a.b", "a0", "b/c/d", "b/c-d"] {
        put(&storage, name, b"x").await.unwrap();
    }
    fs::write(root.path().join("b/not a name"), b"x").unwrap();
    let all = ["a-b", "a.b", "a/b", "a0", "b/c-d", "b/c/d"].map(str::to_owned);
    assert_eq!(names(&storage, "").await, (all.to_vec(), 1));
    assert_eq!(names(&storage, "a").await, (all[..4].to_vec(), 0));
    assert_eq!(names(&storage, "b/c/").await, (all[5..].to_vec(), 0));
    assert_eq!(names(&storage, "c/").await, (vec![], 0));
    fs::create_dir(root.path().join("many")).unwrap();
    for number in 0..=PAGE {
        fs::write(root.path().join(format!("many/{number:04}")), b"").unwrap();
    }
    let (many, _) = names(&storage, "many/").await;
    assert_eq!(many.len(), PAGE + 1);
    assert!(many.is_sorted());
}

#[tokio::test]
async fn a_link_is_never_followed() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("copy"), b"foreign").unwrap();
    let root = tempfile::tempdir().unwrap();
    symlink(outside.path(), root.path().join("folder")).unwrap();
    symlink(outside.path().join("copy"), root.path().join("file")).unwrap();
    let inside = storage(root.path());
    let refused = Err(Error::Other("not_a_plain_path".to_owned()));
    assert_eq!(put(&inside, "folder/new", b"x").await, refused);
    assert_eq!(read(&inside, "folder/copy").await.map(|_| ()), refused);
    assert_eq!(read(&inside, "file").await.map(|_| ()), refused);
    assert!(inside.delete("folder/copy").await.is_err());
    assert!(inside.delete("file").await.is_err());
    assert_eq!(names(&inside, "").await, (vec![], 2));
    put(&inside, "file", b"own").await.unwrap();
    assert_eq!(read(&inside, "file").await.unwrap(), b"own");
    assert_eq!(fs::read(outside.path().join("copy")).unwrap(), b"foreign");
    for end in ["", "/", "/."] {
        let linked = storage(&root.path().join(format!("folder{end}")));
        assert_eq!(read(&linked, "copy").await.map(|_| ()), refused, "{end}");
        assert_eq!(put(&linked, "new", b"x").await, refused, "{end}");
    }
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn the_folders_right_under_a_prefix_come_without_the_links_and_the_files_beside_them() {
    let root = tempfile::tempdir().unwrap();
    let storage = storage(root.path());
    for name in ["m/b", "m/b-1/x/y", "m/a/x", "m/c/x"] {
        put(&storage, name, b"x").await.unwrap();
    }
    fs::write(root.path().join("m/not a name"), b"x").unwrap();
    fs::create_dir(root.path().join("m/not a folder")).unwrap();
    symlink(root.path().join("m/a"), root.path().join("m/link")).unwrap();
    let next = async |prefix: &str| {
        let mut list = storage.folders(prefix)?;
        let page = list.next().await?.unwrap();
        assert_eq!(list.next().await, Ok(None));
        Ok((page.names, page.skipped))
    };
    let own = ["a", "b-1", "c"].map(str::to_owned).to_vec();
    assert_eq!(next("m/").await, Ok((own, 2)));
    assert_eq!(next("").await, Ok((vec!["m".to_owned()], 0)));
    assert_eq!(next("none/").await, Ok((vec![], 0)));
    let refused = Err(Error::Other("not_a_plain_path".to_owned()));
    assert_eq!(next("m/link/").await, refused);
    for number in 0..=PAGE {
        fs::create_dir_all(root.path().join(format!("many/{number:04}"))).unwrap();
    }
    fs::create_dir(root.path().join("many/0000-1")).unwrap();
    let mut list = storage.folders("many/").unwrap();
    let first = list.next().await.unwrap().unwrap().names;
    assert_eq!(first[..2], ["0000-1", "0000"]);
    let second = list.next().await.unwrap().unwrap().names;
    assert_eq!((first.len(), second.len()), (PAGE, 2));
    assert_eq!(list.next().await, Ok(None));
}

#[tokio::test]
async fn a_folder_that_is_not_there_is_not_made() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("not-mounted");
    let absent = storage(&path);
    assert_eq!(put(&absent, "copy", b"x").await, Err(Error::Missing));
    assert_eq!(absent.head("copy").await, Err(Error::Missing));
    assert_eq!(absent.list("").unwrap().next().await, Err(Error::Missing));
    for prefix in ["", "a/"] {
        let folders = absent.folders(prefix).unwrap().next().await;
        assert_eq!(folders, Err(Error::Missing), "{prefix}");
    }
    assert!(!path.exists());
    for path in ["copies", "/", "/srv/../etc", ""] {
        let opened = Storage::open(Target::Folder { path: path.into() }, Limits::default());
        assert_eq!(opened.err(), Some(Error::Invalid("path")), "{path}");
    }
}
