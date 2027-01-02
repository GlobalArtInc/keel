use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

use keel::prelude::*;
use keel::sdk::tokio;
use keel::sdk::tokio::fs::{self, DirEntry};

use super::agent::{DOWNLOADED, PAGE, UPLOADED, staged_kind};
use crate::config::HostingConfig;

const PAUSE: Duration = Duration::from_secs(60);
const DOWNLOADED_KEPT: Duration = Duration::from_secs(5 * 60);
const WRITTEN_KEPT: Duration = Duration::from_secs(48 * 60 * 60);

pub(crate) async fn follow(config: Arc<HostingConfig>) {
    let dir = Path::new(&config.transfer_dir);
    let mut told = None;
    loop {
        let failed = sweep(dir, SystemTime::now())
            .await
            .err()
            .map(|error| error.to_string());
        if let Some(error) = failed.as_ref().filter(|_| failed != told) {
            tracing::warn!(
                dir = %dir.display(),
                error,
                "files of downloads and uploads that nobody waits for may still be in the transfer directory"
            );
        }
        told = failed;
        tokio::time::sleep(PAUSE).await;
    }
}

async fn sweep(dir: &Path, now: SystemTime) -> io::Result<()> {
    let mut entries = match fs::read_dir(dir).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    let mut swept = Ok(());
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(kept) = name.to_str().and_then(kept) else {
            continue;
        };
        match remove_older(&entry, kept, now).await {
            Ok(false) => {}
            Ok(true) => tracing::info!(
                file = %entry.path().display(),
                "a file left in the transfer directory is removed"
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => swept = Err(error),
        }
    }
    swept
}

fn kept(name: &str) -> Option<Duration> {
    match staged_kind(name)? {
        DOWNLOADED => Some(DOWNLOADED_KEPT),
        UPLOADED | PAGE => Some(WRITTEN_KEPT),
        _ => None,
    }
}

async fn remove_older(entry: &DirEntry, kept: Duration, now: SystemTime) -> io::Result<bool> {
    let meta = entry.metadata().await?;
    let old = now
        .duration_since(meta.modified()?)
        .is_ok_and(|age| age > kept);
    if !meta.is_file() || !old {
        return Ok(false);
    }
    fs::remove_file(entry.path()).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use super::super::agent::staged_name;
    use super::*;

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_staged_file_is_removed_once_no_wait_for_it_can_be_left() {
        let dir = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let plant = |name: String, age: Duration| {
            let file = File::create(dir.path().join(&name)).unwrap();
            file.set_modified(now - age).unwrap();
            name
        };
        let second = Duration::from_secs(1);
        let day = Duration::from_secs(24 * 60 * 60);
        let gone = [
            plant(staged_name(DOWNLOADED), DOWNLOADED_KEPT + second),
            plant(staged_name(UPLOADED), WRITTEN_KEPT + second),
            plant(staged_name(PAGE), WRITTEN_KEPT + second),
        ];
        let left = [
            plant(staged_name(DOWNLOADED), DOWNLOADED_KEPT),
            plant(staged_name(UPLOADED), day + day / 2),
            plant(staged_name(PAGE), day + day / 2),
            plant(format!(".{}.tmp", staged_name(DOWNLOADED)), day * 9),
            plant(format!("keel-panel-{}.tar.zst", Id::generate()), day * 9),
            plant("keel-panel-download-notes".to_owned(), day * 9),
        ];
        sweep(dir.path(), now).await.unwrap();
        for name in &gone {
            assert!(!dir.path().join(name).exists(), "{name}");
        }
        for name in &left {
            assert!(dir.path().join(name).exists(), "{name}");
        }
        sweep(&dir.path().join("missing"), now).await.unwrap();
    }
}
