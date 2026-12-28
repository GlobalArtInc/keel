use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::tokio::task;
use rustix::process::geteuid;

use crate::count::Files;
use crate::room;

const DIRECTORY: &str = "backups/databases";
const SUFFIX: &str = ".dump";
const DRAFT: &str = ".part";
const MODE: u32 = 0o700;
const DETACHED: &str = "hosting.backup.database.error.detached";
const VAULT: &str = "hosting.backup.database.error.directory";

pub(super) fn directory_in(data_dir: &Path) -> PathBuf {
    data_dir.join(DIRECTORY)
}

pub(crate) fn file_of(id: &str) -> String {
    format!("{id}{SUFFIX}")
}

fn draft_of(file: &str) -> String {
    let id = file.strip_suffix(SUFFIX).unwrap_or(file);
    format!("{id}{DRAFT}")
}

#[derive(Default)]
pub(crate) struct Vault {
    directory: OnceLock<PathBuf>,
}

impl Vault {
    pub(crate) fn attach(&self, data_dir: &Path) -> Result<()> {
        self.directory
            .set(directory_in(data_dir))
            .map_err(|_| KeelError::internal(DETACHED))
    }

    pub(super) fn directory(&self) -> Result<&Path> {
        self.directory
            .get()
            .map(PathBuf::as_path)
            .ok_or_else(|| KeelError::internal(DETACHED))
    }

    pub(crate) fn path(&self, file: &str) -> Result<PathBuf> {
        Ok(self.directory()?.join(file))
    }

    pub(super) fn draft(&self, file: &str) -> Result<PathBuf> {
        self.path(&draft_of(file))
    }

    pub(super) async fn finish(&self, file: &str) -> Result<()> {
        let file = file.to_owned();
        self.with(move |directory| {
            let draft = directory.join(draft_of(&file));
            File::open(&draft)?.sync_all()?;
            fs::hard_link(&draft, directory.join(&file))?;
            fs::remove_file(&draft)?;
            File::open(directory)?.sync_all()
        })
        .await
    }

    pub(super) async fn borrow(&self, file: &str, id: &str) -> Result<()> {
        let (file, draft) = (file.to_owned(), format!("{id}{DRAFT}"));
        self.with(move |directory| fs::hard_link(directory.join(file), directory.join(draft)))
            .await
    }

    pub(crate) async fn ready(&self) -> Result<()> {
        self.with(|directory| {
            DirBuilder::new()
                .recursive(true)
                .mode(MODE)
                .create(directory)?;
            closed(directory)
        })
        .await
    }

    pub(super) async fn free(&self) -> Result<u64> {
        self.with(free_under).await
    }

    pub(super) async fn files(&self) -> Result<BTreeSet<String>> {
        let ids = self.ids(SUFFIX).await?;
        Ok(ids.iter().map(|id| file_of(id)).collect())
    }

    pub(super) async fn drafts(&self) -> Result<BTreeSet<String>> {
        self.ids(DRAFT).await
    }

    pub(super) async fn discard(&self, id: &str) -> Result<()> {
        let draft = format!("{id}{DRAFT}");
        self.with(move |directory| removed(&directory.join(draft)))
            .await
    }

    async fn ids(&self, suffix: &'static str) -> Result<BTreeSet<String>> {
        self.with(move |directory| match fs::symlink_metadata(directory) {
            Ok(_) => closed(directory).and_then(|()| listed(directory, suffix)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeSet::new()),
            Err(error) => Err(error),
        })
        .await
    }

    async fn with<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Path) -> io::Result<T> + Send + 'static,
    ) -> Result<T> {
        let directory = self.directory()?.to_owned();
        let shown = directory.display().to_string();
        task::spawn_blocking(move || work(&directory))
            .await
            .unwrap_or_else(|error| Err(io::Error::other(error)))
            .map_err(|error| {
                KeelError::internal(VAULT)
                    .param("directory", shown)
                    .param("detail", error.to_string())
            })
    }
}

fn free_under(directory: &Path) -> io::Result<u64> {
    for standing in directory.ancestors() {
        match File::open(standing) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            opened => return room::free(&opened?),
        }
    }
    Err(ErrorKind::NotFound.into())
}

fn closed(directory: &Path) -> io::Result<()> {
    let found = fs::symlink_metadata(directory)?;
    if !found.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotADirectory,
            "it is not a directory",
        ));
    }
    if found.uid() != geteuid().as_raw() {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "it belongs to another user",
        ));
    }
    if found.mode() & 0o777 != MODE {
        fs::set_permissions(directory, Permissions::from_mode(MODE))?;
    }
    Ok(())
}

fn listed(directory: &Path, suffix: &str) -> io::Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for entry in fs::read_dir(directory)? {
        let name = entry?.file_name();
        let id = name.to_str().and_then(|name| name.strip_suffix(suffix));
        if let Some(id) = id.filter(|id| id.parse::<Id>().is_ok()) {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
}

fn removed(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[async_trait]
impl Files for Vault {
    async fn remove(&self, file: &str) -> Result<()> {
        let file = file.to_owned();
        self.with(move |directory| {
            let draft = removed(&directory.join(draft_of(&file)));
            removed(&directory.join(file)).and(draft)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use keel::sdk::tokio;

    use super::*;

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn the_directory_is_closed_to_others_and_only_its_own_files_are_listed() {
        let data = tempfile::tempdir().expect("a temporary directory");
        let vault = Vault::default();
        vault.attach(data.path()).expect("the first directory");
        assert!(vault.files().await.expect("no directory yet").is_empty());
        let directory = data.path().join(DIRECTORY);
        fs::create_dir_all(&directory).expect("the directory");
        fs::set_permissions(&directory, Permissions::from_mode(0o755)).expect("an open mode");
        vault.ready().await.expect("the directory is closed");
        let mode = fs::metadata(&directory).expect("the directory").mode();
        assert_eq!(mode & 0o777, MODE);

        let ours = file_of(&Id::generate().to_string());
        for name in [ours.as_str(), "notes.txt", "shop.dump"] {
            fs::write(directory.join(name), "x").expect("a file");
        }
        let listed = vault.files().await.expect("the files");
        assert_eq!(listed.into_iter().collect::<Vec<_>>(), [ours.as_str()]);
        for _ in 0..2 {
            vault.remove(&ours).await.expect("a file that is gone");
        }
        assert!(!directory.join(&ours).exists());
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_draft_gets_the_name_of_a_dump_once_and_never_over_another() {
        let data = tempfile::tempdir().expect("a temporary directory");
        let vault = Vault::default();
        vault.attach(data.path()).expect("the first directory");
        vault.ready().await.expect("the directory");
        let id = Id::generate().to_string();
        let file = file_of(&id);
        let (dump, draft) = (vault.path(&file).unwrap(), vault.draft(&file).unwrap());
        fs::write(&draft, "one").expect("a draft");
        assert!(vault.files().await.expect("the dumps").is_empty());
        assert!(vault.drafts().await.expect("the drafts").contains(&id));
        vault.finish(&file).await.expect("a whole dump");
        assert_eq!(fs::read(&dump).expect("the dump"), b"one");
        assert!(!draft.exists());

        fs::write(&draft, "two").expect("another draft");
        assert_eq!(vault.finish(&file).await.unwrap_err().key(), VAULT);
        assert_eq!(fs::read(&dump).expect("the dump"), b"one");
        vault.remove(&file).await.expect("both names go");
        assert!(!dump.exists() && !draft.exists());
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_borrowed_dump_outlives_its_own_name_and_is_no_dump() {
        let data = tempfile::tempdir().expect("a temporary directory");
        let vault = Vault::default();
        vault.attach(data.path()).expect("the first directory");
        vault.ready().await.expect("the directory");
        let [dump, borrower] = [(); 2].map(|()| Id::generate().to_string());
        let file = file_of(&dump);
        fs::write(vault.path(&file).unwrap(), "whole").expect("a dump");
        vault.borrow(&file, &borrower).await.expect("a second name");
        vault.remove(&file).await.expect("the dump goes");
        assert!(vault.files().await.expect("the dumps").is_empty());
        let borrowed = vault.draft(&file_of(&borrower)).unwrap();
        assert_eq!(fs::read(&borrowed).expect("the borrowed dump"), b"whole");
        vault
            .discard(&borrower)
            .await
            .expect("the second name goes");
        assert!(!borrowed.exists());
        assert_eq!(
            vault.borrow(&file, &borrower).await.unwrap_err().key(),
            VAULT
        );
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn the_free_space_is_told_before_the_first_copy_without_making_the_directory() {
        let data = tempfile::tempdir().expect("a temporary directory");
        let vault = Vault::default();
        vault.attach(data.path()).expect("the first directory");
        assert!(vault.free().await.expect("the free space") > 0);
        assert!(!data.path().join(DIRECTORY).exists());
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_link_in_place_of_the_directory_is_refused() {
        let data = tempfile::tempdir().expect("a temporary directory");
        let elsewhere = tempfile::tempdir().expect("another directory");
        fs::create_dir(data.path().join("backups")).expect("the directory above");
        symlink(elsewhere.path(), data.path().join(DIRECTORY)).expect("a link");
        let vault = Vault::default();
        vault.attach(data.path()).expect("the first directory");
        assert_eq!(vault.ready().await.unwrap_err().key(), VAULT);
        assert_eq!(vault.files().await.unwrap_err().key(), VAULT);
    }
}
