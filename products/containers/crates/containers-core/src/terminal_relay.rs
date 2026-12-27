use std::convert::Infallible;
use std::fmt::Display;
use std::io::{self, Read};
use std::net::Shutdown;
use std::os::unix::net::UnixStream as Socket;
use std::pin::pin;
use std::sync::mpsc::{self, RecvError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::bytes::{Buf, Bytes, BytesMut};
use keel::sdk::futures::FutureExt;
use keel::sdk::serde_json::Map;
use keel::sdk::terminal::{Decoder, Frame};
use keel::sdk::tokio;
use keel::sdk::tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, Interest};
use keel::sdk::tokio::net::UnixStream;
use keel::sdk::tokio::net::unix::{ReadHalf, WriteHalf};
use keel::sdk::tokio::runtime::Handle;
use keel::sdk::tokio::sync::{Semaphore, SemaphorePermit, watch};
use keel::sdk::tokio::task::{JoinHandle, spawn_blocking};
use keel::sdk::tokio::time::timeout;
use keel_containers_agent::{OpenTerminal, Server, Session, Size, TerminalEnd};

use crate::jobs::{BUSY, Failed};
use crate::terminal_wire::{Ended, Said};

const MOST: usize = 32;
const TOO_MANY: &str = "containers.failed.terminals";
const PIECE: usize = 16 << 10;
const GLANCE: Duration = Duration::from_secs(1);
const UNREAD: Duration = Duration::from_secs(120);

static PLACES: Semaphore = Semaphore::const_new(MOST);

trait Shell: Send + Sync + 'static {
    fn resize(&self, size: Size);

    fn end(&self) -> Ended;

    fn close(&self);
}

struct Opened {
    server: Server,
    session: Session,
}

struct Keeper {
    hold: mpsc::Sender<Infallible>,
    closing: JoinHandle<()>,
}

pub(crate) struct Relay {
    place: SemaphorePermit<'static>,
    runtime: Handle,
    panel: UnixStream,
    handed: Socket,
}

impl Shell for Opened {
    fn resize(&self, size: Size) {
        if let Err(refused) = self.server.terminal_resize(&self.session, size) {
            let container = self.session.container();
            tracing::warn!(container, %refused, "a terminal keeps its former size");
        }
    }

    fn end(&self) -> Ended {
        match self.server.terminal_end(&self.session) {
            TerminalEnd::Exited(code) => Ended::Exited(code),
            TerminalEnd::Stopped => Ended::Stopped,
            TerminalEnd::Lost => Ended::Lost,
        }
    }

    fn close(&self) {
        if let Err(refused) = self.session.close() {
            let container = self.session.container();
            tracing::warn!(container, %refused, "a shell is left in a container");
        }
    }
}

impl Keeper {
    fn of<S: Shell>(runtime: &Handle, shell: &Arc<S>) -> Result<Self, RecvError> {
        let (hold, held) = mpsc::channel();
        let (ready, is_ready) = mpsc::channel();
        let shell = Arc::clone(shell);
        let closing = runtime.spawn_blocking(move || {
            if ready.send(()).is_ok() {
                let Err(RecvError) = held.recv();
            }
            shell.close();
        });
        is_ready.recv()?;
        Ok(Self { hold, closing })
    }
}

impl Relay {
    pub(crate) fn prepare() -> Result<Self, Box<Failed>> {
        let place = PLACES.try_acquire().map_err(|_| Failed {
            params: Map::from_iter([("most".to_owned(), json!(MOST.to_string()))]),
            ..Failed::plain(TOO_MANY)
        })?;
        let runtime = Handle::try_current().map_err(unready)?;
        let (panel, handed) = Socket::pair().map_err(unready)?;
        Ok(Self {
            place,
            runtime,
            panel: adopted(panel).map_err(unready)?,
            handed,
        })
    }

    pub(crate) fn begin(
        self,
        server: Server,
        opened: OpenTerminal,
    ) -> Result<AgentStream, Box<Failed>> {
        let OpenTerminal {
            said,
            stream,
            session,
        } = opened;
        let engine = adopted(stream).map_err(unready)?;
        let container = session.container().to_owned();
        let shell = Arc::new(Opened { server, session });
        let keeper = Keeper::of(&self.runtime, &shell).map_err(unready)?;
        let (panel, place) = (self.panel, self.place);
        self.runtime.spawn(async move {
            let ended = carry(panel, engine, &said, shell, keeper, UNREAD).await;
            tracing::info!(container, ?ended, "a terminal of a container is closed");
            drop(place);
        });
        Ok(self.handed.into())
    }
}

fn unready(error: impl Display) -> Box<Failed> {
    tracing::error!(%error, "a terminal of a container cannot be relayed");
    Box::new(Failed::plain(BUSY))
}

fn adopted(socket: Socket) -> io::Result<UnixStream> {
    socket.set_nonblocking(true)?;
    UnixStream::from_std(socket)
}

async fn carry<S: Shell>(
    mut panel: UnixStream,
    mut engine: UnixStream,
    said: &[u8],
    shell: Arc<S>,
    keeper: Keeper,
    unread: Duration,
) -> Option<Ended> {
    let mut unsent = BytesMut::new();
    for piece in said.chunks(PIECE) {
        put(&mut unsent, piece);
    }
    let ended = {
        let (keys, screen) = panel.split();
        let (output, input) = engine.split();
        let (sizes, wanted) = watch::channel(None);
        tokio::select! {
            ended = press(keys, input, sizes) => ended,
            ended = show(output, screen, &mut unsent, &shell, unread) => ended,
            () = fit(wanted, &shell) => None,
        }
    };
    let Keeper { hold, closing } = keeper;
    drop((engine, shell, hold));
    if let Some(ended) = ended {
        unsent.extend_from_slice(&ended.frame());
        let told = timeout(unread, tell(panel, unsent, unread)).await;
        if let Err(error) = told.unwrap_or_else(|elapsed| Err(elapsed.into())) {
            tracing::debug!(%error, "the panel has not heard how a terminal ended");
        }
    }
    if let Err(error) = closing.await {
        tracing::error!(%error, "the closing of a shell has broken off");
    }
    ended
}

async fn press(
    mut keys: ReadHalf<'_>,
    mut input: WriteHalf<'_>,
    sizes: watch::Sender<Option<Size>>,
) -> Option<Ended> {
    let mut decoder = Decoder::new();
    let mut piece = vec![0; PIECE];
    let mut is_deaf = false;
    loop {
        let read = match keys.read(&mut piece).await {
            Ok(read @ 1..) => read,
            Ok(0) | Err(_) => return None,
        };
        let mut pressed = Bytes::copy_from_slice(&piece[..read]);
        loop {
            match decoder.decode(&mut pressed) {
                Ok(Some(Frame::Resize { columns, rows })) => {
                    sizes.send_replace(Some(Size { columns, rows }));
                }
                Ok(Some(Frame::Input(typed))) if !is_deaf => {
                    let taken = unless_left(&keys, input.write_all(&typed)).await?;
                    is_deaf = taken.is_err();
                }
                Ok(Some(Frame::Input(_))) => {}
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "the panel sent no frame of a terminal");
                    return Some(Ended::Misused);
                }
            }
        }
    }
}

async fn fit<S: Shell>(mut wanted: watch::Receiver<Option<Size>>, shell: &Arc<S>) {
    while wanted.changed().await.is_ok() {
        let size = *wanted.borrow_and_update();
        if let Some(size) = size {
            aside(shell, move |shell| shell.resize(size)).await;
        }
    }
}

async fn show<S: Shell>(
    mut output: ReadHalf<'_>,
    mut screen: WriteHalf<'_>,
    unsent: &mut BytesMut,
    shell: &Arc<S>,
    unread: Duration,
) -> Option<Ended> {
    let mut piece = vec![0; PIECE];
    loop {
        if let Err(error) = send(&mut screen, unsent, unread).await {
            tracing::debug!(%error, "the panel does not take what a terminal shows");
            return None;
        }
        match output.read(&mut piece).await {
            Ok(read @ 1..) => put(unsent, &piece[..read]),
            Ok(0) | Err(_) => break,
        }
    }
    Some(aside(shell, S::end).await.unwrap_or(Ended::Lost))
}

fn put(unsent: &mut BytesMut, output: &[u8]) {
    unsent.extend_from_slice(&Said::head(output));
    unsent.extend_from_slice(output);
}

async fn send(
    to: &mut (impl AsyncWrite + Unpin),
    unsent: &mut BytesMut,
    unread: Duration,
) -> io::Result<()> {
    while !unsent.is_empty() {
        let taken = timeout(unread, to.write(&unsent[..])).await??;
        if taken == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        unsent.advance(taken);
    }
    Ok(())
}

async fn tell(mut panel: UnixStream, mut unsent: BytesMut, unread: Duration) -> io::Result<()> {
    send(&mut panel, &mut unsent, unread).await?;
    let mut panel = panel.into_std()?;
    panel.shutdown(Shutdown::Both)?;
    let mut untaken = [0; 4096];
    while panel.read(&mut untaken)? > 0 {}
    Ok(())
}

async fn aside<S: Shell, T: Send + 'static>(
    shell: &Arc<S>,
    work: impl FnOnce(&S) -> T + Send + 'static,
) -> Option<T> {
    let shell = Arc::clone(shell);
    match spawn_blocking(move || work(&shell)).await {
        Ok(done) => Some(done),
        Err(error) => {
            tracing::error!(%error, "a work on a terminal has broken off");
            None
        }
    }
}

async fn unless_left<T>(keys: &ReadHalf<'_>, work: impl Future<Output = T>) -> Option<T> {
    let mut work = pin!(work);
    loop {
        match timeout(GLANCE, work.as_mut()).await {
            Ok(done) => return Some(done),
            Err(_) if has_left(keys) => return None,
            Err(_) => {}
        }
    }
}

fn has_left(keys: &ReadHalf<'_>) -> bool {
    let ready = keys.ready(Interest::READABLE).now_or_never();
    matches!(ready, Some(Ok(ready)) if ready.is_read_closed())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Instant;

    use keel::sdk::tokio::runtime::Builder;
    use keel::sdk::tokio::time::sleep;

    use super::*;
    use crate::terminal_wire::SaidDecoder;

    const LONG: Duration = Duration::from_secs(20);
    const SHORT: Duration = Duration::from_millis(200);
    const TICK: Duration = Duration::from_millis(5);

    #[derive(Default)]
    struct Fake {
        sizes: Mutex<Vec<(u16, u16)>>,
        is_silent: AtomicBool,
        lingers: Duration,
        is_closed: AtomicBool,
    }

    struct Room {
        panel: UnixStream,
        engine: UnixStream,
        shell: Arc<Fake>,
        relay: JoinHandle<Option<Ended>>,
    }

    impl Shell for Fake {
        fn resize(&self, size: Size) {
            self.sizes.lock().unwrap().push((size.columns, size.rows));
            let started = Instant::now();
            while self.is(&self.is_silent) && !self.is(&self.is_closed) {
                assert!(started.elapsed() < 2 * LONG);
                thread::sleep(TICK);
            }
        }

        fn end(&self) -> Ended {
            Ended::Exited(7)
        }

        fn close(&self) {
            thread::sleep(self.lingers);
            self.is_closed.store(true, Ordering::SeqCst);
        }
    }

    impl Fake {
        fn silent() -> Self {
            Self {
                is_silent: true.into(),
                ..Self::default()
            }
        }

        fn is(&self, state: &AtomicBool) -> bool {
            state.load(Ordering::SeqCst)
        }

        async fn is_told(&self, sizes: &[(u16, u16)]) {
            let told = async {
                while *self.sizes.lock().unwrap() != sizes {
                    sleep(TICK).await;
                }
            };
            timeout(LONG, told).await.unwrap();
        }
    }

    impl Room {
        fn new(unread: Duration) -> Self {
            Self::with(Fake::default(), unread)
        }

        fn with(shell: Fake, unread: Duration) -> Self {
            let (panel, near) = UnixStream::pair().unwrap();
            let (engine, far) = UnixStream::pair().unwrap();
            let shell = Arc::new(shell);
            let keeper = Keeper::of(&Handle::current(), &shell).unwrap();
            let relay = carry(near, far, b"$ ", Arc::clone(&shell), keeper, unread);
            let relay = tokio::spawn(relay);
            Self {
                panel,
                engine,
                shell,
                relay,
            }
        }
    }

    async fn ended(relay: JoinHandle<Option<Ended>>, shell: &Fake) -> Option<Ended> {
        let ended = timeout(LONG, relay).await.unwrap().unwrap();
        assert!(shell.is(&shell.is_closed));
        ended
    }

    async fn types(panel: &mut UnixStream, engine: &mut UnixStream) {
        panel
            .write_all(&[0, 0, 3, b'l', b's', b'\n'])
            .await
            .unwrap();
        let mut typed = [0; 3];
        let read = timeout(LONG, engine.read_exact(&mut typed)).await;
        read.unwrap().unwrap();
        assert_eq!(&typed, b"ls\n");
    }

    async fn heard(panel: &mut UnixStream) -> (Vec<u8>, Ended) {
        let mut bytes = Vec::new();
        let read = timeout(LONG, panel.read_to_end(&mut bytes)).await;
        read.unwrap().unwrap();
        let mut bytes = Bytes::from(bytes);
        let mut decoder = SaidDecoder::default();
        let mut output = Vec::new();
        loop {
            match decoder.decode(&mut bytes).unwrap().unwrap() {
                Said::Output(piece) => output.extend_from_slice(&piece),
                Said::Ended(ended) => {
                    assert!(bytes.is_empty());
                    return (output, ended);
                }
            }
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn the_code_of_a_shell_comes_after_all_it_said_and_is_the_last() {
        let Room {
            mut panel,
            mut engine,
            shell,
            relay,
        } = Room::new(LONG);
        panel.write_all(&[0, 0, 1, b'a']).await.unwrap();
        let output = vec![b'x'; 300_000];
        let expected = [b"$ ", &output[..]].concat();
        let saying = tokio::spawn(async move { engine.write_all(&output).await });
        assert_eq!(heard(&mut panel).await, (expected, Ended::Exited(7)));
        saying.await.unwrap().unwrap();
        assert_eq!(ended(relay, &shell).await, Some(Ended::Exited(7)));
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_byte_that_begins_no_frame_ends_the_terminal_and_is_told() {
        let Room {
            mut panel,
            mut engine,
            shell,
            relay,
        } = Room::new(LONG);
        types(&mut panel, &mut engine).await;
        panel.write_all(&[9]).await.unwrap();
        assert_eq!(heard(&mut panel).await, (b"$ ".to_vec(), Ended::Misused));
        assert_eq!(engine.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(ended(relay, &shell).await, Some(Ended::Misused));
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn typing_passes_a_resize_that_hangs_and_only_the_last_size_follows_it() {
        let Room {
            mut panel,
            mut engine,
            shell,
            relay,
        } = Room::with(Fake::silent(), LONG);
        panel.write_all(&[1, 0, 80, 0, 24]).await.unwrap();
        shell.is_told(&[(80, 24)]).await;
        for columns in [90, 100] {
            panel.write_all(&[1, 0, columns, 0, 30]).await.unwrap();
        }
        types(&mut panel, &mut engine).await;
        shell.is_told(&[(80, 24)]).await;
        shell.is_silent.store(false, Ordering::SeqCst);
        shell.is_told(&[(80, 24), (100, 30)]).await;
        drop(panel);
        assert_eq!(ended(relay, &shell).await, None);
    }

    #[test]
    fn an_agent_that_stops_closes_every_shell_at_once_and_waits_for_no_resize() {
        const SHELLS: u32 = 16;
        let mut runtime = Builder::new_multi_thread();
        let runtime = runtime.worker_threads(1).enable_all().build().unwrap();
        let rooms = runtime.block_on(async {
            let mut rooms = Vec::new();
            for _ in 0..SHELLS {
                let slow = Fake {
                    lingers: SHORT,
                    ..Fake::silent()
                };
                let mut room = Room::with(slow, LONG);
                room.panel.write_all(&[1, 0, 80, 0, 24]).await.unwrap();
                room.shell.is_told(&[(80, 24)]).await;
                rooms.push(room);
            }
            rooms
        });
        let started = Instant::now();
        drop(runtime);
        assert!(started.elapsed() < SHORT * SHELLS / 2);
        for room in rooms {
            assert!(room.shell.is(&room.shell.is_closed));
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_shell_that_takes_no_input_and_no_size_is_closed_when_the_panel_leaves() {
        let Room {
            mut panel,
            engine,
            shell,
            relay,
        } = Room::with(Fake::silent(), LONG);
        panel.write_all(&[1, 0, 80, 0, 24]).await.unwrap();
        shell.is_told(&[(80, 24)]).await;
        let typed = [&[0, 255, 255][..], &[b'x'; 65_535]].concat();
        while let Ok(taken) = timeout(SHORT, panel.write_all(&typed)).await {
            taken.unwrap();
        }
        assert!(!relay.is_finished());
        drop(panel);
        assert_eq!(ended(relay, &shell).await, None);
        drop(engine);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_panel_that_takes_no_output_does_not_keep_the_shell() {
        let Room {
            panel,
            mut engine,
            shell,
            relay,
        } = Room::new(SHORT);
        let flood = async { while engine.write_all(&[b'x'; PIECE]).await.is_ok() {} };
        timeout(LONG, flood).await.unwrap();
        assert_eq!(ended(relay, &shell).await, None);
        drop(panel);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_terminal_past_the_most_is_refused_until_another_is_closed() {
        let taken = PLACES.try_acquire_many(u32::try_from(MOST).unwrap());
        let refused = Relay::prepare().err().unwrap();
        assert_eq!(refused.key, TOO_MANY);
        assert_eq!(refused.params["most"], json!("32"));
        drop(taken.unwrap());
        assert!(Relay::prepare().is_ok());
    }
}
