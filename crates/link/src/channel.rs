use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker, ready};
use std::time::Duration;

use bytes::Bytes;
use h2::{FlowControl, Reason, RecvStream, SendStream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, oneshot, watch};
use tokio::time::timeout;

const CHUNK: usize = 16 * 1024;
const LINGER: Duration = Duration::from_secs(10);

type Place = Option<OwnedSemaphorePermit>;

pub(crate) struct Channel {
    outgoing: SendStream<Bytes>,
    window: FlowControl,
    inbox: Arc<Inbox>,
    left: Option<oneshot::Sender<Place>>,
    place: Place,
    ended: bool,
}

pub(crate) struct OtherSide(watch::Receiver<Fate>);

#[derive(Clone, Debug)]
enum Fate {
    Open,
    Ended,
    Broken(Arc<h2::Error>),
}

struct Inbox {
    unread: Mutex<Unread>,
    fate: watch::Sender<Fate>,
}

#[derive(Default)]
struct Unread {
    bytes: VecDeque<u8>,
    reader: Option<Waker>,
}

impl Unread {
    fn put(&mut self, bytes: &[u8]) {
        let needed = self.bytes.len() + bytes.len();
        if needed > self.bytes.capacity() {
            let room = needed.next_power_of_two() - self.bytes.len();
            self.bytes.reserve_exact(room);
        }
        self.bytes.extend(bytes);
    }
}

impl Channel {
    pub(crate) fn new(outgoing: SendStream<Bytes>, mut incoming: RecvStream, place: Place) -> Self {
        let window = incoming.flow_control().clone();
        let inbox = Arc::new(Inbox::new());
        let (left, leaving) = oneshot::channel();
        tokio::spawn(keep(incoming, inbox.clone(), leaving));
        Self {
            outgoing,
            window,
            inbox,
            left: Some(left),
            place,
            ended: false,
        }
    }

    pub(crate) fn other_side(&self) -> OtherSide {
        OtherSide(self.inbox.fate.subscribe())
    }

    pub(crate) fn break_off(mut self) {
        self.ended = false;
    }

    fn refusal(&mut self, cx: &mut Context<'_>) -> io::Error {
        match self.outgoing.poll_reset(cx) {
            Poll::Ready(Ok(reason)) => broken(h2::Error::from(reason)),
            Poll::Ready(Err(error)) => broken(error),
            Poll::Pending => io::ErrorKind::BrokenPipe.into(),
        }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        if !self.ended {
            self.outgoing.send_reset(Reason::CANCEL);
        } else if let Some(left) = self.left.take() {
            let _ = left.send(self.place.take());
        }
    }
}

impl AsyncRead for Channel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let read = ready!(self.inbox.poll_take(cx, buffer))?;
        self.window.release_capacity(read).map_err(broken)?;
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Channel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let wanted = bytes.len().min(CHUNK);
        if wanted == 0 {
            return Poll::Ready(Ok(0));
        }
        self.outgoing.reserve_capacity(wanted);
        while self.outgoing.capacity() == 0 {
            match ready!(self.outgoing.poll_capacity(cx)) {
                Some(Ok(_)) => {}
                Some(Err(error)) => return Poll::Ready(Err(broken(error))),
                None => return Poll::Ready(Err(self.refusal(cx))),
            }
        }
        let chunk = Bytes::copy_from_slice(&bytes[..wanted.min(self.outgoing.capacity())]);
        let written = chunk.len();
        match self.outgoing.send_data(chunk, false) {
            Ok(()) => Poll::Ready(Ok(written)),
            Err(_) => Poll::Ready(Err(self.refusal(cx))),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.ended {
            if self.outgoing.send_data(Bytes::new(), true).is_err() {
                return Poll::Ready(Err(self.refusal(cx)));
            }
            self.ended = true;
        }
        Poll::Ready(Ok(()))
    }
}

impl OtherSide {
    pub(crate) async fn over(&self) -> io::Error {
        self.wait(|fate| !matches!(fate, Fate::Open)).await
    }

    pub(crate) async fn broken(&self) -> io::Error {
        self.wait(|fate| matches!(fate, Fate::Broken(_))).await
    }

    async fn wait(&self, wanted: impl FnMut(&Fate) -> bool) -> io::Error {
        let mut fate = self.0.clone();
        match fate.wait_for(wanted).await.as_deref() {
            Ok(Fate::Broken(error)) => broken(error.clone()),
            Ok(Fate::Open | Fate::Ended) => io::ErrorKind::UnexpectedEof.into(),
            Err(_) => io::ErrorKind::BrokenPipe.into(),
        }
    }
}

impl Inbox {
    fn new() -> Self {
        Self {
            unread: Mutex::default(),
            fate: watch::Sender::new(Fate::Open),
        }
    }

    fn put(&self, bytes: Bytes) {
        self.unread().put(&bytes);
        self.wake();
    }

    fn settle(&self, fate: Fate) {
        self.fate.send_replace(fate);
        self.wake();
    }

    fn wake(&self) {
        let reader = self.unread().reader.take();
        if let Some(reader) = reader {
            reader.wake();
        }
    }

    fn empty(&self) -> usize {
        std::mem::take(&mut self.unread().bytes).len()
    }

    fn poll_take(&self, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<usize>> {
        let mut unread = self.unread();
        if unread.bytes.is_empty() {
            unread.reader = Some(cx.waker().clone());
            return match &*self.fate.borrow() {
                Fate::Open => Poll::Pending,
                Fate::Ended => Poll::Ready(Ok(0)),
                Fate::Broken(error) => Poll::Ready(Err(broken(error.clone()))),
            };
        }
        let (first, _) = unread.bytes.as_slices();
        let read = first.len().min(buffer.remaining());
        buffer.put_slice(&first[..read]);
        unread.bytes.drain(..read);
        if unread.bytes.is_empty() {
            unread.bytes.shrink_to(CHUNK);
        }
        Poll::Ready(Ok(read))
    }

    fn unread(&self) -> MutexGuard<'_, Unread> {
        self.unread.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

async fn keep(mut incoming: RecvStream, inbox: Arc<Inbox>, mut leaving: oneshot::Receiver<Place>) {
    let fate = loop {
        tokio::select! {
            biased;
            data = incoming.data() => match data {
                Some(Ok(bytes)) => inbox.put(bytes),
                Some(Err(error)) => break Fate::Broken(Arc::new(error)),
                None => break Fate::Ended,
            },
            left = &mut leaving => {
                if let Ok(place) = left {
                    linger(incoming, inbox.empty(), place).await;
                }
                return;
            }
        }
    };
    inbox.settle(fate);
}

async fn linger(mut incoming: RecvStream, unread: usize, _place: Place) {
    let ended = timeout(LINGER, async {
        incoming.flow_control().release_capacity(unread)?;
        while let Some(bytes) = incoming.data().await {
            let read = bytes?.len();
            incoming.flow_control().release_capacity(read)?;
        }
        Ok::<_, h2::Error>(())
    })
    .await;
    match ended {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::debug!(%error, "a tunnel broke after its end"),
        Err(_) => tracing::debug!("a tunnel that nobody reads was broken off"),
    }
}

fn broken(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Received(Arc<[u8; 8192]>);

    impl AsRef<[u8]> for Received {
        fn as_ref(&self) -> &[u8] {
            &self.0[..]
        }
    }

    #[test]
    fn a_byte_that_nobody_reads_does_not_hold_the_buffer_it_came_in() {
        let held = Arc::new([7; 8192]);
        let inbox = Inbox::new();
        for _ in 0..3 {
            let received = Bytes::from_owner(Received(held.clone()));
            inbox.put(received.slice(..1));
        }
        assert_eq!((inbox.empty(), Arc::strong_count(&held)), (3, 1));
    }

    #[test]
    fn a_full_window_of_unread_bytes_takes_no_more_memory_than_it_has_bytes() {
        const WINDOW: usize = 256 * 1024;
        let mut unread = Unread::default();
        for piece in vec![7; WINDOW].chunks(3001) {
            unread.put(piece);
        }
        assert_eq!(unread.bytes.len(), WINDOW);
        assert!(unread.bytes.capacity() <= WINDOW);
    }
}
