use std::io::{self, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::PathBuf;

use async_trait::async_trait;
use rustix::cmsg_space;
use rustix::net::sockopt::socket_type;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SocketType, recvmsg,
};
use tokio::io::Interest;
use tokio::net::UnixStream;

use super::Wire;
use crate::message::LINE_LIMIT;

const CHUNK: usize = 4096;

#[async_trait]
pub trait Agent: Send + Sync + 'static {
    async fn connect(&self) -> io::Result<Box<dyn AgentWire>>;
}

#[async_trait]
pub trait AgentWire: Wire {
    async fn answer(self: Box<Self>) -> io::Result<Answer>;
}

pub struct Answer {
    pub line: Vec<u8>,
    pub stream: Option<Box<dyn Wire>>,
}

#[derive(Clone, Debug)]
pub struct AgentSocket(PathBuf);

impl AgentSocket {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }
}

#[async_trait]
impl Agent for AgentSocket {
    async fn connect(&self) -> io::Result<Box<dyn AgentWire>> {
        Ok(Box::new(UnixStream::connect(&self.0).await?))
    }
}

#[async_trait]
impl AgentWire for UnixStream {
    async fn answer(self: Box<Self>) -> io::Result<Answer> {
        let mut line = Vec::new();
        let mut handed = None;
        loop {
            self.readable().await?;
            let mut chunk = [0; CHUNK];
            let received = self.try_io(Interest::READABLE, || receive(&self, &mut chunk));
            let (read, descriptors) = match received {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                received => received?,
            };
            for descriptor in descriptors {
                if handed.replace(descriptor).is_some() {
                    return Err(wrong("the agent handed over more than one descriptor"));
                }
            }
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            line.extend_from_slice(&chunk[..read]);
            if line.len() > LINE_LIMIT + 1 {
                return Err(wrong("the answer of the agent is too long"));
            }
            match chunk[..read].iter().position(|byte| *byte == b'\n') {
                Some(end) if end + 1 == read => break,
                Some(_) => return Err(wrong("the agent said more than one line")),
                None => {}
            }
        }
        Ok(Answer {
            line,
            stream: handed.map(adopted).transpose()?,
        })
    }
}

fn receive(socket: &UnixStream, chunk: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(2))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let received = recvmsg(
        socket,
        &mut [IoSliceMut::new(chunk)],
        &mut control,
        receive_flags(),
    )?;
    let mut descriptors = Vec::new();
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(handed) = message {
            descriptors.extend(handed);
        }
    }
    for descriptor in &descriptors {
        close_on_exec(descriptor)?;
    }
    if received.flags.contains(ReturnFlags::CTRUNC) {
        return Err(wrong("the agent handed over more than it may"));
    }
    Ok((received.bytes, descriptors))
}

#[cfg(target_os = "linux")]
fn receive_flags() -> RecvFlags {
    RecvFlags::CMSG_CLOEXEC
}

#[cfg(not(target_os = "linux"))]
fn receive_flags() -> RecvFlags {
    RecvFlags::empty()
}

#[cfg(target_os = "linux")]
fn close_on_exec(_descriptor: &OwnedFd) -> io::Result<()> {
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn close_on_exec(descriptor: &OwnedFd) -> io::Result<()> {
    rustix::io::fcntl_setfd(descriptor, rustix::io::FdFlags::CLOEXEC)?;
    Ok(())
}

fn adopted(descriptor: OwnedFd) -> io::Result<Box<dyn Wire>> {
    if socket_type(&descriptor)? != SocketType::STREAM {
        return Err(wrong("the agent handed over something else than a stream"));
    }
    let stream = StdUnixStream::from(descriptor);
    stream.set_nonblocking(true)?;
    Ok(Box::new(UnixStream::from_std(stream)?))
}

fn wrong(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::{IoSlice, Write};
    use std::net::UdpSocket;
    use std::os::fd::{AsFd, BorrowedFd};

    use rustix::io::{FdFlags, fcntl_getfd};
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

    use super::*;

    pub(crate) fn hand_over(to: &StdUnixStream, line: &[u8], descriptors: &[BorrowedFd<'_>]) {
        let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(4))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(descriptors)));
        let sent = sendmsg(to, &[IoSlice::new(line)], &mut control, SendFlags::empty());
        assert_eq!(sent.unwrap(), line.len());
    }

    fn pair() -> (StdUnixStream, UnixStream) {
        let (agent, node) = StdUnixStream::pair().unwrap();
        node.set_nonblocking(true).unwrap();
        (agent, UnixStream::from_std(node).unwrap())
    }

    #[tokio::test]
    async fn one_descriptor_comes_with_one_line_and_does_not_outlive_an_exec() {
        let (kept, handed) = StdUnixStream::pair().unwrap();
        let (mut agent, node) = pair();
        hand_over(&agent, b"{\"ok\":", &[handed.as_fd()]);
        node.readable().await.unwrap();
        let mut chunk = [0; 16];
        let (read, descriptors) = receive(&node, &mut chunk).unwrap();
        assert_eq!((&chunk[..read], descriptors.len()), (&b"{\"ok\":"[..], 1));
        let flags = fcntl_getfd(&descriptors[0]).unwrap();
        assert!(flags.contains(FdFlags::CLOEXEC));

        hand_over(&agent, b"{\"ok\":", &[handed.as_fd()]);
        let answer = tokio::spawn(Box::new(node).answer());
        tokio::task::yield_now().await;
        agent.write_all(b"true}\n").unwrap();
        let answer = answer.await.unwrap().unwrap();
        assert_eq!(answer.line, b"{\"ok\":true}\n");
        assert!(answer.stream.is_some());

        let (mut agent, node) = pair();
        let longest = [vec![b'a'; LINE_LIMIT], b"\n".to_vec()].concat();
        let writing = std::thread::spawn(move || agent.write_all(&longest).unwrap());
        let answer = Box::new(node).answer().await.unwrap();
        assert_eq!(answer.line.len(), LINE_LIMIT + 1);
        assert!(answer.stream.is_none());
        writing.join().unwrap();
        drop(kept);
    }

    #[tokio::test]
    async fn anything_but_one_line_with_one_stream_at_most_is_an_error() {
        let (one, other) = StdUnixStream::pair().unwrap();
        let datagrams = UdpSocket::bind("127.0.0.1:0").unwrap();
        let long = [vec![b'a'; LINE_LIMIT + 1], b"\n".to_vec()].concat();
        for (line, descriptors) in [
            (&b"{}\n"[..], vec![one.as_fd(), other.as_fd()]),
            (b"{}\n", vec![one.as_fd(); 4]),
            (b"{}\n", vec![datagrams.as_fd()]),
            (b"{}\n{}\n", vec![]),
            (b"{}", vec![]),
            (b"", vec![]),
            (&long, vec![]),
        ] {
            let (mut agent, node) = pair();
            let (first, rest) = line.split_at(line.len().min(8));
            if descriptors.is_empty() {
                agent.write_all(first).unwrap();
            } else {
                hand_over(&agent, first, &descriptors);
            }
            let rest = rest.to_vec();
            let writing = std::thread::spawn(move || {
                let _ = agent.write_all(&rest);
            });
            let answer = Box::new(node).answer().await;
            assert!(answer.is_err(), "{:?} {}", line.len(), descriptors.len());
            writing.join().unwrap();
        }
    }
}
