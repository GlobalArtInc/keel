use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec};

use crate::packet::{Assembler, Header, Incoming, Kind, Status, encode};
use crate::procedure::{AUTH_LIST, CONNECT_OPEN, CONNECT_SUPPORTS_FEATURE};
use crate::session::Limit;
use crate::xdr::Encoder;
use crate::{Connection, Domain, OpenError, Options, Uuid};

pub(super) const SHORT: Duration = Duration::from_millis(300);
pub(super) const LONG: Duration = Duration::from_secs(20);

pub(super) struct Daemon {
    pub(super) socket: UnixStream,
}

impl Daemon {
    pub(super) fn receive(&mut self) -> Option<Incoming> {
        let mut assembler = Assembler::default();
        loop {
            let mut bytes = vec![0; assembler.wanted()];
            match self.socket.read_exact(&mut bytes) {
                Ok(()) => {}
                Err(error) => match error.kind() {
                    ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset => return None,
                    _ => panic!("the client is silent: {error}"),
                },
            }
            if let Some(packet) = assembler.push(&bytes).unwrap() {
                return Some(packet);
            }
        }
    }

    pub(super) fn expect(&mut self, number: i32) -> Incoming {
        let packet = self.receive().expect("the client left");
        assert_eq!(packet.header.procedure, number);
        packet
    }

    pub(super) fn quiet(&self, time: Duration) -> bool {
        let time = Timespec::try_from(time).unwrap();
        let mut watched = [PollFd::new(&self.socket, PollFlags::IN)];
        rustix::event::poll(&mut watched, Some(&time)).unwrap() == 0
    }

    pub(super) fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.socket.write_all(bytes)
    }

    pub(super) fn reply(&mut self, call: &Incoming, payload: &[u8]) {
        let bytes = encode(&answer(call, Status::Ok), payload).unwrap();
        self.send(&bytes).unwrap();
    }

    pub(super) fn message(&mut self, program: u32, procedure: i32, payload: &[u8]) {
        let header = Header {
            program,
            version: 1,
            procedure,
            kind: Kind::Message,
            serial: 0,
            status: Status::Ok,
        };
        self.send(&encode(&header, payload).unwrap()).unwrap();
    }

    pub(super) fn greet(&mut self) {
        let call = self.expect(AUTH_LIST.number);
        self.reply(&call, &words(&[1, 0]));
        let call = self.expect(CONNECT_OPEN.number);
        self.reply(&call, &[]);
        let call = self.expect(CONNECT_SUPPORTS_FEATURE.number);
        self.reply(&call, &words(&[1]));
    }
}

pub(super) fn answer(call: &Incoming, status: Status) -> Header {
    Header {
        kind: Kind::Reply,
        status,
        ..call.header
    }
}

pub(super) fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

pub(super) fn version_of(call: &Incoming) -> [u8; 8] {
    u64::from(call.header.serial).to_be_bytes()
}

pub(super) fn refusal(code: i32) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.i32(code).i32(10);
    encoder.optional_string(Some("refused"), 64).unwrap();
    encoder.i32(2).boolean(false);
    encoder.boolean(false).boolean(false).boolean(false);
    encoder.i32(0).i32(0).boolean(false);
    encoder.finish()
}

pub(super) fn guest() -> Domain {
    Domain {
        name: "guest".into(),
        uuid: Uuid::from_bytes([7; 16]),
        id: Some(3),
    }
}

pub(super) fn encoded(domain: &Domain) -> Vec<u8> {
    let mut encoder = Encoder::new();
    domain.encode(&mut encoder).unwrap();
    encoder.finish()
}

pub(super) fn open<T: Send + 'static>(
    options: &Options,
    script: impl FnOnce(&mut Daemon) -> T + Send + 'static,
) -> (Result<Connection, OpenError>, JoinHandle<T>) {
    let (client, server) = UnixStream::pair().unwrap();
    client.set_nonblocking(true).unwrap();
    server.set_read_timeout(Some(LONG)).unwrap();
    let thread = thread::spawn(move || script(&mut Daemon { socket: server }));
    let limit = Limit::starting_now(options.open_limit);
    (Connection::over(client.into(), options, limit), thread)
}

pub(super) fn connect<T: Send + 'static>(
    options: &Options,
    script: impl FnOnce(&mut Daemon) -> T + Send + 'static,
) -> (Connection, JoinHandle<T>) {
    let (connection, thread) = open(options, |daemon| {
        daemon.greet();
        script(daemon)
    });
    (connection.unwrap(), thread)
}
