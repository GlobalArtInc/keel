use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::io::Errno;

use crate::error::{CloseReason, Delivery, Error, RemoteError, Result};
use crate::packet::{self, Assembler, Header, Incoming, Kind, Status};
use crate::procedure::{
    KEEPALIVE_PING, KEEPALIVE_PONG, KEEPALIVE_PROGRAM, PROTOCOL_VERSION, Procedure,
};
use crate::socket;

pub(crate) const MAX_IN_FLIGHT: usize = 4;

const READ_CHUNK: usize = 65_536;
const READ_BUDGET: usize = 4_194_304;
const LONGEST: Duration = Duration::from_secs(365 * 24 * 3600);
const LONGEST_SLEEP: Duration = Duration::from_secs(3600);

type Answer = SyncSender<Result<Vec<u8>>>;
type Outcome<T> = std::result::Result<T, CloseReason>;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Limit {
    pub(crate) duration: Duration,
    pub(crate) deadline: Instant,
}

impl Limit {
    pub(crate) fn starting_now(duration: Duration) -> Self {
        Self {
            duration,
            deadline: Instant::now() + duration.min(LONGEST),
        }
    }
}

#[derive(Debug)]
pub(crate) struct CallRequest {
    pub(crate) procedure: Procedure,
    pub(crate) payload: Vec<u8>,
    pub(crate) limit: Limit,
    pub(crate) answer: Answer,
}

#[derive(Debug)]
pub(crate) enum Command {
    Call(CallRequest),
    KeepAlive { interval: Duration, count: u32 },
    Stop,
}

#[derive(Debug)]
struct Waiter {
    operation: &'static str,
    limit: Limit,
    answer: Option<Answer>,
}

impl Waiter {
    fn settle(&mut self, outcome: Result<Vec<u8>>) {
        if let Some(answer) = self.answer.take() {
            answer.try_send(outcome).ok();
        }
    }

    fn time_out(&mut self, delivery: Delivery) {
        self.settle(Err(Error::TimedOut {
            operation: self.operation,
            limit: self.limit.duration,
            delivery,
        }));
    }

    fn lose(&mut self, reason: &CloseReason, delivery: Delivery) {
        self.settle(Err(Error::ConnectionLost {
            operation: self.operation,
            reason: reason.clone(),
            delivery,
        }));
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.lose(&CloseReason::Crashed, Delivery::Unknown);
    }
}

#[derive(Debug)]
struct Pending {
    procedure: Procedure,
    waiter: Option<Waiter>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Call(u32),
    Ping,
    Pong,
}

#[derive(Debug)]
struct Outgoing {
    bytes: Vec<u8>,
    written: usize,
    origin: Origin,
}

#[derive(Debug)]
struct KeepAlive {
    interval: Duration,
    count: u32,
    unanswered: u32,
    next: Instant,
}

pub(crate) struct Session {
    socket: OwnedFd,
    wakeups: UnixStream,
    commands: Receiver<Command>,
    closed: Arc<OnceLock<CloseReason>>,
    scratch: Vec<u8>,
    assembler: Assembler,
    backlog: VecDeque<Outgoing>,
    outgoing: VecDeque<Outgoing>,
    calls: BTreeMap<u32, Pending>,
    keep_alive: Option<KeepAlive>,
    last_serial: u32,
}

impl Session {
    pub(crate) fn new(
        socket: OwnedFd,
        wakeups: UnixStream,
        commands: Receiver<Command>,
        closed: Arc<OnceLock<CloseReason>>,
    ) -> Self {
        Self {
            socket,
            wakeups,
            commands,
            closed,
            scratch: vec![0; READ_CHUNK],
            assembler: Assembler::default(),
            backlog: VecDeque::new(),
            outgoing: VecDeque::new(),
            calls: BTreeMap::new(),
            keep_alive: None,
            last_serial: 0,
        }
    }

    pub(crate) fn run(mut self) {
        let reason = loop {
            if let Err(reason) = self.turn() {
                break reason;
            }
        };
        self.close(&reason);
    }

    fn turn(&mut self) -> Outcome<()> {
        self.accept_commands()?;
        let now = Instant::now();
        self.expire(now);
        self.check_peer(now)?;
        self.admit();
        self.write()?;
        if self.wait()? {
            self.read()?;
        }
        Ok(())
    }

    fn accept_commands(&mut self) -> Outcome<()> {
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Call(request) => self.accept_call(request),
                Command::KeepAlive { interval, count } => {
                    let interval = interval.min(LONGEST);
                    self.keep_alive = (!interval.is_zero()).then(|| KeepAlive {
                        interval,
                        count: count.max(1),
                        unanswered: 0,
                        next: Instant::now() + interval,
                    });
                }
                Command::Stop => return Err(CloseReason::Requested),
            }
        }
        Ok(())
    }

    fn accept_call(&mut self, request: CallRequest) {
        let procedure = request.procedure;
        let mut waiter = Waiter {
            operation: procedure.name,
            limit: request.limit,
            answer: Some(request.answer),
        };
        let serial = self.next_serial();
        let header = Header {
            program: procedure.program,
            version: PROTOCOL_VERSION,
            procedure: procedure.number,
            kind: Kind::Call,
            serial,
            status: Status::Ok,
        };
        match packet::encode(&header, &request.payload) {
            Ok(bytes) => {
                self.backlog.push_back(Outgoing {
                    bytes,
                    written: 0,
                    origin: Origin::Call(serial),
                });
                self.calls.insert(
                    serial,
                    Pending {
                        procedure,
                        waiter: Some(waiter),
                    },
                );
            }
            Err(cause) => waiter.settle(Err(Error::InvalidRequest {
                operation: procedure.name,
                cause,
            })),
        }
    }

    fn next_serial(&mut self) -> u32 {
        loop {
            self.last_serial = self.last_serial.wrapping_add(1);
            if self.last_serial != 0 && !self.calls.contains_key(&self.last_serial) {
                return self.last_serial;
            }
        }
    }

    fn withdraw(&mut self, serial: u32) -> Delivery {
        let unsent =
            |packet: &Outgoing| packet.origin == Origin::Call(serial) && packet.written == 0;
        for queue in [&mut self.backlog, &mut self.outgoing] {
            if let Some(index) = queue.iter().position(unsent) {
                queue.remove(index);
                return Delivery::NotSent;
            }
        }
        Delivery::Unknown
    }

    fn expire(&mut self, now: Instant) {
        let late: Vec<u32> = self
            .calls
            .iter()
            .filter(|(_, pending)| {
                let waiter = pending.waiter.as_ref();
                waiter.is_some_and(|waiter| waiter.limit.deadline <= now)
            })
            .map(|(serial, _)| *serial)
            .collect();
        for serial in late {
            let delivery = self.withdraw(serial);
            if let Some(mut waiter) = self
                .calls
                .get_mut(&serial)
                .and_then(|pending| pending.waiter.take())
            {
                waiter.time_out(delivery);
            }
            if delivery == Delivery::NotSent {
                self.calls.remove(&serial);
            }
        }
    }

    fn check_peer(&mut self, now: Instant) -> Outcome<()> {
        let Some(keep_alive) = &mut self.keep_alive else {
            return Ok(());
        };
        if now < keep_alive.next {
            return Ok(());
        }
        if keep_alive.unanswered >= keep_alive.count {
            return Err(CloseReason::PeerSilent {
                pings: keep_alive.unanswered,
                interval: keep_alive.interval,
            });
        }
        keep_alive.unanswered += 1;
        keep_alive.next = now + keep_alive.interval;
        self.queue_keep_alive(KEEPALIVE_PING, Origin::Ping)
    }

    fn queue_keep_alive(&mut self, procedure: i32, origin: Origin) -> Outcome<()> {
        if self.outgoing.iter().any(|packet| packet.origin == origin) {
            return Ok(());
        }
        let header = Header {
            program: KEEPALIVE_PROGRAM,
            version: PROTOCOL_VERSION,
            procedure,
            kind: Kind::Message,
            serial: 0,
            status: Status::Ok,
        };
        let bytes = packet::encode(&header, &[]).map_err(|cause| violation(cause.to_string()))?;
        let half_sent = self
            .outgoing
            .front()
            .is_some_and(|packet| packet.written > 0);
        self.outgoing.insert(
            usize::from(half_sent),
            Outgoing {
                bytes,
                written: 0,
                origin,
            },
        );
        Ok(())
    }

    fn admit(&mut self) {
        while self.calls.len() - self.backlog.len() < MAX_IN_FLIGHT
            && let Some(packet) = self.backlog.pop_front()
        {
            self.outgoing.push_back(packet);
        }
    }

    fn write(&mut self) -> Outcome<()> {
        while let Some(packet) = self.outgoing.front_mut() {
            match socket::send(&self.socket, &packet.bytes[packet.written..]) {
                Ok(count) => packet.written += count,
                Err(Errno::AGAIN) => return Ok(()),
                Err(Errno::INTR) => continue,
                Err(cause) => return Err(socket_failure(cause)),
            }
            if packet.written == packet.bytes.len() {
                self.outgoing.pop_front();
            }
        }
        Ok(())
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.calls
            .values()
            .filter_map(|pending| pending.waiter.as_ref())
            .map(|waiter| waiter.limit.deadline)
            .chain(self.keep_alive.iter().map(|keep_alive| keep_alive.next))
            .min()
    }

    fn wait(&mut self) -> Outcome<bool> {
        let timeout = self
            .next_deadline()
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .map(|left| left.min(LONGEST_SLEEP))
            .map(|left| Timespec::try_from(left).map_err(|_| CloseReason::Socket(Errno::INVAL)))
            .transpose()?;
        let mut interest = PollFlags::IN;
        if !self.outgoing.is_empty() {
            interest |= PollFlags::OUT;
        }
        let mut watched = [
            PollFd::new(&self.socket, interest),
            PollFd::new(&self.wakeups, PollFlags::IN),
        ];
        match rustix::event::poll(&mut watched, timeout.as_ref()) {
            Ok(_) => {}
            Err(Errno::INTR) => return Ok(false),
            Err(cause) => return Err(CloseReason::Socket(cause)),
        }
        let readable = watched[0]
            .revents()
            .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL);
        if !watched[1].revents().is_empty() {
            self.drain_wakeups()?;
        }
        Ok(readable)
    }

    fn drain_wakeups(&mut self) -> Outcome<()> {
        let mut bytes = [0; 64];
        loop {
            match self.wakeups.read(&mut bytes) {
                Ok(0) => return Err(CloseReason::Requested),
                Ok(_) => {}
                Err(error) => match error.kind() {
                    ErrorKind::WouldBlock => return Ok(()),
                    ErrorKind::Interrupted => {}
                    _ => {
                        return Err(CloseReason::Socket(
                            Errno::from_io_error(&error).unwrap_or(Errno::IO),
                        ));
                    }
                },
            }
        }
    }

    fn read(&mut self) -> Outcome<()> {
        let mut budget = READ_BUDGET;
        while budget > 0 {
            let wanted = self.assembler.wanted().min(self.scratch.len());
            let count = match rustix::io::read(&self.socket, &mut self.scratch[..wanted]) {
                Ok(0) => return Err(CloseReason::PeerClosed),
                Ok(count) => count,
                Err(Errno::AGAIN) => return Ok(()),
                Err(Errno::INTR) => continue,
                Err(cause) => return Err(socket_failure(cause)),
            };
            budget = budget.saturating_sub(count);
            if let Some(keep_alive) = &mut self.keep_alive {
                keep_alive.unanswered = 0;
                keep_alive.next = Instant::now() + keep_alive.interval;
            }
            let packet = self
                .assembler
                .push(&self.scratch[..count])
                .map_err(|cause| violation(format!("bad packet: {cause}")))?;
            if let Some(packet) = packet {
                self.dispatch(packet)?;
            }
        }
        Ok(())
    }

    fn dispatch(&mut self, packet: Incoming) -> Outcome<()> {
        let header = packet.header;
        if header.version != PROTOCOL_VERSION {
            return Err(violation(format!("protocol version {}", header.version)));
        }
        match header.kind {
            Kind::Message
                if (header.program, header.procedure) == (KEEPALIVE_PROGRAM, KEEPALIVE_PING) =>
            {
                self.queue_keep_alive(KEEPALIVE_PONG, Origin::Pong)
            }
            Kind::Message => Ok(()),
            Kind::Reply => self.receive_reply(packet),
            Kind::Call => Err(violation("the daemon sent a call")),
        }
    }

    fn receive_reply(&mut self, packet: Incoming) -> Outcome<()> {
        let header = packet.header;
        let serial = header.serial;
        let queued = self
            .backlog
            .iter()
            .chain(&self.outgoing)
            .any(|packet| packet.origin == Origin::Call(serial));
        let Some(pending) = self.calls.get(&serial).filter(|_| !queued) else {
            return Err(violation(format!("answer to an unknown call {serial}")));
        };
        let procedure = pending.procedure;
        if (header.program, header.procedure) != (procedure.program, procedure.number) {
            return Err(violation(format!(
                "answer from {:#x}:{} to a call of {:#x}:{}",
                header.program, header.procedure, procedure.program, procedure.number
            )));
        }
        let Some(mut waiter) = self
            .calls
            .remove(&serial)
            .and_then(|pending| pending.waiter)
        else {
            return Ok(());
        };
        let operation = procedure.name;
        waiter.settle(match header.status {
            Status::Ok => Ok(packet.payload),
            Status::Error => Err(match RemoteError::decode(&packet.payload) {
                Ok(error) => Error::Remote { operation, error },
                Err(cause) => Error::InvalidReply { operation, cause },
            }),
        });
        Ok(())
    }

    fn close(&mut self, reason: &CloseReason) {
        self.closed.get_or_init(|| reason.clone());
        while let Some((serial, pending)) = self.calls.pop_first() {
            let delivery = self.withdraw(serial);
            if let Some(mut waiter) = pending.waiter {
                waiter.lose(reason, delivery);
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close(&CloseReason::Crashed);
    }
}

fn violation(text: impl Into<String>) -> CloseReason {
    CloseReason::Protocol(text.into())
}

fn socket_failure(cause: Errno) -> CloseReason {
    match cause {
        Errno::PIPE | Errno::CONNRESET => CloseReason::PeerClosed,
        other => CloseReason::Socket(other),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{channel, sync_channel};
    use std::thread;

    use super::*;
    use crate::procedure::CONNECT_GET_VERSION;

    #[test]
    fn a_thread_that_panics_ends_every_wait_and_says_what_was_sent() {
        let (socket, _peer) = UnixStream::pair().unwrap();
        let (_waker, wakeups) = UnixStream::pair().unwrap();
        let (commands, queue) = channel();
        let closed = Arc::new(OnceLock::new());
        let mut session = Session::new(socket.into(), wakeups, queue, Arc::clone(&closed));
        let ask = || {
            let (answer, outcome) = sync_channel(1);
            let request = CallRequest {
                procedure: CONNECT_GET_VERSION,
                payload: Vec::new(),
                limit: Limit::starting_now(Duration::from_secs(60)),
                answer,
            };
            commands.send(Command::Call(request)).unwrap();
            outcome
        };
        let accepted = [(); MAX_IN_FLIGHT + 1].map(|()| ask());
        session.accept_commands().unwrap();
        session.admit();
        session.write().unwrap();
        let unseen = ask();
        let half_settled = session.calls.remove(&1).unwrap();
        let thread = thread::spawn(move || {
            let _session = session;
            let _half_settled = half_settled;
            panic!("the thread fails on purpose");
        });
        assert!(thread.join().is_err());
        let deliveries = accepted.map(|outcome| match outcome.recv().unwrap() {
            Err(Error::ConnectionLost {
                reason: CloseReason::Crashed,
                delivery,
                ..
            }) => delivery,
            other => panic!("{other:?}"),
        });
        let mut expected = [Delivery::Unknown; MAX_IN_FLIGHT + 1];
        expected[MAX_IN_FLIGHT] = Delivery::NotSent;
        assert_eq!(deliveries, expected);
        assert!(unseen.recv().is_err());
        assert_eq!(closed.get(), Some(&CloseReason::Crashed));
    }
}
