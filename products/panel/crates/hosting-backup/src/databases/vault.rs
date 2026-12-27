use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::tokio::task;
use rustix::process::geteuid;

use crate::count::Files;

const DIRECTORY: &str = "backups/databases";
const SUFFIX: &str = ".dump";
const MODE: u32 = 0o700;
const DETACHED: &str = "hosting.backup.database.error.detached";
const VAULT: &str = "hosting.backup.database.error.directory";

pub(crate) fn file_of(id: &str) -> String {
    format!("{id}{SUFFIX}")
}

fn is_ours(name: &str) -> bool {
    name.strip_suffix(SUFFIX)
        .is_some_and(|id| id.parse::<Id>().is_ok())
}

#[derive(Default)]
pub(crate) struct Vault {
    directory: OnceLock<PathBuf>,
}

impl Vault {
    pub(crate) fn attach(&self, data_dir: &Path) -> Result<()> {
        self.directory
            .set(data_dir.join(DIRECTORY))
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

    pub(crate) async fn files(&self) -> Result<BTreeSet<String>> {
        self.with(|directory| match fs::symlink_metadata(directory) {
            Ok(_) => closed(directory).and_then(|()| listed(directory)),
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

fn listed(directory: &Path) -> io::Result<BTreeSet<String>> {
    let mut files = BTreeSet::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str().filter(|name| is_ours(name)) {
            files.insert(name.to_owned());
        }
    }
    Ok(files)
}

#[async_trait]
impl Files for Vault {
    async fn remove(&self, file: &str) -> Result<()> {
        let file = file.to_owned();
        self.with(
            move |directory| match fs::remove_file(directory.join(file)) {
                Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        )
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
        assert_eq!(listed.into_iter().collect::<Vec<_>>(), [ours.clone()]);
        for _ in 0..2 {
            vault.remove(&ours).await.expect("a file that is gone");
        }
        assert!(!directory.join(&ours).exists());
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
