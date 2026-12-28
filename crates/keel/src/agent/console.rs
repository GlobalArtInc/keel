use std::cell::Cell;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel_sdk::serde_json::{self, Value, json};
use keel_sdk::{AgentConsole, AgentOpError, Id};
use nix::errno::Errno;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::runtime::{Builder, Runtime};

const ERROR_FRAME: &str = "host.error.frame";
const ERROR_TIMEOUT: &str = "host.error.timeout";
const ERROR_UNREACHABLE: &str = "host.error.unreachable";
const LOGIN: &str = "console";
const LEVEL: &str = "service";
const TERMINAL: &str = "/dev/tty";
const ANSWER_LIMIT: u64 = 16 * 1024 * 1024;
const REPLY_LIMIT: u64 = 4096;

pub(super) trait Terminal {
    fn say(&self, line: &str);

    fn complain(&self, line: &str);

    fn ask(&self, question: &str) -> Option<String>;
}

pub(super) struct Tty;

impl Terminal for Tty {
    fn say(&self, line: &str) {
        if let Err(error) = writeln!(io::stdout().lock(), "{line}") {
            self.complain(&format!("error: the output is not written: {error}"));
        }
    }

    fn complain(&self, line: &str) {
        let _ = writeln!(io::stderr().lock(), "{line}");
    }

    fn ask(&self, question: &str) -> Option<String> {
        replied(Path::new(TERMINAL), question).unwrap_or_else(|error| {
            self.complain(&format!("error: {TERMINAL}: {error}"));
            None
        })
    }
}

fn replied(terminal: &Path, question: &str) -> io::Result<Option<String>> {
    let mut terminal = match OpenOptions::new().read(true).write(true).open(terminal) {
        Ok(terminal) => terminal,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(Errno::ENXIO as i32) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    write!(terminal, "{question} ")?;
    terminal.flush()?;
    let mut reply = String::new();
    let read = BufReader::new(terminal.take(REPLY_LIMIT)).read_line(&mut reply)?;
    Ok((read > 0).then(|| reply.trim_end_matches(['\r', '\n']).to_owned()))
}

pub(super) struct Site<'a> {
    pub(super) socket: PathBuf,
    pub(super) opt: PathBuf,
    pub(super) terminal: &'a dyn Terminal,
    agent_uid: u32,
    request_id: String,
    asked: Cell<u64>,
    executor: Runtime,
}

impl<'a> Site<'a> {
    pub(super) fn new(
        socket: PathBuf,
        opt: PathBuf,
        agent_uid: u32,
        terminal: &'a dyn Terminal,
    ) -> io::Result<Self> {
        Ok(Self {
            socket,
            opt,
            terminal,
            agent_uid,
            request_id: Id::generate().to_string(),
            asked: Cell::new(0),
            executor: Builder::new_current_thread().enable_all().build()?,
        })
    }

    pub(super) fn wait<T>(&self, work: impl Future<Output = T>) -> T {
        self.executor.block_on(work)
    }
}

#[derive(Deserialize)]
struct Answer {
    id: u64,
    ok: bool,
    #[serde(default)]
    data: Value,
    #[serde(default)]
    error: Option<Refusal>,
}

#[derive(Deserialize)]
struct Refusal {
    key: String,
    #[serde(default)]
    detail: String,
}

pub(super) type Answered = Result<Value, AgentOpError>;

pub(super) struct Console<'a> {
    site: &'a Site<'a>,
    product: &'a str,
    limit: Option<Duration>,
}

impl<'a> Console<'a> {
    pub(super) fn new(site: &'a Site<'a>, product: &'a str) -> Self {
        Self {
            site,
            product,
            limit: None,
        }
    }

    pub(super) fn answers_within(mut self, limit: Duration) -> Self {
        self.limit = Some(limit);
        self
    }

    pub(super) fn exchange(&self, op: &str, args: &Value) -> Result<Answered, AgentOpError> {
        let site = self.site;
        let id = site.asked.get() + 1;
        site.asked.set(id);
        let request = json!({
            "id": id,
            "op": op,
            "actor": { "login": LOGIN, "level": LEVEL },
            "request_id": site.request_id,
            "product": self.product,
            "args": args,
        });
        let asked = asked(&site.socket, site.agent_uid, format!("{request}\n"));
        let line = site
            .executor
            .block_on(async {
                match self.limit {
                    Some(limit) => tokio::time::timeout(limit, asked).await,
                    None => Ok(asked.await),
                }
            })
            .map_err(|_| {
                AgentOpError::new(
                    ERROR_TIMEOUT,
                    format!(
                        "{op} got no answer from {} within {:?}",
                        site.socket.display(),
                        self.limit.unwrap_or_default()
                    ),
                )
            })?
            .map_err(|error| {
                AgentOpError::new(
                    ERROR_UNREACHABLE,
                    format!("{}: {error}", site.socket.display()),
                )
            })?;
        answered(id, &line)
    }
}

impl AgentConsole for Console<'_> {
    fn call(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        self.exchange(op, &args)?
    }

    fn say(&self, line: &str) {
        self.site.terminal.say(&plain(line));
    }

    fn ask(&self, question: &str) -> Option<String> {
        self.site.terminal.ask(&plain(question))
    }
}

async fn asked(socket: &Path, agent_uid: u32, request: String) -> io::Result<Vec<u8>> {
    let mut stream = UnixStream::connect(socket).await?;
    let server = stream.peer_cred()?.uid();
    if server != agent_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the uid {server} serves it, and the agent runs as the uid {agent_uid}"),
        ));
    }
    stream.write_all(request.as_bytes()).await.map_err(closed)?;
    let mut line = Vec::new();
    tokio::io::BufReader::new(stream)
        .take(ANSWER_LIMIT)
        .read_until(b'\n', &mut line)
        .await
        .map_err(closed)?;
    match line.last() {
        Some(b'\n') => Ok(line),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("the answer ended without a line break or passed {ANSWER_LIMIT} bytes"),
        )),
        None => Err(closed(io::ErrorKind::BrokenPipe.into())),
    }
}

fn closed(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset => io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the agent closed the connection without an answer",
        ),
        _ => error,
    }
}

fn answered(id: u64, line: &[u8]) -> Result<Answered, AgentOpError> {
    let broken = |detail: String| AgentOpError::new(ERROR_FRAME, detail);
    let answer: Answer = serde_json::from_slice(line).map_err(|error| broken(error.to_string()))?;
    if answer.id != id {
        return Err(broken(format!(
            "the agent answered the request {} to the request {id}",
            answer.id
        )));
    }
    match (answer.ok, answer.error) {
        (true, _) => Ok(Ok(answer.data)),
        (false, Some(refusal)) => Ok(Err(AgentOpError::new(&refusal.key, refusal.detail))),
        (false, None) => Err(broken(
            "the agent refused the request without an error".to_owned(),
        )),
    }
}

pub(super) fn plain(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() {
            shown.extend(character.escape_default());
        } else {
            shown.push(character);
        }
    }
    shown
}

#[cfg(test)]
pub(super) mod testing {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    pub(in crate::agent) struct Transcript {
        pub(in crate::agent) said: RefCell<Vec<String>>,
        pub(in crate::agent) complaints: RefCell<Vec<String>>,
    }

    impl Terminal for Transcript {
        fn say(&self, line: &str) {
            self.said.borrow_mut().push(line.to_owned());
        }

        fn complain(&self, line: &str) {
            self.complaints.borrow_mut().push(line.to_owned());
        }

        fn ask(&self, question: &str) -> Option<String> {
            self.say(question);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::net::UnixListener;
    use std::thread;

    use nix::unistd::geteuid;

    use super::testing::Transcript;
    use super::*;

    fn site<'a>(socket: &Path, agent_uid: u32, terminal: &'a Transcript) -> Site<'a> {
        Site::new(socket.to_owned(), PathBuf::new(), agent_uid, terminal).unwrap()
    }

    #[test]
    fn a_call_carries_the_product_of_the_command_and_answers_or_says_why_there_is_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let answers = [
            r#"{"id":1,"ok":true,"data":{"changed":true},"later":1}"#,
            r#"{"id":2,"ok":false,"error":{"key":"host.error.policy","detail":"no"}}"#,
            r#"{"id":7,"ok":true}"#,
            r#"{"id":4,"ok":false}"#,
            "",
        ];
        let agent = thread::spawn(move || {
            answers.map(|answer| {
                let (stream, _) = listener.accept().unwrap();
                let mut request = String::new();
                let mut reader = BufReader::new(stream);
                reader.read_line(&mut request).unwrap();
                if !answer.is_empty() {
                    writeln!(reader.get_mut(), "{answer}").unwrap();
                }
                serde_json::from_str::<Value>(&request).unwrap()
            })
        });
        let terminal = Transcript::default();
        let site = site(&socket, geteuid().as_raw(), &terminal);
        let console = Console::new(&site, "vm");
        let call = || console.call("vm.trash.list", json!({ "all": true }));
        assert_eq!(call(), Ok(json!({ "changed": true })));
        for key in [
            "host.error.policy",
            ERROR_FRAME,
            ERROR_FRAME,
            ERROR_UNREACHABLE,
        ] {
            assert_eq!(call().unwrap_err().key(), key);
        }
        for (index, request) in agent.join().unwrap().into_iter().enumerate() {
            assert_eq!(
                request,
                json!({
                    "id": index + 1,
                    "op": "vm.trash.list",
                    "actor": { "login": "console", "level": "service" },
                    "request_id": site.request_id,
                    "product": "vm",
                    "args": { "all": true },
                })
            );
        }
        assert_eq!(call().unwrap_err().key(), ERROR_UNREACHABLE);
    }

    #[test]
    fn a_silent_agent_is_waited_for_no_longer_than_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("agent.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        let terminal = Transcript::default();
        let site = site(&socket, geteuid().as_raw(), &terminal);
        let console = Console::new(&site, "vm").answers_within(Duration::from_millis(50));
        let error = console.call("vm.trash.list", json!({})).unwrap_err();
        assert_eq!(error.key(), ERROR_TIMEOUT);
    }

    #[test]
    fn a_socket_another_uid_serves_is_told_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let terminal = Transcript::default();
        let site = site(&socket, geteuid().as_raw() + 1, &terminal);
        let console = Console::new(&site, "vm");
        let error = console.call("vm.trash.purge", json!({})).unwrap_err();
        assert_eq!(error.key(), ERROR_UNREACHABLE);
        assert!(error.detail().contains("serves it"), "{error}");
        let mut heard = String::new();
        listener
            .accept()
            .unwrap()
            .0
            .read_to_string(&mut heard)
            .unwrap();
        assert_eq!(heard, "");
    }

    #[test]
    fn a_question_is_answered_by_a_line_of_the_terminal_and_by_nothing_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let terminal = dir.path().join("tty");
        assert_eq!(replied(&terminal, "sure?").unwrap(), None);
        fs::write(&terminal, "sure? node-1\r\nnode-2\n").unwrap();
        assert_eq!(
            replied(&terminal, "sure?").unwrap(),
            Some("node-1".to_owned())
        );
        fs::write(&terminal, "").unwrap();
        assert_eq!(replied(&terminal, "sure?").unwrap(), None);
        assert!(replied(dir.path(), "sure?").is_err());
    }

    #[test]
    fn what_a_guest_named_itself_neither_steers_the_terminal_nor_draws_a_line_of_its_own() {
        let terminal = Transcript::default();
        let site = site(Path::new("/nonexistent"), 0, &terminal);
        let console = Console::new(&site, "vm");
        console.say("web\u{1b}[2J\u{9b}2J\tup\r\nпочта");
        console.ask("purge web\u{7}\nerased. Purge\tdb?");
        assert_eq!(
            *terminal.said.borrow(),
            [
                r"web\u{1b}[2J\u{9b}2J\tup\r\nпочта",
                r"purge web\u{7}\nerased. Purge\tdb?"
            ]
        );
    }
}
