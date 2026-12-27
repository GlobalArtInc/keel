use std::io;
use std::pin::pin;
use std::time::Duration;

use bytes::{BufMut as _, Bytes};
use futures::future::try_join;
use ring::digest::{Context, SHA256};
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::runtime::Handle;
use tokio::sync::Mutex;
use tokio::time::{sleep, timeout};

use crate::client::{Client, Payload};
use crate::encode::hex;
use crate::fault::{Fault, Unsent, Why};
use crate::parts::Part;

const PARTS: u64 = 9000;
const MEBIBYTE: u64 = 1 << 20;
const GLANCE: Duration = Duration::from_millis(500);
const TIDY: Duration = Duration::from_secs(15);

impl Client {
    pub async fn send<S, B, G, C, F>(
        &self,
        key: &str,
        size: u64,
        source: S,
        stopped: impl Fn() -> bool,
        begun: B,
        confirm: C,
    ) -> Result<(), Unsent>
    where
        S: AsyncRead + Unpin,
        B: FnOnce(&str) -> G,
        G: Future<Output = bool>,
        C: FnOnce(S) -> F,
        F: Future<Output = bool>,
    {
        let mut open = Open {
            client: self,
            key,
            id: None,
            stored: false,
        };
        let mut halted = pin!(until(stopped));
        let ready = tokio::select! {
            biased;
            () = &mut halted => Err(Why::Stopped),
            ready = self.readied(&mut open, size, source, begun, confirm) => ready,
        };
        let overdue = async {
            halted.await;
            sleep(self.grace).await;
        };
        let sent = match ready {
            Ok(ready) => tokio::select! {
                biased;
                sent = self.written(&mut open, size, ready) => sent,
                () = overdue => Err(Why::Stopped),
            },
            Err(why) => Err(why),
        };
        match sent {
            Ok(()) => Ok(()),
            Err(why) => Err(Unsent {
                why,
                stored: open.stored,
                left: open.close().await,
            }),
        }
    }

    async fn readied<S, B, G, C, F>(
        &self,
        open: &mut Open<'_>,
        size: u64,
        source: S,
        begun: B,
        confirm: C,
    ) -> Result<Ready, Why>
    where
        S: AsyncRead + Unpin,
        B: FnOnce(&str) -> G,
        G: Future<Output = bool>,
        C: FnOnce(S) -> F,
        F: Future<Output = bool>,
    {
        let key = open.key;
        if size < self.part {
            let mut reading = Reading::new(source, size, self.part);
            let whole = reading.piece().await?;
            confirmed(confirm(reading.source)).await?;
            return Ok(Ready::Whole(whole));
        }
        let upload = self.begin(key).await?;
        open.id = Some(upload.clone());
        confirmed(begun(&upload)).await?;
        let before = self.head(key).await?;
        let reading = Mutex::new(Reading::new(source, size, part_of(size, self.part)));
        let (mut parts, others) = try_join(
            self.lane(key, &upload, &reading),
            self.lane(key, &upload, &reading),
        )
        .await?;
        parts.extend(others);
        parts.sort_by_key(Part::number);
        confirmed(confirm(reading.into_inner().source)).await?;
        Ok(Ready::Parts {
            upload,
            parts,
            before,
        })
    }

    async fn written(&self, open: &mut Open<'_>, size: u64, ready: Ready) -> Result<(), Why> {
        let key = open.key;
        open.stored = true;
        let written = match ready {
            Ready::Whole(whole) => self.placed(key, whole).await,
            Ready::Parts {
                upload,
                parts,
                before,
            } => {
                let completed = self.completed(key, &upload, &parts).await;
                let is_lost = completed
                    .as_ref()
                    .is_err_and(|failed| failed.unsure || failed.fault == Fault::Missing);
                if is_lost && before != Some(size) && self.head(key).await == Ok(Some(size)) {
                    Ok(())
                } else {
                    completed
                }
            }
        };
        if let Err(failed) = written {
            open.stored = failed.unsure;
            return Err(failed.fault.into());
        }
        open.id = None;
        self.measured(key, size).await
    }

    async fn lane<S: AsyncRead + Unpin>(
        &self,
        key: &str,
        upload: &str,
        reading: &Mutex<Reading<S>>,
    ) -> Result<Vec<Part>, Why> {
        let mut parts = Vec::new();
        loop {
            let next = reading.lock().await.next().await?;
            let Some((number, body)) = next else {
                return Ok(parts);
            };
            parts.push(self.laid(key, upload, number, body).await?);
        }
    }

    async fn measured(&self, key: &str, size: u64) -> Result<(), Why> {
        match self.head(key).await? {
            Some(found) if found == size => Ok(()),
            found => Err(Why::Size { found }),
        }
    }
}

pub(crate) fn part_of(size: u64, least: u64) -> u64 {
    if size <= least.saturating_mul(PARTS) {
        least
    } else {
        size.div_ceil(PARTS).next_multiple_of(MEBIBYTE)
    }
}

async fn confirmed(confirm: impl Future<Output = bool>) -> Result<(), Why> {
    if confirm.await {
        Ok(())
    } else {
        Err(Why::Rejected)
    }
}

async fn until(stopped: impl Fn() -> bool) {
    while !stopped() {
        sleep(GLANCE).await;
    }
}

enum Ready {
    Whole(Payload),
    Parts {
        upload: String,
        parts: Vec<Part>,
        before: Option<u64>,
    },
}

struct Open<'a> {
    client: &'a Client,
    key: &'a str,
    id: Option<String>,
    stored: bool,
}

impl Open<'_> {
    async fn close(&mut self) -> Option<String> {
        let id = self.id.clone()?;
        let closed = timeout(TIDY, self.client.abort(self.key, &id)).await;
        self.id = None;
        (!matches!(closed, Ok(Ok(())))).then_some(id)
    }
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        let (Some(id), Ok(runtime)) = (self.id.take(), Handle::try_current()) else {
            return;
        };
        let (client, key) = (self.client.clone(), self.key.to_owned());
        runtime.spawn(async move { client.abort(&key, &id).await });
    }
}

struct Reading<S> {
    source: S,
    left: u64,
    part: u64,
    number: u32,
}

impl<S: AsyncRead + Unpin> Reading<S> {
    fn new(source: S, size: u64, part: u64) -> Self {
        Self {
            source,
            left: size,
            part,
            number: 0,
        }
    }

    async fn next(&mut self) -> Result<Option<(u32, Payload)>, Why> {
        if self.left == 0 {
            return Ok(None);
        }
        let piece = self.piece().await?;
        self.number += 1;
        Ok(Some((self.number, piece)))
    }

    async fn piece(&mut self) -> Result<Payload, Why> {
        let length = self.left.min(self.part);
        let wanted =
            usize::try_from(length).map_err(|_| Why::Source(io::ErrorKind::OutOfMemory))?;
        let mut bytes = Vec::with_capacity(wanted);
        let mut hash = Context::new(&SHA256);
        while bytes.len() < wanted {
            let held = bytes.len();
            let mut room = (&mut bytes).limit(wanted - held);
            let read = self.source.read_buf(&mut room).await.map_err(unread)?;
            if read == 0 {
                return Err(Why::Length);
            }
            hash.update(&bytes[held..]);
        }
        self.left -= length;
        if self.left == 0 && self.source.read(&mut [0; 1]).await.map_err(unread)? != 0 {
            return Err(Why::Length);
        }
        Ok(Payload {
            bytes: Bytes::from(bytes),
            hash: hex(hash.finish().as_ref()),
        })
    }
}

fn unread(error: io::Error) -> Why {
    Why::Source(error.kind())
}
