use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use keel_age::{Recipient, Sealer};
use ring::digest::{Context as Hash, SHA256};
use rustix::fs::{Mode, OFlags, open};
use rustix::io::Errno;
use tokio::io::{AsyncRead, ReadBuf};
use tokio::task;

const PIECE: usize = 256 << 10;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Unopened {
    Missing,
    Changed,
    Unread(io::ErrorKind),
}

pub(super) async fn opened(path: &str, size: u64) -> Result<tokio::fs::File, Unopened> {
    let path = PathBuf::from(path);
    let file = task::spawn_blocking(move || plain(&path, size))
        .await
        .map_err(|_| Unopened::Unread(io::ErrorKind::Interrupted))??;
    Ok(tokio::fs::File::from_std(file))
}

fn plain(path: &Path, size: u64) -> Result<File, Unopened> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(
        open(path, flags, Mode::empty()).map_err(|error| match error {
            Errno::NOENT | Errno::NOTDIR => Unopened::Missing,
            Errno::LOOP | Errno::NXIO => Unopened::Changed,
            _ => Unopened::Unread(io::Error::from(error).kind()),
        })?,
    );
    let found = file
        .metadata()
        .map_err(|error| Unopened::Unread(error.kind()))?;
    if found.is_file() && found.len() == size {
        Ok(file)
    } else {
        Err(Unopened::Changed)
    }
}

pub(super) struct Archive<R> {
    source: R,
    hash: Hash,
    sealer: Option<Sealer>,
    text: Vec<u8>,
    told: Vec<u8>,
    given: usize,
    read: u64,
    is_over: bool,
}

impl<R> Archive<R> {
    pub(super) fn new(source: R, recipient: Option<Recipient>) -> Result<Self, keel_age::Error> {
        let (told, sealer) = match recipient {
            Some(recipient) => {
                let (head, sealer) = Sealer::to(&recipient)?;
                (head, Some(sealer))
            }
            None => (Vec::new(), None),
        };
        Ok(Self {
            source,
            hash: Hash::new(&SHA256),
            sealer,
            text: vec![0; PIECE],
            told,
            given: 0,
            read: 0,
            is_over: false,
        })
    }

    pub(super) fn confirms(self, size: u64, digest: &str) -> bool {
        self.is_over && self.read == size && hex(self.hash.finish().as_ref()) == digest
    }

    fn turned(&mut self, length: usize) -> Result<(), keel_age::Error> {
        self.told.clear();
        self.given = 0;
        if length == 0 {
            self.is_over = true;
            return match self.sealer.take() {
                Some(sealer) => sealer.finish(&mut self.told),
                None => Ok(()),
            };
        }
        let text = &self.text[..length];
        self.read += length as u64;
        self.hash.update(text);
        match &mut self.sealer {
            Some(sealer) => sealer.update(text, &mut self.told),
            None => {
                self.told.extend_from_slice(text);
                Ok(())
            }
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for Archive<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let archive = self.get_mut();
        loop {
            let left = &archive.told[archive.given..];
            if !left.is_empty() || archive.is_over || buf.remaining() == 0 {
                let length = left.len().min(buf.remaining());
                buf.put_slice(&left[..length]);
                archive.given += length;
                return Poll::Ready(Ok(()));
            }
            let mut text = ReadBuf::new(&mut archive.text);
            ready!(Pin::new(&mut archive.source).poll_read(cx, &mut text))?;
            let length = text.filled().len();
            archive.turned(length).map_err(io::Error::other)?;
        }
    }
}

pub(in crate::backup) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use keel_age::{Identity, Opener, sealed_size};
    use ring::digest::digest;
    use tokio::io::AsyncReadExt as _;

    use super::*;

    fn digest_of(text: &[u8]) -> String {
        hex(digest(&SHA256, text).as_ref())
    }

    #[tokio::test]
    async fn an_archive_is_read_once_hashed_as_it_is_and_sealed_on_the_way() {
        let identity = Identity::generate().expect("a key");
        for length in [0, 1, 65_536, 700_001] {
            let text: Vec<u8> = (0..length).map(|at| (at % 251) as u8).collect();
            let size = text.len() as u64;
            for recipient in [None, Some(identity.recipient())] {
                let is_sealed = recipient.is_some();
                let mut archive = Archive::new(&text[..], recipient).expect("a reader");
                let mut read = Vec::new();
                archive.read_to_end(&mut read).await.expect("reads");
                assert!(archive.confirms(size, &digest_of(&text)));
                if is_sealed {
                    assert_eq!(read.len() as u64, sealed_size(size));
                    let (mut opener, mut plain) = (Opener::with(&identity), Vec::new());
                    opener.update(&read, &mut plain).expect("opens");
                    opener.finish(&mut plain).expect("ends");
                    read = plain;
                }
                assert!(read == text, "{length}");
            }
        }
    }

    #[tokio::test]
    async fn an_archive_with_other_bytes_or_not_read_to_its_end_is_not_whole() {
        let text = b"the archive of a site";
        let size = text.len() as u64;
        let read = async |wanted: usize| {
            let mut archive = Archive::new(&text[..], None).expect("a reader");
            let mut read = vec![0; wanted];
            archive.read_exact(&mut read).await.expect("reads");
            archive
        };
        assert!(!read(text.len()).await.confirms(size, &digest_of(text)));
        let ended = async || {
            let mut archive = read(text.len()).await;
            assert_eq!(archive.read(&mut [0; 1]).await.expect("reads"), 0);
            archive
        };
        assert!(ended().await.confirms(size, &digest_of(text)));
        assert!(!ended().await.confirms(size, &digest_of(b"another one")));
        assert!(!ended().await.confirms(size + 1, &digest_of(text)));
    }

    #[tokio::test]
    async fn only_a_plain_file_of_the_length_that_was_told_is_opened() {
        let folder = tempfile::tempdir().expect("a folder");
        let at = |name: &str| folder.path().join(name).display().to_string();
        std::fs::write(at("archive"), b"twelve bytes").expect("a file");
        std::os::unix::fs::symlink(at("archive"), at("link")).expect("a link");
        assert!(opened(&at("archive"), 12).await.is_ok());
        for (name, size, why) in [
            ("archive", 13, Unopened::Changed),
            ("link", 12, Unopened::Changed),
            (".", 12, Unopened::Changed),
            ("gone", 12, Unopened::Missing),
        ] {
            assert_eq!(opened(&at(name), size).await.err(), Some(why), "{name}");
        }
    }
}
