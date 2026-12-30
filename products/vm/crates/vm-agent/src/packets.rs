use keel::prelude::*;

use crate::neighbours::{Answer, Question};
use crate::ops::net::Neighbours;

pub(crate) struct PacketSockets;

#[cfg(target_os = "linux")]
impl Neighbours for PacketSockets {
    fn ask(&self, questions: &[Question]) -> Result<Vec<Answer>, AgentOpError> {
        linux::ask(questions)
    }
}

#[cfg(not(target_os = "linux"))]
impl Neighbours for PacketSockets {
    fn ask(&self, _: &[Question]) -> Result<Vec<Answer>, AgentOpError> {
        Err(AgentOpError::new(
            crate::errors::UNAVAILABLE,
            "asking the neighbours is a Linux operation; this build refuses it",
        ))
    }
}

#[cfg(target_os = "linux")]
pub(crate) mod linux {
    use std::collections::BTreeSet;
    use std::os::fd::{AsFd, AsRawFd, OwnedFd};
    use std::time::{Duration, Instant};

    use keel::prelude::*;
    use nix::errno::Errno;
    use nix::ifaddrs::getifaddrs;
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use nix::sys::socket::{
        AddressFamily, MsgFlags, SockFlag, SockProtocol, SockType, bind, recv, send, setsockopt,
        socket, sockopt,
    };

    use crate::errors::{IO, UNAVAILABLE};
    use crate::frames::{answer, probe};
    use crate::neighbours::{Answer, Question};
    use crate::pairs::{Pair, apart};

    const LISTENING: Duration = Duration::from_millis(1000);
    const ROUNDS: u32 = 3;
    const PAUSE: Duration = Duration::from_millis(300);
    const FRAME: usize = 128;
    const FRAMES_AT_ONCE: usize = 256;
    const ANSWERS_LIMIT: usize = 4096;
    const BUFFER: usize = 4 * 1024 * 1024;

    struct Line<'a> {
        pair: &'a Pair<'a>,
        socket: OwnedFd,
        probes: Vec<Vec<u8>>,
    }

    pub(super) fn ask(questions: &[Question]) -> Result<Vec<Answer>, AgentOpError> {
        apart(&Pair::for_all(questions), converse)
    }

    fn converse(pairs: &[Pair<'_>]) -> Result<Vec<Answer>, AgentOpError> {
        let lines: Vec<Line<'_>> = pairs.iter().map(Line::open).collect::<Result<_, _>>()?;
        for line in &lines {
            line.forget_what_came_before_it_was_bound()?;
        }
        let mut answers = BTreeSet::new();
        let begun = Instant::now();
        let mut sent = 0;
        loop {
            let now = begun.elapsed();
            if now >= LISTENING || answers.len() >= ANSWERS_LIMIT {
                return Ok(answers.into_iter().collect());
            }
            if sent < ROUNDS && now >= PAUSE * sent {
                for line in &lines {
                    line.ask()?;
                }
                sent += 1;
            }
            let next = if sent < ROUNDS {
                PAUSE * sent
            } else {
                LISTENING
            };
            wait(&lines, next.saturating_sub(now))?;
            for line in &lines {
                line.hear(&mut answers)?;
            }
        }
    }

    impl<'a> Line<'a> {
        fn open(pair: &'a Pair<'a>) -> Result<Self, AgentOpError> {
            let asked = pair.asked.iter();
            Ok(Self {
                pair,
                socket: listening(&pair.end)?,
                probes: asked.map(|address| probe(pair.mac, *address)).collect(),
            })
        }

        fn ask(&self) -> Result<(), AgentOpError> {
            for frame in &self.probes {
                send(self.socket.as_raw_fd(), frame, MsgFlags::empty())
                    .map_err(|errno| failed(&self.pair.end, errno))?;
            }
            Ok(())
        }

        fn forget_what_came_before_it_was_bound(&self) -> Result<(), AgentOpError> {
            self.hear(&mut BTreeSet::new())
        }

        fn hear(&self, answers: &mut BTreeSet<Answer>) -> Result<(), AgentOpError> {
            let mut frame = [0; FRAME];
            for _ in 0..FRAMES_AT_ONCE {
                let read = recv(self.socket.as_raw_fd(), &mut frame, MsgFlags::MSG_DONTWAIT);
                let read = match read {
                    Ok(read) => read,
                    Err(Errno::EAGAIN) => return Ok(()),
                    Err(Errno::EINTR) => continue,
                    Err(errno) => return Err(failed(&self.pair.end, errno)),
                };
                let heard = frame
                    .get(..read)
                    .and_then(|frame| answer(self.pair.mac, frame));
                answers.extend(heard.filter(|heard| self.pair.asked.contains(&heard.address)));
            }
            Ok(())
        }
    }

    pub(crate) fn listening(interface: &str) -> Result<OwnedFd, AgentOpError> {
        let failed = |errno| failed(interface, errno);
        let link = getifaddrs()
            .map_err(failed)?
            .filter(|found| found.interface_name == interface)
            .find_map(|found| found.address?.as_link_addr().copied())
            .ok_or_else(|| failed(Errno::ENODEV))?;
        let socket = socket(
            AddressFamily::Packet,
            SockType::Raw,
            SockFlag::SOCK_CLOEXEC,
            SockProtocol::EthAll,
        )
        .map_err(failed)?;
        bind(socket.as_raw_fd(), &link).map_err(failed)?;
        setsockopt(&socket, sockopt::RcvBufForce, &BUFFER).map_err(failed)?;
        Ok(socket)
    }

    fn wait(lines: &[Line<'_>], limit: Duration) -> Result<(), AgentOpError> {
        let mut sockets: Vec<PollFd<'_>> = lines
            .iter()
            .map(|line| PollFd::new(line.socket.as_fd(), PollFlags::POLLIN))
            .collect();
        let limit = PollTimeout::try_from(limit + Duration::from_millis(1))
            .map_err(|error| AgentOpError::new(IO, error.to_string()))?;
        match poll(&mut sockets, limit) {
            Ok(_) | Err(Errno::EINTR) => Ok(()),
            Err(errno) => Err(AgentOpError::new(
                IO,
                format!("waiting for answers: {errno}"),
            )),
        }
    }

    fn failed(interface: &str, errno: Errno) -> AgentOpError {
        match errno {
            Errno::ENETDOWN | Errno::ENODEV | Errno::ENXIO => {
                AgentOpError::new(UNAVAILABLE, format!("the interface {interface} is not up"))
            }
            _ => AgentOpError::new(IO, format!("asking on the interface {interface}: {errno}")),
        }
    }
}
