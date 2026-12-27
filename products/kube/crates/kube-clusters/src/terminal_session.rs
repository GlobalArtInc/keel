use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::bytes::{Buf, Bytes};
use keel::sdk::terminal::{Decoder, Frame};
use keel::sdk::tokio;
use keel::sdk::tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, duplex};
use keel::sdk::tokio::task::JoinHandle;
use keel::sdk::tokio::time::{Instant, MissedTickBehavior, Sleep, interval, sleep, timeout};
use keel_kube_client::{Ending, Size, Terminal};

use crate::log_tail::{Ground, Voice};
use crate::workload_page::clean;

const ROOM: usize = 64 << 10;
const PIECE: usize = 16 << 10;
const QUIET: Duration = Duration::from_secs(30 * 60);
const RECHECK: Duration = Duration::from_secs(10);
const END_EXITED: &str = "kube.pod.terminal.end.exited";
const END_FAILED: &str = "kube.pod.terminal.end.failed";
const END_NO_SHELL: &str = "kube.pod.terminal.end.no_shell";
const END_REFUSED: &str = "kube.pod.terminal.end.refused";
const END_SILENT: &str = "kube.pod.terminal.end.silent";
const END_BROKEN: &str = "kube.pod.terminal.end.broken";
const END_LOST: &str = "kube.pod.terminal.end.lost";
const END_QUIET: &str = "kube.pod.terminal.end.quiet";
const END_CHANGED: &str = "kube.pod.terminal.end.changed";
const END_UNCHECKED: &str = "kube.pod.terminal.end.unchecked";
const END_MISUSED: &str = "kube.pod.terminal.end.misused";

pub(crate) trait Remote: AsyncRead + AsyncWrite + Unpin + Send + 'static {
    fn resize(&mut self, size: Size);
    fn ending(&self) -> Option<&Ending>;
}

pub(crate) struct Session<G> {
    pub ground: G,
    pub db: Db,
    pub subject: String,
    pub voice: Voice,
}

enum End {
    Shell(Ending),
    Quiet,
    Changed,
    Unchecked,
    Misused,
    Left,
}

struct Exchange<R> {
    remote: R,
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

impl Remote for Terminal {
    fn resize(&mut self, size: Size) {
        Terminal::resize(self, size);
    }

    fn ending(&self) -> Option<&Ending> {
        Terminal::ending(self)
    }
}

impl<G: Ground> Session<G> {
    pub(crate) fn open(self, remote: impl Remote) -> ByteStream {
        let (near, far) = duplex(ROOM);
        ByteStream::new(Screen {
            stream: near,
            pump: tokio::spawn(self.run(remote, far)),
            last: None,
        })
    }

    async fn run(self, remote: impl Remote, screen: DuplexStream) -> Bytes {
        let mut exchange = Exchange::new(remote, screen);
        let end = tokio::select! {
            biased;
            end = self.watch() => end,
            end = poll_fn(|cx| exchange.poll(cx)) => end,
        };
        let unseen = exchange.unseen();
        let Some((key, params)) = end.told() else {
            return Bytes::new();
        };
        tracing::info!(
            subject = self.subject,
            reason = key,
            "a terminal of a pod ended"
        );
        let words = clean(&self.voice.words(key, &params));
        [&unseen[..], b"\r\n", words.as_bytes(), b"\r\n"]
            .concat()
            .into()
    }

    async fn watch(&self) -> End {
        let mut check = interval(RECHECK);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            check.tick().await;
            let error = match timeout(RECHECK, self.ground.holds(&self.db)).await {
                Ok(Ok(true)) => continue,
                Ok(Ok(false)) => return End::Changed,
                Ok(Err(error)) => Some(error),
                Err(_) => None,
            };
            tracing::warn!(
                subject = self.subject,
                error = error.as_ref().map(tracing::field::display),
                "the access of an open terminal was not checked again"
            );
            return End::Unchecked;
        }
    }
}

impl End {
    fn told(self) -> Option<(&'static str, Value)> {
        let key = match self {
            Self::Left => return None,
            Self::Shell(Ending::Exited(0)) => END_EXITED,
            Self::Shell(Ending::Exited(code)) => {
                return Some((END_FAILED, json!({ "code": code })));
            }
            Self::Shell(Ending::Refused { text }) => {
                return Some((END_REFUSED, json!({ "text": said(&text) })));
            }
            Self::Shell(Ending::NoShell) => END_NO_SHELL,
            Self::Shell(Ending::Silent) => END_SILENT,
            Self::Shell(Ending::Broken) => END_BROKEN,
            Self::Shell(Ending::Lost) => END_LOST,
            Self::Quiet => END_QUIET,
            Self::Changed => END_CHANGED,
            Self::Unchecked => END_UNCHECKED,
            Self::Misused => END_MISUSED,
        };
        Some((key, json!({})))
    }
}

impl<R: Remote> Exchange<R> {
    fn new(remote: R, screen: DuplexStream) -> Self {
        Self {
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

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<End> {
        if let Poll::Ready(end) = self.poll_typing(cx) {
            return Poll::Ready(end);
        }
        if self.quiet.as_mut().poll(cx).is_ready() {
            return Poll::Ready(End::Quiet);
        }
        self.poll_showing(cx)
    }

    fn poll_typing(&mut self, cx: &mut Context<'_>) -> Poll<End> {
        loop {
            ready!(self.poll_sent(cx));
            match self.decoder.decode(&mut self.heard) {
                Ok(Some(Frame::Input(bytes))) if bytes.is_empty() => {}
                Ok(Some(Frame::Input(bytes))) => {
                    self.quiet.as_mut().reset(Instant::now() + QUIET);
                    self.typed = bytes;
                }
                Ok(Some(Frame::Resize { columns, rows })) => {
                    let Ok(size) = Size::new(columns, rows) else {
                        return Poll::Ready(End::Misused);
                    };
                    self.remote.resize(size);
                    self.is_unsent = true;
                }
                Ok(None) => match ready!(poll_piece(&mut self.screen, &mut self.piece, cx)) {
                    Ok(bytes) if !bytes.is_empty() => self.heard = bytes,
                    Ok(_) | Err(_) => return Poll::Ready(End::Left),
                },
                Err(_) => return Poll::Ready(End::Misused),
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

    fn poll_showing(&mut self, cx: &mut Context<'_>) -> Poll<End> {
        loop {
            while !self.shown.is_empty() {
                match ready!(Pin::new(&mut self.screen).poll_write(cx, &self.shown)) {
                    Ok(taken) if taken > 0 => self.shown.advance(taken),
                    Ok(_) | Err(_) => return Poll::Ready(End::Left),
                }
            }
            match ready!(poll_piece(&mut self.remote, &mut self.piece, cx)) {
                Ok(bytes) if !bytes.is_empty() => self.shown = bytes,
                Ok(_) | Err(_) => {
                    let ending = self.remote.ending().cloned();
                    return Poll::Ready(End::Shell(ending.unwrap_or(Ending::Lost)));
                }
            }
        }
    }
}

pub(crate) fn said(text: &str) -> String {
    clean(text).trim().to_owned()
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
    use std::sync::Mutex;

    use keel::sdk::sea_orm::DatabaseConnection;
    use keel::sdk::tokio;
    use keel::sdk::tokio::io::{AsyncReadExt, AsyncWriteExt, copy, split};

    use super::*;

    struct Cluster {
        shell: DuplexStream,
        sizes: Arc<Mutex<Vec<Size>>>,
        ending: Ending,
    }

    #[derive(Clone)]
    struct Access(Arc<Mutex<Option<bool>>>);

    impl Remote for Cluster {
        fn resize(&mut self, size: Size) {
            self.sizes.lock().unwrap().push(size);
        }

        fn ending(&self) -> Option<&Ending> {
            Some(&self.ending)
        }
    }

    impl AsyncRead for Cluster {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.shell).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Cluster {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.shell).poll_write(cx, buf)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.shell).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.shell).poll_shutdown(cx)
        }
    }

    impl Ground for Access {
        async fn holds(&self, _: &Db) -> Result<bool> {
            let told = *self.0.lock().unwrap();
            told.ok_or_else(|| KeelError::unavailable("example"))
        }
    }

    struct Opened {
        stream: ByteStream,
        far: DuplexStream,
        sizes: Arc<Mutex<Vec<Size>>>,
        access: Access,
    }

    fn opened(room: usize, ending: Ending) -> Opened {
        let (shell, far) = duplex(room);
        let sizes = Arc::<Mutex<Vec<Size>>>::default();
        let access = Access(Arc::new(Mutex::new(Some(true))));
        let session = Session {
            ground: access.clone(),
            db: Db::from_connection(DatabaseConnection::Disconnected),
            subject: "home/pod/shop/web-1".to_owned(),
            voice: Voice::of_keys(),
        };
        let stream = session.open(Cluster {
            shell,
            sizes: Arc::clone(&sizes),
            ending,
        });
        Opened {
            stream,
            far,
            sizes,
            access,
        }
    }

    fn typed(bytes: &[u8]) -> Vec<u8> {
        let length = u16::try_from(bytes.len()).unwrap();
        [&[0][..], &length.to_be_bytes(), bytes].concat()
    }

    fn told(key: &str) -> String {
        format!("\r\n{key}\r\n")
    }

    async fn rest(stream: &mut ByteStream) -> String {
        let mut heard = String::new();
        stream.read_to_string(&mut heard).await.unwrap();
        heard
    }

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn half_an_hour_without_typing_ends_a_terminal_and_a_new_window_is_not_typing() {
        let mut opened = opened(ROOM, Ending::Lost);
        let started = Instant::now();
        let ten = Duration::from_secs(600);
        sleep(ten).await;
        opened.stream.write_all(&typed(b"ls\n")).await.unwrap();
        sleep(ten).await;
        opened.stream.write_all(&typed(b"")).await.unwrap();
        opened.stream.write_all(&[1, 0, 100, 0, 40]).await.unwrap();
        assert_eq!(rest(&mut opened.stream).await, told(END_QUIET));
        let passed = started.elapsed();
        assert!(passed >= ten + QUIET, "{passed:?}");
        assert!(passed < ten + QUIET + RECHECK, "{passed:?}");
        let mut ran = String::new();
        opened.far.read_to_string(&mut ran).await.unwrap();
        assert_eq!(ran, "ls\n");
        let sizes = opened.sizes.lock().unwrap();
        assert_eq!(sizes[..], [Size::new(100, 40).unwrap()]);
    }

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn an_access_that_changed_or_is_not_checked_ends_a_terminal_after_what_it_said() {
        for (now, key) in [(Some(false), END_CHANGED), (None, END_UNCHECKED)] {
            let mut opened = opened(1 << 20, Ending::Lost);
            opened.far.write_all(&[b'x'; 128 << 10]).await.unwrap();
            sleep(RECHECK / 2).await;
            let changed = Instant::now();
            *opened.access.0.lock().unwrap() = now;
            assert_eq!(opened.far.read(&mut [0]).await.unwrap(), 0);
            assert!(changed.elapsed() <= RECHECK, "{key}");
            let heard = rest(&mut opened.stream).await;
            let shown = heard.strip_suffix(&told(key)).expect(key);
            assert_eq!(shown, "x".repeat(ROOM + PIECE));
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn the_last_line_says_how_the_shell_ended_without_control_signs() {
        let text = "container not found\u{1b}[2J\u{7}".to_owned();
        for (ending, key, detail) in [
            (Ending::Exited(0), END_EXITED, ""),
            (Ending::Exited(7), END_FAILED, " code=7"),
            (Ending::NoShell, END_NO_SHELL, ""),
            (
                Ending::Refused { text },
                END_REFUSED,
                " text=container not found [2J",
            ),
            (Ending::Silent, END_SILENT, ""),
            (Ending::Broken, END_BROKEN, ""),
            (Ending::Lost, END_LOST, ""),
        ] {
            let mut opened = opened(ROOM, ending);
            opened.far.write_all(b"bye").await.unwrap();
            drop(opened.far);
            let heard = rest(&mut opened.stream).await;
            assert_eq!(heard, format!("bye\r\n{key}{detail}\r\n"));
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn a_frame_that_is_not_understood_ends_a_terminal() {
        let mut opened = opened(ROOM, Ending::Lost);
        opened.stream.write_all(&[9]).await.unwrap();
        assert_eq!(rest(&mut opened.stream).await, told(END_MISUSED));
    }

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn typing_reaches_the_shell_while_nobody_reads_the_screen() {
        let mut opened = opened(ROOM, Ending::Lost);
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

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn a_long_paste_and_its_echo_pass_each_other() {
        let opened = opened(1 << 10, Ending::Lost);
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

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn a_person_who_leaves_lets_go_of_the_cluster() {
        let mut left = opened(ROOM, Ending::Lost);
        drop(left.stream);
        assert_eq!(left.far.read(&mut [0]).await.unwrap(), 0);
        let mut closed = opened(ROOM, Ending::Lost);
        closed.stream.shutdown().await.unwrap();
        assert_eq!(rest(&mut closed.stream).await, "");
        assert_eq!(closed.far.read(&mut [0]).await.unwrap(), 0);
    }
}
