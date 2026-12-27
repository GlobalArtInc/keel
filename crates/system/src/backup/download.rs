use std::fs::File;
use std::io;
use std::path::Path;

use keel_sdk::bytes::Bytes;
use keel_sdk::download::FILE_CHUNK;
use keel_sdk::futures::stream::{self, Stream, StreamExt as _};
use keel_sdk::prelude::*;
use rustix::fs::{Mode, OFlags, open};
use rustix::io::Errno;
use tokio::io::AsyncReadExt as _;

use super::DOWNLOAD;
use super::back::{Found, missing};
use super::create::CONTENT_TYPE;
use super::restore::Pick;
use super::schedule::{Working, blocking};
use super::storage::copy::Copies;
use super::storage::writable;

pub(super) fn download() -> FunctionDef {
    function::<Pick, DownloadFile>(DOWNLOAD)
        .level(Level::Admin)
        .unowned()
        .download(|call: Call<Pick>| async move {
            writable(call.principal(), DOWNLOAD)?;
            let name = call.params().archive.as_str();
            let used = call.require::<Working>()?.using(name).await;
            let download = match Found::of(&call, name).await? {
                Found::Here { path } => {
                    let (file, size) = blocking(move || plain(&path))
                        .await?
                        .ok_or_else(|| missing(name))?;
                    Download::new(name, CONTENT_TYPE, pieces(file, size)).sized(size)
                }
                Found::There { copy, .. } => {
                    let copies = call.require::<dyn Copies>()?;
                    let opened = copies.open(call.db(), copy).await?;
                    let body = opened.body.map(move |piece| {
                        let _used = &used;
                        piece
                    });
                    Download::new(name, CONTENT_TYPE, body).sized(opened.size)
                }
            };
            Ok(download.into())
        })
}

fn plain(path: &Path) -> io::Result<Option<(File, u64)>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match open(path, flags, Mode::empty()) {
        Err(Errno::NOENT | Errno::LOOP | Errno::NXIO) => return Ok(None),
        opened => File::from(opened?),
    };
    let found = file.metadata()?;
    Ok(found.is_file().then_some((file, found.len())))
}

fn pieces(file: File, size: u64) -> impl Stream<Item = io::Result<Bytes>> + Send + 'static {
    let file = tokio::fs::File::from_std(file).take(size);
    stream::try_unfold(file, |mut file| async move {
        let mut piece = vec![0; FILE_CHUNK];
        let read = file.read(&mut piece).await?;
        piece.truncate(read);
        Ok((read > 0).then(|| (Bytes::from(piece), file)))
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[tokio::test]
    async fn an_opened_archive_is_given_whole_after_its_name_is_gone_and_a_link_is_not_followed() {
        let directory = tempfile::tempdir().unwrap();
        let place = |name: &str| directory.path().join(name);
        let text = vec![7; FILE_CHUNK * 2 + 1];
        fs::write(place("archive"), &text).unwrap();
        symlink(place("archive"), place("link")).unwrap();
        for name in ["absent", "link", "."] {
            assert!(plain(&place(name)).unwrap().is_none(), "{name}");
        }
        let (file, size) = plain(&place("archive")).unwrap().unwrap();
        fs::remove_file(place("archive")).unwrap();
        assert_eq!(size, text.len() as u64);
        let given = Download::new("archive", CONTENT_TYPE, pieces(file, size));
        assert!(given.collect().await.unwrap() == text);
    }
}
