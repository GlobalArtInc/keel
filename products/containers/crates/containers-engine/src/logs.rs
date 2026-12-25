use std::time::{Duration, SystemTime};

use crate::decode::unix_time;
use crate::error::{Error, plain};
use crate::http::Body;
use crate::path::Path;

const FRAME_LIMIT: usize = 1024 * 1024;
const LINE_LIMIT: usize = 16 * 1024;
const FRAME_HEAD: usize = 8;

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
        let taken = bytes.len().min(LINE_LIMIT - self.bytes.len());
        self.bytes.extend_from_slice(&bytes[..taken]);
        taken
    }

    fn is_full(&self) -> bool {
        self.bytes.len() == LINE_LIMIT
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

pub struct Logs {
    body: Body,
    tty: bool,
    patience: Duration,
    head: Vec<u8>,
    channel: Channel,
    rest: usize,
    stdout: Unfinished,
    stderr: Unfinished,
    failure: Unfinished,
    broken: Option<Error>,
}

impl Logs {
    pub(crate) fn new(body: Body, tty: bool, patience: Duration) -> Self {
        Self {
            body,
            tty,
            patience,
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
            if !self.tty && !self.next_frame()? {
                return Ok(self.last_line());
            }
            let ready = self.body.fill()?;
            if ready == 0 {
                if self.tty {
                    return Ok(self.last_line());
                }
                return Err(Error::unread("the log was cut inside a frame"));
            }
            let ready = if self.tty {
                ready
            } else {
                ready.min(self.rest)
            };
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
            if !self.tty {
                self.rest -= taken;
            }
            match self.channel {
                Channel::Of(stream) if ended || full => {
                    let line = line.finish(stream, full);
                    return Ok(Some(if self.tty { without_return(line) } else { line }));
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
        }
        Ok(true)
    }

    fn last_line(&mut self) -> Option<LogLine> {
        for (line, stream) in [
            (&mut self.stdout, LogStream::Stdout),
            (&mut self.stderr, LogStream::Stderr),
        ] {
            if !line.bytes.is_empty() {
                let line = line.finish(stream, false);
                return Some(if self.tty { without_return(line) } else { line });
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
