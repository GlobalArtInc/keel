use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use keel::prelude::*;
use keel::sdk::bytes::{Buf, Bytes};
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel::sdk::terminal::{End, FrameError, SIDE_MAX, TerminalSession, relay};
use keel::sdk::tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use keel_containers_servers::api::{Fault, Server, is_agent_answering};
use keel_host::api::{Host, HostExecutor, Origin};

use crate::entity::container;
use crate::offers::{FOREIGN, OWN};
use crate::ops;
use crate::page::{found, server_of};
use crate::poll::PRODUCT;
use crate::read;
use crate::store::{RUNNING, UNKNOWN};
use crate::terminal_wire::{Ended, Said, SaidDecoder};
use crate::text::say;
use crate::wire::Told;
use crate::words::Reason;

const OPEN: &str = "containers.container.terminal";
const BASH: &str = "bash";
const SH: &str = "sh";
const ASH: &str = "ash";
const INPUT: u8 = 0;
const WINDOW: u8 = 1;
const PIECE: usize = 16 << 10;

const NO_SHELL: &str = "containers.failed.no_shell";
const NO_CONTAINER: &str = "containers.failed.no_container";
const NOT_RUNNING: &str = "containers.failed.not_running";
const DRIFTED: &str = "containers.denied.drifted";
const SHARED_IDS: &str = "containers.denied.shared_ids";
pub(crate) const OFF_SERVER: &str = "containers.terminal.off.server";
const OFF_VIOLATOR: &str = "containers.terminal.off.violator";
const ERROR_UNOPENED: &str = "containers.terminal.error.unopened";
const END_BROKEN: &str = "containers.terminal.end.broken";
const END_CHANGED: &str = "containers.terminal.end.changed";
const END_EXITED: &str = "containers.terminal.end.exited";
const END_FAILED: &str = "containers.terminal.end.failed";
const END_GONE: &str = "containers.terminal.end.gone";
const END_LOST: &str = "containers.terminal.end.lost";
const END_MISUSED: &str = "containers.terminal.end.misused";
const END_QUIET: &str = "containers.terminal.end.quiet";
const END_STOPPED: &str = "containers.terminal.end.stopped";
const END_UNCHECKED: &str = "containers.terminal.end.unchecked";

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersTerminalShell",
    rename_all = "lowercase"
)]
enum Shell {
    Auto,
    Sh,
    Bash,
    Ash,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersContainerTerminal")]
struct Asked {
    id: String,
    shell: Shell,
    #[schemars(range(min = 1, max = SIDE_MAX))]
    columns: u16,
    #[schemars(range(min = 1, max = SIDE_MAX))]
    rows: u16,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersTerminalOffer")]
pub(crate) struct Offer {
    allowed: bool,
    reason: Option<&'static str>,
}

struct Session {
    db: Db,
    id: String,
    name: String,
    engine_id: String,
    texts: Arc<dyn Texts>,
    lang: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    Told(Ended),
    Gone,
    Broken,
}

struct Remote {
    stream: ByteStream,
    decoder: SaidDecoder,
    piece: Vec<u8>,
    heard: Bytes,
    said: Bytes,
    unsent: Bytes,
    window: Option<(u16, u16)>,
    ending: Option<Ending>,
}

pub(crate) fn register(r: &mut Registrar) {
    r.pipe(
        function::<Asked, PipeTicket>(OPEN)
            .access(Level::Admin, OPEN)
            .key("id")
            .unowned()
            .audit_result(),
        |call: Call<Asked>| async move { opened(&call).await },
    );
}

pub(crate) fn offer<P>(
    call: &Call<P>,
    row: &container::Model,
    server: &Server,
) -> Result<Option<Offer>> {
    let principal = call.principal();
    let may = call
        .require::<dyn PermissionCatalogue>()?
        .holds(principal, OPEN)
        && principal.scope.admits(OPEN)
        && principal.scope.admits_write();
    Ok(may.then(|| Offer::unless(place(row, server).err())))
}

fn place<'r>(row: &'r container::Model, server: &Server) -> Result<&'r str, &'static str> {
    if !server.local || !is_agent_answering(&server.state) || row.status == UNKNOWN {
        return Err(OFF_SERVER);
    }
    let engine_id = row.engine_id.as_deref().ok_or(NO_CONTAINER)?;
    if let Some(reason) = barred(row) {
        return Err(reason);
    }
    if row.status == RUNNING {
        Ok(engine_id)
    } else {
        Err(NOT_RUNNING)
    }
}

fn barred(row: &container::Model) -> Option<&'static str> {
    let is_foreign = row.kind == FOREIGN;
    if row.kind != OWN && !is_foreign {
        Some(OFF_VIOLATOR)
    } else if row.shared_ids {
        Some(SHARED_IDS)
    } else if is_foreign && row.number.is_some() {
        Some(DRIFTED)
    } else {
        None
    }
}

async fn opened(call: &Call<Asked>) -> Result<Piped> {
    let params = call.params();
    let row = found(call.db(), &params.id).await?;
    let server = server_of(call, &row).await?;
    let engine_id = place(&row, &server)
        .map_err(|reason| Reason::plain(reason).error())?
        .to_owned();
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.clone();
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let (mut shell, second) = params.shell.names();
    let mut answer = ask(&host, &engine_id, shell, params).await;
    if let Some(second) = second
        && answer.as_ref().is_err_and(|error| error.key() == NO_SHELL)
    {
        shell = second;
        answer = ask(&host, &engine_id, shell, params).await;
    }
    let stream = answer.map_err(|error| unopened(&error, &row.name, texts.as_ref(), &lang))?;
    let told = json!({ "name": row.name, "serverId": row.server_id, "shell": shell });
    let session = Session {
        db: call.db().clone(),
        id: row.id,
        name: row.name,
        engine_id,
        texts,
        lang,
    };
    Ok(Piped {
        stream: relay(session, Remote::over(stream)),
        told: Some(told),
    })
}

async fn ask(host: &Host<'_>, id: &str, shell: &str, params: &Asked) -> Result<ByteStream> {
    let size = json!({ "columns": params.columns, "rows": params.rows });
    let args = json!({ "id": id, "shell": shell, "size": size });
    let (_, stream): (Value, _) = host.stream(ops::TERMINAL, &args).await?;
    Ok(stream)
}

fn unopened(error: &KeelError, name: &str, texts: &dyn Texts, lang: &str) -> KeelError {
    if let Some(told) = Told::by_the_agent(error) {
        return Reason::of(told, texts, lang).error();
    }
    tracing::warn!(container = name, %error, "a terminal of a container was not opened");
    let Fault { key, params, .. } = read::fault(error);
    let reason = say(texts, lang, &key, Value::Object(params));
    KeelError::unavailable(ERROR_UNOPENED).param("reason", reason)
}

fn told(end: End<Ending>) -> (&'static str, Value) {
    let key = match end {
        End::Shell(Ending::Told(Ended::Exited(0))) => END_EXITED,
        End::Shell(Ending::Told(Ended::Exited(code))) => {
            return (END_FAILED, json!({ "code": code }));
        }
        End::Shell(Ending::Told(Ended::Stopped)) => END_STOPPED,
        End::Shell(Ending::Told(Ended::Lost)) => END_LOST,
        End::Shell(Ending::Told(Ended::Misused) | Ending::Broken) => END_BROKEN,
        End::Shell(Ending::Gone) => END_GONE,
        End::Quiet => END_QUIET,
        End::Changed => END_CHANGED,
        End::Unchecked(_) => END_UNCHECKED,
        End::Misused => END_MISUSED,
    };
    (key, json!({}))
}

impl Shell {
    fn names(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Auto => (BASH, Some(SH)),
            Self::Sh => (SH, None),
            Self::Bash => (BASH, None),
            Self::Ash => (ASH, None),
        }
    }
}

impl Offer {
    fn unless(reason: Option<&'static str>) -> Self {
        Self {
            allowed: reason.is_none(),
            reason,
        }
    }

    pub(crate) fn close(&mut self, reason: &'static str) {
        if self.allowed {
            *self = Self::unless(Some(reason));
        }
    }
}

impl TerminalSession for Session {
    type Remote = Remote;
    type Ending = Ending;

    async fn holds(&self) -> Result<bool> {
        let now = container::Entity::find_by_id(self.id.as_str())
            .one(&self.db)
            .await?;
        Ok(now.is_some_and(|now| {
            now.engine_id.as_deref() == Some(self.engine_id.as_str()) && barred(&now).is_none()
        }))
    }

    fn resize(&self, remote: &mut Remote, columns: u16, rows: u16) -> Result<(), FrameError> {
        remote.window = Some((columns, rows));
        Ok(())
    }

    fn ending(&self, remote: &Remote) -> Ending {
        remote.ending.unwrap_or(Ending::Gone)
    }

    fn last_line(&self, end: End<Ending>) -> String {
        if let End::Unchecked(error) = &end {
            tracing::warn!(
                container = self.name,
                error = error.as_ref().map(tracing::field::display),
                "the container of an open terminal was not checked again"
            );
        }
        let (key, params) = told(end);
        tracing::info!(
            container = self.name,
            reason = key,
            "a terminal of a container ended"
        );
        say(self.texts.as_ref(), &self.lang, key, params)
    }
}

impl Remote {
    fn over(stream: ByteStream) -> Self {
        Self {
            stream,
            decoder: SaidDecoder::default(),
            piece: vec![0; PIECE],
            heard: Bytes::new(),
            said: Bytes::new(),
            unsent: Bytes::new(),
            window: None,
            ending: None,
        }
    }

    fn poll_sent(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        loop {
            while !self.unsent.is_empty() {
                match ready!(Pin::new(&mut self.stream).poll_write(cx, &self.unsent))? {
                    0 => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                    sent => self.unsent.advance(sent),
                }
            }
            let Some((columns, rows)) = self.window.take() else {
                return Poll::Ready(Ok(()));
            };
            let [wide, wide_low] = columns.to_be_bytes();
            let [high, high_low] = rows.to_be_bytes();
            self.unsent = vec![WINDOW, wide, wide_low, high, high_low].into();
        }
    }

    fn poll_heard(&mut self, cx: &mut Context<'_>) -> Poll<Option<Ending>> {
        let mut piece = ReadBuf::new(&mut self.piece);
        let read = ready!(Pin::new(&mut self.stream).poll_read(cx, &mut piece));
        if let Err(error) = read {
            tracing::warn!(%error, "the stream of a terminal of a container is torn");
            return Poll::Ready(Some(Ending::Gone));
        }
        self.heard = Bytes::copy_from_slice(piece.filled());
        Poll::Ready(self.heard.is_empty().then_some(Ending::Gone))
    }
}

impl AsyncRead for Remote {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let remote = self.get_mut();
        while remote.said.is_empty() && remote.ending.is_none() {
            match remote.decoder.decode(&mut remote.heard) {
                Ok(Some(Said::Output(said))) => remote.said = said,
                Ok(Some(Said::Ended(ended))) => remote.ending = Some(Ending::Told(ended)),
                Ok(None) => remote.ending = ready!(remote.poll_heard(cx)),
                Err(_) => remote.ending = Some(Ending::Broken),
            }
        }
        let taken = remote.said.len().min(buf.remaining());
        buf.put_slice(&remote.said.split_to(taken));
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Remote {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let remote = self.get_mut();
        ready!(remote.poll_sent(cx))?;
        let length = u16::try_from(buf.len()).unwrap_or(u16::MAX);
        let taken = &buf[..usize::from(length)];
        if !taken.is_empty() {
            remote.unsent = [&[INPUT][..], &length.to_be_bytes(), taken].concat().into();
        }
        Poll::Ready(Ok(taken.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let remote = self.get_mut();
        ready!(remote.poll_sent(cx))?;
        Pin::new(&mut remote.stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let remote = self.get_mut();
        ready!(remote.poll_sent(cx))?;
        Pin::new(&mut remote.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use keel::sdk::futures::FutureExt;
    use keel::sdk::serde_json;
    use keel::sdk::terminal::{Decoder, Frame};
    use keel::sdk::tokio;
    use keel::sdk::tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

    use super::*;

    fn remote(room: usize) -> (Remote, DuplexStream) {
        let (near, far) = duplex(room);
        (Remote::over(ByteStream::new(near)), far)
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_long_paste_and_the_last_window_reach_the_agent_in_frames() {
        let (mut remote, mut far) = remote(1 << 20);
        remote.write_all(&[b'p'; 70_000]).await.unwrap();
        remote.window = Some((80, 24));
        remote.window = Some((100, 40));
        remote.flush().await.unwrap();
        drop(remote);
        let mut bytes = Vec::new();
        far.read_to_end(&mut bytes).await.unwrap();
        let mut bytes = Bytes::from(bytes);
        let mut decoder = Decoder::new();
        let mut frames = Vec::new();
        while let Some(frame) = decoder.decode(&mut bytes).unwrap() {
            frames.push(frame);
        }
        let longest = usize::from(u16::MAX);
        let input = |length: usize| Frame::Input(vec![b'p'; length].into());
        let window = Frame::Resize {
            columns: 100,
            rows: 40,
        };
        assert_eq!(frames, [input(longest), input(70_000 - longest), window]);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn an_agent_that_does_not_read_holds_the_typing_after_one_frame() {
        let (mut remote, _far) = remote(16);
        assert_eq!(remote.write(&[b'p'; 100]).await.unwrap(), 100);
        assert!(remote.write(b"more").now_or_never().is_none());
        assert_eq!(remote.unsent.len(), 103 - 16);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn the_last_frame_tells_how_the_shell_ended_and_a_stream_without_it_is_a_lost_server() {
        let said = [&Said::head(b"bye")[..], b"bye"].concat();
        let exited = Ended::Exited(7);
        for (after, ending) in [
            ([&exited.frame()[..], &said].concat(), Ending::Told(exited)),
            (Vec::new(), Ending::Gone),
            (vec![1, 1, 0], Ending::Gone),
            (vec![9], Ending::Broken),
        ] {
            for piece in [1, PIECE] {
                let (mut remote, mut far) = remote(1 << 10);
                remote.piece = vec![0; piece];
                far.write_all(&said).await.unwrap();
                far.write_all(&after).await.unwrap();
                drop(far);
                let mut heard = Vec::new();
                remote.read_to_end(&mut heard).await.unwrap();
                assert_eq!(heard, b"bye");
                assert_eq!(remote.ending, Some(ending), "{after:?}");
            }
        }
    }

    #[test]
    fn every_end_and_every_refusal_of_a_terminal_has_words_in_both_languages() {
        let shell = |ended| End::Shell(Ending::Told(ended));
        let ends = [
            shell(Ended::Exited(0)),
            shell(Ended::Exited(7)),
            shell(Ended::Stopped),
            shell(Ended::Lost),
            shell(Ended::Misused),
            End::Shell(Ending::Gone),
            End::Shell(Ending::Broken),
            End::Quiet,
            End::Changed,
            End::Unchecked(None),
            End::Misused,
        ];
        let mut keys = ends.map(|end| told(end).0).to_vec();
        keys.extend([ERROR_UNOPENED, OFF_SERVER, OFF_VIOLATOR]);
        keys.extend([NO_CONTAINER, NO_SHELL, NOT_RUNNING, DRIFTED, SHARED_IDS]);
        for text in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            for key in &keys {
                let place = format!("/{}", key.replace('.', "/"));
                assert!(words.pointer(&place).is_some_and(Value::is_string), "{key}");
            }
        }
    }
}
