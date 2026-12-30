use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use tempfile::TempDir;

pub(super) const CONNECT_OPEN: i32 = 1;
pub(super) const CONNECT_CLOSE: i32 = 2;
pub(super) const GUEST_AGENT: i32 = 3;
pub(super) const HYPERVISOR_VERSION: i32 = 4;
pub(super) const CAPABILITIES: i32 = 7;
pub(super) const DESCRIPTION: i32 = 14;
pub(super) const AUTOSTART: i32 = 15;
pub(super) const LOOKUP: i32 = 24;
pub(super) const REBOOT: i32 = 27;
pub(super) const RESUME: i32 = 28;
pub(super) const SET_AUTOSTART: i32 = 29;
const SUPPORTS_FEATURE: i32 = 60;
pub(super) const AUTH_LIST: i32 = 66;
pub(super) const LIBRARY_VERSION: i32 = 157;
pub(super) const START: i32 = 196;
pub(super) const STATE: i32 = 212;
pub(super) const UNDEFINE: i32 = 231;
pub(super) const DESTROY: i32 = 234;
pub(super) const RESET: i32 = 245;
pub(super) const RESIZE: i32 = 251;
pub(super) const SHUTDOWN: i32 = 258;
pub(super) const DISK_ERRORS: i32 = 263;
pub(super) const LIST: i32 = 273;
pub(super) const MACHINE_CAPABILITIES: i32 = 342;
pub(super) const DEFINE: i32 = 350;

const HEADER: usize = 24;
const REPLY: u32 = 1;

#[derive(Clone, Debug)]
pub(super) enum Reply {
    Value(Vec<u8>),
    Refusal(i32, &'static str),
    Damaged,
    Late(Duration),
    Nothing,
    Farewell,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Call {
    pub(super) procedure: i32,
    pub(super) payload: Vec<u8>,
}

type Script = dyn Fn(&Call) -> Option<Reply> + Send + Sync;

pub(super) struct Daemon {
    folder: TempDir,
    calls: Arc<Mutex<Vec<Call>>>,
}

fn held<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Daemon {
    pub(super) fn new(script: impl Fn(&Call) -> Option<Reply> + Send + Sync + 'static) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(folder.path().join("socket")).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&calls);
        let script: Arc<Script> = Arc::new(script);
        thread::spawn(move || {
            for socket in listener.incoming() {
                let (seen, script) = (Arc::clone(&seen), Arc::clone(&script));
                thread::spawn(move || serve(socket.unwrap(), &seen, script.as_ref()));
            }
        });
        Self { folder, calls }
    }

    pub(super) fn socket(&self) -> PathBuf {
        self.folder.path().join("socket")
    }

    pub(super) fn calls(&self) -> Vec<Call> {
        held(&self.calls).clone()
    }

    pub(super) fn count(&self, procedure: i32) -> usize {
        let calls = self.calls();
        let same = calls.iter().filter(|call| call.procedure == procedure);
        same.count()
    }
}

fn serve(mut socket: UnixStream, calls: &Mutex<Vec<Call>>, script: &Script) {
    while let Some(packet) = receive(&mut socket) {
        let (header, payload) = packet.split_at(HEADER);
        let word = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap());
        let call = Call {
            procedure: word(8).try_into().unwrap(),
            payload: payload.to_vec(),
        };
        held(calls).push(call.clone());
        let (status, body) = match script(&call).unwrap_or_else(|| usual(call.procedure)) {
            Reply::Value(body) => (0, body),
            Reply::Refusal(code, text) => (1, refusal(code, text)),
            Reply::Damaged => (0, vec![0xff; 7]),
            Reply::Late(time) => {
                thread::sleep(time);
                match usual(call.procedure) {
                    Reply::Value(body) => (0, body),
                    other => panic!("{other:?}"),
                }
            }
            Reply::Nothing => continue,
            Reply::Farewell => return,
        };
        let length = u32::try_from(4 + HEADER + body.len()).unwrap();
        let answer = [
            words(&[length, word(0), word(4), word(8), REPLY, word(16), status]),
            body,
        ];
        if socket.write_all(&answer.concat()).is_err() {
            return;
        }
    }
}

fn receive(socket: &mut UnixStream) -> Option<Vec<u8>> {
    let mut length = [0; 4];
    let mut read = |bytes: &mut [u8]| match socket.read_exact(bytes) {
        Ok(()) => true,
        Err(error) => match error.kind() {
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset => false,
            _ => panic!("{error}"),
        },
    };
    if !read(&mut length) {
        return None;
    }
    let length = usize::try_from(u32::from_be_bytes(length)).unwrap();
    let mut packet = vec![0; length - 4];
    read(&mut packet).then_some(packet)
}

fn usual(procedure: i32) -> Reply {
    Reply::Value(match procedure {
        AUTH_LIST => words(&[1, 0]),
        SUPPORTS_FEATURE => words(&[1]),
        LIBRARY_VERSION => version(12_009_000),
        HYPERVISOR_VERSION => version(11_001_004),
        LOOKUP | START | DEFINE => machine("guest", 7),
        STATE => words(&[1, 1]),
        AUTOSTART => words(&[0]),
        DESCRIPTION => text("<domain/>"),
        LIST => list(&[("guest", 7)]),
        DISK_ERRORS => disk_errors(&[]),
        _ => Vec::new(),
    })
}

pub(super) fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

pub(super) fn version(number: u64) -> Vec<u8> {
    number.to_be_bytes().to_vec()
}

pub(super) fn text(value: &str) -> Vec<u8> {
    let length = u32::try_from(value.len()).unwrap();
    let padding = vec![0; (4 - value.len() % 4) % 4];
    [&words(&[length]), value.as_bytes(), &padding].concat()
}

pub(super) fn uuid(number: u8) -> Vec<u8> {
    let mut uuid = vec![0; 16];
    uuid[0] = number;
    uuid
}

pub(super) fn machine(name: &str, number: u8) -> Vec<u8> {
    [text(name), uuid(number), words(&[3])].concat()
}

pub(super) fn list(machines: &[(&str, u8)]) -> Vec<u8> {
    let count = words(&[u32::try_from(machines.len()).unwrap()]);
    let known: Vec<u8> = machines
        .iter()
        .flat_map(|(name, number)| machine(name, *number))
        .collect();
    [count.clone(), known, count].concat()
}

pub(super) fn disk_errors(errors: &[(&str, u32)]) -> Vec<u8> {
    let count = words(&[u32::try_from(errors.len()).unwrap()]);
    let known: Vec<u8> = errors
        .iter()
        .flat_map(|(target, code)| [text(target), words(&[*code])].concat())
        .collect();
    [count.clone(), known, count].concat()
}

fn refusal(code: i32, said: &str) -> Vec<u8> {
    let code = code.to_be_bytes().to_vec();
    let said = [words(&[10, 1]), text(said)].concat();
    [code, said, words(&[2, 0, 0, 0, 0, 0, 0, 0])].concat()
}
