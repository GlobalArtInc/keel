use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::auth::RegistryAuth;
use crate::error::Error;
use crate::path::Path;
use crate::wire::{Patience, Timeouts, Wire};

pub(crate) const ANSWER_LIMIT: usize = 16 * 1024 * 1024;
pub(crate) const INSPECT_LIMIT: usize = 4 * 1024 * 1024;
const REFUSAL_LIMIT: usize = 64 * 1024;
const HEAD_LIMIT: usize = 64 * 1024;
const HEAD_FIELDS: usize = 100;
const CHUNK_LINE_LIMIT: usize = 1024;

pub(crate) struct Request<'a> {
    pub(crate) method: &'static str,
    pub(crate) path: Path,
    pub(crate) body: Option<&'a Value>,
    pub(crate) auth: Option<&'a RegistryAuth>,
    pub(crate) upgrade: bool,
}

impl<'a> Request<'a> {
    fn new(method: &'static str, path: Path) -> Self {
        Self {
            method,
            path,
            body: None,
            auth: None,
            upgrade: false,
        }
    }

    pub(crate) fn get(path: Path) -> Self {
        Self::new("GET", path)
    }

    pub(crate) fn post(path: Path) -> Self {
        Self::new("POST", path)
    }

    pub(crate) fn delete(path: Path) -> Self {
        Self::new("DELETE", path)
    }

    pub(crate) fn with(mut self, body: &'a Value) -> Self {
        self.body = Some(body);
        self
    }

    fn bytes(&self) -> Result<Vec<u8>, Error> {
        let mut head = format!(
            "{} {} HTTP/1.1\r\nHost: localhost\r\n",
            self.method, self.path
        );
        head.push_str(if self.upgrade {
            "Connection: Upgrade\r\nUpgrade: tcp\r\n"
        } else {
            "Connection: close\r\n"
        });
        if let Some(auth) = self.auth {
            head.push_str("X-Registry-Auth: ");
            head.push_str(&auth.header());
            head.push_str("\r\n");
        }
        let body = match self.body {
            Some(body) => {
                head.push_str("Content-Type: application/json\r\n");
                serde_json::to_vec(body).map_err(|_| Error::Invalid("the body"))?
            }
            None => Vec::new(),
        };
        if self.method != "GET" {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(&body);
        Ok(bytes)
    }
}

pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) body: Body,
}

pub(crate) fn exchange(
    socket: &std::path::Path,
    request: &Request<'_>,
    patience: Patience,
    within: Timeouts,
) -> Result<Answer, Error> {
    let bytes = request.bytes()?;
    let deadline = Instant::now().checked_add(within.write);
    let mut wire = Wire::open(socket, deadline)?;
    wire.send(&bytes, deadline)?;
    wire.expect(Patience::WholeAnswer, within.read);
    let head = Head::read(&mut wire)?;
    let accepted = match head.status {
        200..=299 | 304 => true,
        101 => request.upgrade,
        _ => false,
    };
    if accepted {
        if !matches!(patience, Patience::WholeAnswer) {
            wire.expect(patience, within.read);
        }
        let body = Body::new(wire, &head);
        return Ok(Answer {
            status: head.status,
            body,
        });
    }
    if head.status < 200 {
        return Err(Error::unread("the engine switched the protocol unasked"));
    }
    let body = Body::new(wire, &head);
    let secrets = request.auth.map(RegistryAuth::secrets).unwrap_or_default();
    Err(Error::from_status(head.status, &body.beginning(), &secrets))
}

struct Head {
    status: u16,
    framing: Framing,
}

#[derive(Clone, Copy)]
enum Framing {
    Length(u64),
    ChunkSize,
    ChunkData(u64),
    ChunkEnd,
    UntilClose,
    Done,
}

impl Head {
    fn read(wire: &mut Wire) -> Result<Self, Error> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let ready = wire.fill()?;
            if ready == 0 {
                return Err(Error::unread("the connection closed before the answer"));
            }
            let mut taken = 0;
            for byte in wire.bytes(ready) {
                head.push(*byte);
                taken += 1;
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            wire.consume(taken);
            if head.len() > HEAD_LIMIT {
                return Err(Error::TooLarge { limit: HEAD_LIMIT });
            }
        }
        Self::parse(&head)
    }

    fn parse(head: &[u8]) -> Result<Self, Error> {
        const MALFORMED: &str = "the head of the answer is not HTTP";
        let mut fields = [httparse::EMPTY_HEADER; HEAD_FIELDS];
        let mut response = httparse::Response::new(&mut fields);
        match response.parse(head) {
            Ok(httparse::Status::Complete(length)) if length == head.len() => {}
            Err(httparse::Error::TooManyHeaders) => {
                return Err(Error::unread("the answer has too many header fields"));
            }
            _ => return Err(Error::unread(MALFORMED)),
        }
        let status = response.code.ok_or(Error::unread(MALFORMED))?;
        Ok(Self {
            status,
            framing: framing(status, response.headers)?,
        })
    }
}

fn framing(status: u16, fields: &[httparse::Header<'_>]) -> Result<Framing, Error> {
    let mut length = None;
    let mut chunked = false;
    for field in fields {
        if field.name.eq_ignore_ascii_case("content-length") {
            let value = decimal(field.value).ok_or(Error::unread("a malformed Content-Length"))?;
            if length.replace(value).is_some() {
                return Err(Error::unread("more than one Content-Length"));
            }
        } else if field.name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !field.value.eq_ignore_ascii_case(b"chunked") {
                return Err(Error::unread("an unknown Transfer-Encoding"));
            }
            chunked = true;
        }
    }
    match (chunked, length) {
        (true, Some(_)) => Err(Error::unread(
            "both Content-Length and Transfer-Encoding in one answer",
        )),
        _ if matches!(status, 204 | 304) => Ok(Framing::Done),
        (true, None) => Ok(Framing::ChunkSize),
        (false, Some(length)) => Ok(Framing::Length(length)),
        (false, None) => Ok(Framing::UntilClose),
    }
}

fn decimal(value: &[u8]) -> Option<u64> {
    let digits = !value.is_empty() && value.iter().all(u8::is_ascii_digit);
    digits.then(|| std::str::from_utf8(value).ok()?.parse().ok())?
}

pub(crate) struct Body {
    wire: Wire,
    framing: Framing,
    line: Vec<u8>,
}

impl Body {
    fn new(wire: Wire, head: &Head) -> Self {
        Self {
            wire,
            framing: head.framing,
            line: Vec::new(),
        }
    }

    pub(crate) fn fill(&mut self) -> Result<usize, Error> {
        const CUT: &str = "the answer was cut short";
        loop {
            match self.framing {
                Framing::Done | Framing::Length(0) => return Ok(0),
                Framing::UntilClose => return self.wire.fill(),
                Framing::ChunkData(0) => self.framing = Framing::ChunkEnd,
                Framing::Length(rest) | Framing::ChunkData(rest) => {
                    let ready = self.wire.fill()?;
                    if ready == 0 {
                        return Err(Error::unread(CUT));
                    }
                    return Ok(usize::try_from(rest).unwrap_or(usize::MAX).min(ready));
                }
                Framing::ChunkEnd => {
                    if !self.chunk_line(CUT)?.is_empty() {
                        return Err(Error::unread("a chunk is longer than it says"));
                    }
                    self.framing = Framing::ChunkSize;
                }
                Framing::ChunkSize => {
                    let line = self.chunk_line(CUT)?;
                    self.framing = match chunk_size(&line) {
                        Some(0) => Framing::Done,
                        Some(size) => Framing::ChunkData(size),
                        None => return Err(Error::unread("a malformed chunk size")),
                    };
                }
            }
        }
    }

    pub(crate) fn listener(&self) -> Result<Option<u32>, Error> {
        self.wire.listener()
    }

    pub(crate) fn allow(&mut self, time: Duration) {
        self.wire.expect(Patience::WholeAnswer, time);
    }

    pub(crate) fn bytes(&self, count: usize) -> &[u8] {
        self.wire.bytes(count)
    }

    pub(crate) fn consume(&mut self, count: usize) {
        self.wire.consume(count);
        if let Framing::Length(rest) | Framing::ChunkData(rest) = &mut self.framing {
            *rest = rest.saturating_sub(count as u64);
        }
    }

    fn chunk_line(&mut self, cut: &'static str) -> Result<Vec<u8>, Error> {
        loop {
            let ready = self.wire.fill()?;
            if ready == 0 {
                return Err(Error::unread(cut));
            }
            let bytes = self.wire.bytes(ready);
            let end = bytes.iter().position(|byte| *byte == b'\n');
            let taken = end.map_or(ready, |end| end + 1);
            self.line.extend_from_slice(&bytes[..taken]);
            self.wire.consume(taken);
            if self.line.len() > CHUNK_LINE_LIMIT {
                return Err(Error::unread("a malformed chunk"));
            }
            if end.is_some() {
                let mut line = std::mem::take(&mut self.line);
                line.truncate(line.len() - 1);
                if line.pop() != Some(b'\r') {
                    return Err(Error::unread("a malformed chunk"));
                }
                return Ok(line);
            }
        }
    }

    pub(crate) fn collect(mut self, limit: usize) -> Result<Vec<u8>, Error> {
        if matches!(self.framing, Framing::Length(length) if length > limit as u64) {
            return Err(Error::TooLarge { limit });
        }
        let mut collected = Vec::new();
        loop {
            let ready = self.fill()?;
            if ready == 0 {
                return Ok(collected);
            }
            if collected.len() + ready > limit {
                return Err(Error::TooLarge { limit });
            }
            collected.extend_from_slice(self.bytes(ready));
            self.consume(ready);
        }
    }

    pub(crate) fn json<T: DeserializeOwned>(self, limit: usize) -> Result<T, Error> {
        serde_json::from_slice(&self.collect(limit)?)
            .map_err(|_| Error::unread("the answer is not the JSON the call returns"))
    }

    fn beginning(mut self) -> Vec<u8> {
        let mut beginning = Vec::new();
        while beginning.len() < REFUSAL_LIMIT {
            match self.fill() {
                Ok(0) | Err(_) => break,
                Ok(ready) => {
                    beginning.extend_from_slice(self.bytes(ready));
                    self.consume(ready);
                }
            }
        }
        beginning
    }

    pub(crate) fn into_raw(self) -> Result<Wire, Error> {
        match self.framing {
            Framing::UntilClose => Ok(self.wire),
            _ => Err(Error::unread("the engine did not hand over a raw stream")),
        }
    }
}

fn chunk_size(line: &[u8]) -> Option<u64> {
    let digits = line.split(|byte| *byte == b';').next()?.trim_ascii_end();
    let valid = !digits.is_empty() && digits.iter().all(u8::is_ascii_hexdigit);
    valid.then(|| u64::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok())?
}
