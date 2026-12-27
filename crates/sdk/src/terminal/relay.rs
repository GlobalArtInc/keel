use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use bytes::{Buf, Bytes};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, duplex};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, Sleep, interval, sleep, timeout};

use super::{Decoder, Frame, FrameError};
use crate::{ByteStream, KeelError, Result};

const ROOM: usize = 64 << 10;
const PIECE: usize = 16 << 10;
const QUIET: Duration = Duration::from_secs(30 * 60);
const RECHECK: Duration = Duration::from_secs(10);

pub trait TerminalSession: Send + Sync + 'static {
    type Remote: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    type Ending: Send;

    fn holds(&self) -> impl Future<Output = Result<bool>> + Send;

    fn resize(&self, remote: &mut Self::Remote, columns: u16, rows: u16) -> Result<(), FrameError>;

    fn ending(&self, remote: &Self::Remote) -> Self::Ending;

    fn last_line(&self, end: End<Self::Ending>) -> String;
}

#[derive(Debug)]
pub enum End<E> {
    Shell(E),
    Quiet,
    Changed,
    Unchecked(Option<KeelError>),
    Misused,
}

struct Left;

struct Exchange<'a, S: TerminalSession> {
    session: &'a S,
    remote: S::Remote,
    screen: DuplexStream,
    decoder: Decoder,
    heard: Bytes,
    typed: Bytes,
    shown: Bytes,
    piece: Vec<u8>,
    is_unsent: bool,
    is_deaf: bool,
    quiet: Pin<Box<Sleep>>,
}

struct Screen {
    stream: DuplexStream,
    pump: JoinHandle<Bytes>,
    last: Option<Bytes>,
}

pub fn relay<S: TerminalSession>(session: S, remote: S::Remote) -> ByteStream {
    let (near, far) = duplex(ROOM);
    ByteStream::new(Screen {
        stream: near,
        pump: tokio::spawn(run(session, remote, far)),
        last: None,
    })
}

async fn run<S: TerminalSession>(session: S, remote: S::Remote, screen: DuplexStream) -> Bytes {
    let mut exchange = Exchange::new(&session, remote, screen);
    let end = tokio::select! {
        biased;
        end = watch(&session) => Ok(end),
        end = poll_fn(|cx| exchange.poll(cx)) => end,
    };
    let unseen = exchange.unseen();
    let Ok(end) = end else {
        return Bytes::new();
    };
    let words = session.last_line(end);
    [&unseen[..], b"\r\n", words.as_bytes(), b"\r\n"]
        .concat()
        .into()
}

async fn watch<S: TerminalSession>(session: &S) -> End<S::Ending> {
    let mut check = interval(RECHECK);
    check.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        check.tick().await;
        match timeout(RECHECK, session.holds()).await {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => return End::Changed,
            Ok(Err(error)) => return End::Unchecked(Some(error)),
            Err(_) => return End::Unchecked(None),
        }
    }
}

impl<'a, S: TerminalSession> Exchange<'a, S> {
    fn new(session: &'a S, remote: S::Remote, screen: DuplexStream) -> Self {
        Self {
            session,
            remote,
            screen,
            decoder: Decoder::new(),
            heard: Bytes::new(),
            typed: Bytes::new(),
            shown: Bytes::new(),
            piece: vec![0; PIECE],
            is_unsent: false,
            is_deaf: false,
            quiet: Box::pin(sleep(QUIET)),
        }
    }

    fn unseen(self) -> Bytes {
        self.shown
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Result<End<S::Ending>, Left>> {
        if let Poll::Ready(end) = self.poll_typing(cx) {
            return Poll::Ready(end);
        }
        if self.quiet.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Ok(End::Quiet));
        }
        self.poll_showing(cx)
    }

    fn poll_typing(&mut self, cx: &mut Context<'_>) -> Poll<Result<End<S::Ending>, Left>> {
        loop {
            ready!(self.poll_sent(cx));
            match self.decoder.decode(&mut self.heard) {
                Ok(Some(Frame::Input(bytes))) if bytes.is_empty() => {}
                Ok(Some(Frame::Input(bytes))) => {
                    self.quiet.as_mut().reset(Instant::now() + QUIET);
                    self.typed = bytes;
                }
                Ok(Some(Frame::Resize { columns, rows })) => {
                    let resized = self.session.resize(&mut self.remote, columns, rows);
                    if resized.is_err() {
                        return Poll::Ready(Ok(End::Misused));
                    }
                    self.is_unsent = true;
                }
                Ok(None) => match ready!(poll_piece(&mut self.screen, &mut self.piece, cx)) {
                    Ok(bytes) if !bytes.is_empty() => self.heard = bytes,
                    Ok(_) | Err(_) => return Poll::Ready(Err(Left)),
                },
                Err(_) => return Poll::Ready(Ok(End::Misused)),
            }
        }
    }

    fn poll_sent(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        while !self.is_deaf && (self.is_unsent || !self.typed.is_empty()) {
            let remote = Pin::new(&mut self.remote);
            if self.typed.is_empty() {
                self.is_deaf = ready!(remote.poll_flush(cx)).is_err();
                self.is_unsent = false;
                continue;
            }
            match ready!(remote.poll_write(cx, &self.typed)) {
                Ok(taken) if taken > 0 => self.typed.advance(taken),
                Ok(_) | Err(_) => self.is_deaf = true,
            }
            self.is_unsent = true;
        }
        self.typed.clear();
        Poll::Ready(())
    }

    fn poll_showing(&mut self, cx: &mut Context<'_>) -> Poll<Result<End<S::Ending>, Left>> {
        loop {
            while !self.shown.is_empty() {
                match ready!(Pin::new(&mut self.screen).poll_write(cx, &self.shown)) {
                    Ok(taken) if taken > 0 => self.shown.advance(taken),
                    Ok(_) | Err(_) => return Poll::Ready(Err(Left)),
                }
            }
            match ready!(poll_piece(&mut self.remote, &mut self.piece, cx)) {
                Ok(bytes) if !bytes.is_empty() => self.shown = bytes,
                Ok(_) | Err(_) => {
                    let ending = self.session.ending(&self.remote);
                    return Poll::Ready(Ok(End::Shell(ending)));
                }
            }
        }
    }
}

fn poll_piece(
    from: &mut (impl AsyncRead + Unpin),
    piece: &mut [u8],
    cx: &mut Context<'_>,
) -> Poll<io::Result<Bytes>> {
    let mut piece = ReadBuf::new(piece);
    ready!(Pin::new(from).poll_read(cx, &mut piece))?;
    Poll::Ready(Ok(Bytes::copy_from_slice(piece.filled())))
}

impl AsyncRead for Screen {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.last.is_none() {
            let before = buf.filled().len();
            ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
            if buf.filled().len() > before || buf.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            match ready!(Pin::new(&mut self.pump).poll(cx)) {
                Ok(last) => self.last = Some(last),
                Err(error) => {
                    self.last = Some(Bytes::new());
                    return Poll::Ready(Err(io::Error::other(error)));
                }
            }
        }
        if let Some(last) = &mut self.last {
            let taken = last.len().min(buf.remaining());
            buf.put_slice(&last.split_to(taken));
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Screen {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt, copy, split};

    use super::*;

    #[derive(Clone, Copy)]
    enum Access {
        Held,
        Taken,
        Unread,
        Silent,
    }

    #[derive(Clone)]
    struct Desk {
        access: Arc<Mutex<Access>>,
        sizes: Arc<Mutex<Vec<(u16, u16)>>>,
    }

    struct Opened {
        stream: ByteStream,
        far: DuplexStream,
        desk: Desk,
    }

    impl TerminalSession for Desk {
        type Remote = DuplexStream;
        type Ending = i32;

        async fn holds(&self) -> Result<bool> {
            let access = *self.access.lock().unwrap();
            match access {
                Access::Held => Ok(true),
                Access::Taken => Ok(false),
                Access::Unread => Err(KeelError::unavailable("example")),
                Access::Silent => pending().await,
            }
        }

        fn resize(&self, _: &mut DuplexStream, columns: u16, rows: u16) -> Result<(), FrameError> {
            if columns == 13 {
                return Err(FrameError::Size);
            }
            self.sizes.lock().unwrap().push((columns, rows));
            Ok(())
        }

        fn ending(&self, _: &DuplexStream) -> i32 {
            7
        }

        fn last_line(&self, end: End<i32>) -> String {
            match end {
                End::Shell(code) => format!("shell {code}"),
                End::Quiet => "quiet".to_owned(),
                End::Changed => "changed".to_owned(),
                End::Unchecked(error) => {
                    format!("unchecked {:?}", error.as_ref().map(KeelError::key))
                }
                End::Misused => "misused".to_owned(),
            }
        }
    }

    fn opened(room: usize) -> Opened {
        let (shell, far) = duplex(room);
        let desk = Desk {
            access: Arc::new(Mutex::new(Access::Held)),
            sizes: Arc::default(),
        };
        Opened {
            stream: relay(desk.clone(), shell),
            far,
            desk,
        }
    }

    fn typed(bytes: &[u8]) -> Vec<u8> {
        let length = u16::try_from(bytes.len()).unwrap();
        [&[0][..], &length.to_be_bytes(), bytes].concat()
    }

    fn told(words: &str) -> String {
        format!("\r\n{words}\r\n")
    }

    async fn rest(stream: &mut ByteStream) -> String {
        let mut heard = String::new();
        stream.read_to_string(&mut heard).await.unwrap();
        heard
    }

    #[tokio::test(start_paused = true)]
    async fn half_an_hour_without_typing_ends_a_terminal_and_a_new_window_is_not_typing() {
        let mut opened = opened(ROOM);
        let started = Instant::now();
        let ten = Duration::from_secs(600);
        sleep(ten).await;
        opened.stream.write_all(&typed(b"ls\n")).await.unwrap();
        sleep(ten).await;
        opened.stream.write_all(&typed(b"")).await.unwrap();
        opened.stream.write_all(&[1, 0, 100, 0, 40]).await.unwrap();
        assert_eq!(rest(&mut opened.stream).await, told("quiet"));
        let passed = started.elapsed();
        assert!(passed >= ten + QUIET, "{passed:?}");
        assert!(passed < ten + QUIET + RECHECK, "{passed:?}");
        let mut ran = String::new();
        opened.far.read_to_string(&mut ran).await.unwrap();
        assert_eq!(ran, "ls\n");
        assert_eq!(opened.desk.sizes.lock().unwrap()[..], [(100, 40)]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_access_that_changed_or_is_not_checked_ends_a_terminal_after_what_it_said() {
        for (now, wait, words) in [
            (Access::Taken, RECHECK, "changed"),
            (Access::Unread, RECHECK, "unchecked Some(\"example\")"),
            (Access::Silent, RECHECK * 2, "unchecked None"),
        ] {
            let mut opened = opened(1 << 20);
            opened.far.write_all(&[b'x'; 128 << 10]).await.unwrap();
            sleep(RECHECK / 2).await;
            let changed = Instant::now();
            *opened.desk.access.lock().unwrap() = now;
            assert_eq!(opened.far.read(&mut [0]).await.unwrap(), 0);
            assert!(changed.elapsed() <= wait, "{words}");
            let heard = rest(&mut opened.stream).await;
            let shown = heard.strip_suffix(&told(words)).expect(words);
            assert_eq!(shown, "x".repeat(ROOM + PIECE));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_reason_follows_the_last_words_of_the_shell() {
        let mut opened = opened(ROOM);
        opened.far.write_all(b"bye").await.unwrap();
        drop(opened.far);
        assert_eq!(rest(&mut opened.stream).await, "bye\r\nshell 7\r\n");
    }

    #[tokio::test(start_paused = true)]
    async fn a_frame_that_is_not_understood_and_a_window_the_shell_does_not_take_end_a_terminal() {
        for frame in [&[9][..], &[1, 0, 13, 0, 40]] {
            let mut opened = opened(ROOM);
            opened.stream.write_all(frame).await.unwrap();
            assert_eq!(rest(&mut opened.stream).await, told("misused"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn typing_reaches_the_shell_while_nobody_reads_the_screen() {
        let mut opened = opened(ROOM);
        let paste = typed(&[b'p'; 60 << 10]).repeat(8);
        let (mut keys, mut output) = split(opened.far);
        let flood = tokio::spawn(async move { output.write_all(&[b'x'; 1 << 20]).await });
        let mut heard = vec![0; 8 * (60 << 10)];
        let (written, read) =
            tokio::join!(opened.stream.write_all(&paste), keys.read_exact(&mut heard));
        written.unwrap();
        read.unwrap();
        assert!(heard.iter().all(|byte| *byte == b'p'));
        assert!(!flood.is_finished());
        flood.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_paste_and_its_echo_pass_each_other() {
        let opened = opened(1 << 10);
        let (mut heard, mut said) = split(opened.far);
        tokio::spawn(async move { copy(&mut heard, &mut said).await });
        let (mut screen, mut keys) = split(opened.stream);
        let paste = typed(&[b'p'; 60 << 10]).repeat(16);
        let mut echo = vec![0; 16 * (60 << 10)];
        let (written, read) = tokio::join!(keys.write_all(&paste), screen.read_exact(&mut echo));
        written.unwrap();
        read.unwrap();
        assert!(echo.iter().all(|byte| *byte == b'p'));
    }

    #[tokio::test(start_paused = true)]
    async fn a_person_who_leaves_lets_go_of_the_remote_side() {
        let mut left = opened(ROOM);
        drop(left.stream);
        assert_eq!(left.far.read(&mut [0]).await.unwrap(), 0);
        let mut closed = opened(ROOM);
        closed.stream.shutdown().await.unwrap();
        assert_eq!(rest(&mut closed.stream).await, "");
        assert_eq!(closed.far.read(&mut [0]).await.unwrap(), 0);
    }
}
