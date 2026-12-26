use std::time::{Duration, SystemTime};

use crate::decode::unix_time;
use crate::error::{Error, plain};
use crate::http::Body;
use crate::path::Path;

const FRAME_LIMIT: usize = 1024 * 1024;
const LINE_LIMIT: usize = 16 * 1024;
const FRAME_HEAD: usize = 8;
const UNFRAMED_RECORD: usize = 16 * 1024;
const LONGEST_STAMP: usize = "2026-12-25T18:25:05.116066785+01:00 ".len();

#[derive(Clone, Debug, Default)]
pub struct LogQuery {
    pub since: Option<SystemTime>,
    pub until: Option<SystemTime>,
    pub tail: Option<u32>,
    pub follow: bool,
    pub timestamps: bool,
}

pub(crate) fn path(path: Path, query: &LogQuery) -> Result<Path, Error> {
    let mut path = path
        .flag("stdout", true)?
        .flag("stderr", true)?
        .flag("follow", query.follow)?
        .flag("timestamps", query.timestamps)?;
    if let Some(since) = query.since {
        path = path.query("since", &unix_time("the start of the log", since)?)?;
    }
    if let Some(until) = query.until {
        path = path.query("until", &unix_time("the end of the log", until)?)?;
    }
    match query.tail {
        Some(lines) => path.query("tail", &lines.to_string()),
        None => path.query("tail", "all"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogStream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub stream: LogStream,
    pub text: String,
    pub cut: bool,
    pub continued: bool,
}

#[derive(Clone, Copy)]
enum Channel {
    Of(LogStream),
    EngineFailure,
}

#[derive(Default)]
struct Unfinished {
    bytes: Vec<u8>,
    continued: bool,
}

impl Unfinished {
    fn push(&mut self, bytes: &[u8]) -> usize {
        let taken = bytes.len().min(LINE_LIMIT.saturating_sub(self.bytes.len()));
        self.bytes.extend_from_slice(&bytes[..taken]);
        taken
    }

    fn is_full(&self) -> bool {
        self.bytes.len() >= LINE_LIMIT
    }

    fn is_begun(&self) -> bool {
        self.continued || !self.bytes.is_empty()
    }

    fn finish(&mut self, stream: LogStream, cut: bool) -> LogLine {
        let mut bytes = std::mem::take(&mut self.bytes);
        if cut {
            self.bytes = bytes.split_off(whole_characters(&bytes).len());
        }
        LogLine {
            stream,
            text: String::from_utf8_lossy(&bytes).into_owned(),
            cut,
            continued: std::mem::replace(&mut self.continued, cut),
        }
    }
}

fn whole_characters(bytes: &[u8]) -> &[u8] {
    for back in 1..=bytes.len().min(3) {
        let start = bytes.len() - back;
        let width = match bytes[start] {
            0x80..=0xbf => continue,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xff => 4,
            _ => 1,
        };
        return if width > back { &bytes[..start] } else { bytes };
    }
    bytes
}

fn is_stamp(bytes: &[u8]) -> bool {
    let shaped = |bytes: &[u8], shape: &[u8]| {
        bytes.len() == shape.len()
            && bytes
                .iter()
                .zip(shape)
                .all(|(byte, expected)| match expected {
                    b'0' => byte.is_ascii_digit(),
                    expected => byte == expected,
                })
    };
    let Some((moment, rest)) = bytes.split_at_checked("0000-00-00T00:00:00".len()) else {
        return false;
    };
    let fraction = match rest.strip_prefix(b".") {
        Some(rest) => rest.iter().take_while(|byte| byte.is_ascii_digit()).count() + 1,
        None => 0,
    };
    let zone = &rest[fraction..];
    shaped(moment, b"0000-00-00T00:00:00")
        && fraction != 1
        && [b"Z ".as_slice(), b"+00:00 ", b"-00:00 "]
            .iter()
            .any(|shape| shaped(zone, shape))
}

pub(crate) struct Shape {
    pub(crate) framed: bool,
    pub(crate) tty: bool,
    pub(crate) stamped: bool,
}

pub struct Logs {
    body: Body,
    shape: Shape,
    patience: Duration,
    before_stamp: bool,
    stamp: Vec<u8>,
    record: usize,
    head: Vec<u8>,
    channel: Channel,
    rest: usize,
    stdout: Unfinished,
    stderr: Unfinished,
    failure: Unfinished,
    broken: Option<Error>,
}

impl Logs {
    pub(crate) fn new(body: Body, shape: Shape, patience: Duration) -> Self {
        Self {
            body,
            before_stamp: shape.stamped,
            shape,
            patience,
            stamp: Vec::new(),
            record: 0,
            head: Vec::with_capacity(FRAME_HEAD),
            channel: Channel::Of(LogStream::Stdout),
            rest: 0,
            stdout: Unfinished::default(),
            stderr: Unfinished::default(),
            failure: Unfinished::default(),
            broken: None,
        }
    }

    pub fn next_line(&mut self) -> Result<Option<LogLine>, Error> {
        if let Some(error) = &self.broken {
            return Err(error.clone());
        }
        self.body.allow(self.patience);
        let line = self.read_line();
        if let Err(error) = &line
            && !matches!(error, Error::Timeout { .. })
        {
            self.broken = Some(error.clone());
        }
        line
    }

    fn read_line(&mut self) -> Result<Option<LogLine>, Error> {
        loop {
            if self.shape.framed && !self.next_frame()? {
                return Ok(self.last_line());
            }
            let ready = self.body.fill()?;
            if ready == 0 {
                if !self.shape.framed {
                    self.take_stamp();
                    return Ok(self.last_line());
                }
                return Err(Error::unread("the log was cut inside a frame"));
            }
            let ready = if self.shape.framed {
                ready.min(self.rest)
            } else if self.shape.stamped {
                ready.min(UNFRAMED_RECORD - self.record)
            } else {
                ready
            };
            if self.before_stamp && matches!(self.channel, Channel::Of(_)) {
                self.read_stamp(ready);
                continue;
            }
            let bytes = self.body.bytes(ready);
            let end = bytes.iter().position(|byte| *byte == b'\n');
            let line = match self.channel {
                Channel::Of(LogStream::Stdout) => &mut self.stdout,
                Channel::Of(LogStream::Stderr) => &mut self.stderr,
                Channel::EngineFailure => &mut self.failure,
            };
            let pushed = line.push(&bytes[..end.unwrap_or(ready)]);
            let ended = end == Some(pushed);
            let full = line.is_full() && !ended;
            let taken = pushed + usize::from(ended);
            self.body.consume(taken);
            if self.shape.framed {
                self.rest -= taken;
            } else if self.shape.stamped {
                self.record = if ended { 0 } else { self.record + taken };
                if ended || self.record == UNFRAMED_RECORD {
                    self.before_stamp = true;
                    self.record = 0;
                }
            }
            match self.channel {
                Channel::Of(stream) if ended || full => {
                    let line = line.finish(stream, full);
                    return Ok(Some(if self.shape.tty {
                        without_return(line)
                    } else {
                        line
                    }));
                }
                Channel::EngineFailure if ended || full || self.rest == 0 => {
                    return Err(Error::Refused {
                        status: 200,
                        message: plain(&String::from_utf8_lossy(&self.failure.bytes)),
                    });
                }
                _ => {}
            }
        }
    }

    fn read_stamp(&mut self, ready: usize) {
        let ready = ready.min(LONGEST_STAMP - self.stamp.len());
        let bytes = self.body.bytes(ready);
        let end = bytes.iter().position(|byte| matches!(byte, b' ' | b'\n'));
        let taken = match end {
            Some(end) if bytes[end] == b' ' => end + 1,
            Some(end) => end,
            None => ready,
        };
        self.stamp.extend_from_slice(&bytes[..taken]);
        self.body.consume(taken);
        if self.shape.framed {
            self.rest -= taken;
        }
        let no_more = self.shape.framed && self.rest == 0;
        if end.is_some() || no_more || self.stamp.len() == LONGEST_STAMP {
            self.take_stamp();
        }
    }

    fn take_stamp(&mut self) {
        self.before_stamp = false;
        let stamp = std::mem::take(&mut self.stamp);
        let line = match self.channel {
            Channel::Of(LogStream::Stderr) => &mut self.stderr,
            _ => &mut self.stdout,
        };
        let genuine = is_stamp(&stamp);
        if !genuine {
            self.record = stamp.len();
        }
        if !(genuine && line.is_begun()) {
            line.bytes.extend_from_slice(&stamp);
        }
    }

    fn next_frame(&mut self) -> Result<bool, Error> {
        while self.rest == 0 {
            while self.head.len() < FRAME_HEAD {
                let ready = self.body.fill()?;
                if ready == 0 {
                    return if self.head.is_empty() {
                        Ok(false)
                    } else {
                        Err(Error::unread("the log was cut inside a frame"))
                    };
                }
                let taken = ready.min(FRAME_HEAD - self.head.len());
                self.head.extend_from_slice(self.body.bytes(taken));
                self.body.consume(taken);
            }
            self.channel = match self.head[..4] {
                [0 | 1, 0, 0, 0] => Channel::Of(LogStream::Stdout),
                [2, 0, 0, 0] => Channel::Of(LogStream::Stderr),
                [3, 0, 0, 0] => Channel::EngineFailure,
                _ => return Err(Error::unread("the log carries an unknown frame")),
            };
            let length = self.head[4..]
                .iter()
                .fold(0_usize, |length, byte| length << 8 | usize::from(*byte));
            if length > FRAME_LIMIT {
                return Err(Error::TooLarge { limit: FRAME_LIMIT });
            }
            self.head.clear();
            self.rest = length;
            self.before_stamp = self.shape.stamped;
        }
        Ok(true)
    }

    fn last_line(&mut self) -> Option<LogLine> {
        for (unfinished, stream) in [
            (&mut self.stdout, LogStream::Stdout),
            (&mut self.stderr, LogStream::Stderr),
        ] {
            if !unfinished.bytes.is_empty() {
                let line = unfinished.finish(stream, true);
                unfinished.bytes.clear();
                if line.text.is_empty() {
                    continue;
                }
                return Some(if self.shape.tty {
                    without_return(line)
                } else {
                    line
                });
            }
        }
        None
    }
}

fn without_return(mut line: LogLine) -> LogLine {
    if !line.cut && line.text.ends_with('\r') {
        line.text.pop();
    }
    line
}
