use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use futures::Stream;
use futures::stream::try_unfold;
use reqwest::{Method, Response};
use tokio::time::timeout;

use crate::address::{Name, Namespace, Path};
use crate::client::{Call, Client, Wire};
use crate::error::Error;
use crate::workloads::PODS;

const LINE_CAP: usize = 16 << 10;
const ANY: &str = "*/*";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogQuery {
    pub follow: bool,
    pub tail: Option<u32>,
    pub since: Option<DateTime<Utc>>,
    pub previous: bool,
    pub timestamps: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub at: Option<DateTime<Utc>>,
    pub text: String,
    pub cut: bool,
}

impl Client {
    pub fn logs(
        &self,
        namespace: &Namespace,
        pod: &Name,
        container: &Name,
        query: &LogQuery,
    ) -> impl Stream<Item = Result<LogLine, Error>> + Send + use<> {
        let limits = self.wire.limits;
        let path = Path::of(PODS, Some(namespace))
            .name(pod)
            .part("log")
            .query("container", container.as_str());
        let reader = Reader {
            wire: Arc::clone(&self.wire),
            call: Some(Call::new(Method::GET, "get", asked(path, query)).accept(ANY)),
            silence: if query.follow {
                limits.follow_silence
            } else {
                limits.silence
            },
            response: None,
            lines: Lines::new(query.timestamps),
        };
        try_unfold(reader, |mut reader| async move {
            let line = reader.next().await?;
            Ok(line.map(|line| (line, reader)))
        })
    }
}

fn asked(mut path: Path, query: &LogQuery) -> Path {
    for (key, wanted) in [
        ("follow", query.follow),
        ("previous", query.previous),
        ("timestamps", query.timestamps),
    ] {
        if wanted {
            path = path.query(key, "true");
        }
    }
    if let Some(tail) = query.tail {
        path = path.query("tailLines", tail.to_string());
    }
    if let Some(since) = query.since {
        path = path.query(
            "sinceTime",
            since.to_rfc3339_opts(SecondsFormat::Secs, true),
        );
    }
    path
}

struct Reader {
    wire: Arc<Wire>,
    call: Option<Call>,
    silence: Duration,
    response: Option<Response>,
    lines: Lines,
}

impl Reader {
    async fn next(&mut self) -> Result<Option<LogLine>, Error> {
        if let Some(call) = self.call.take() {
            self.response = Some(self.wire.accepted(call, self.silence).await?);
        }
        loop {
            if let Some(line) = self.lines.ready.pop_front() {
                return Ok(Some(line));
            }
            let Some(response) = &mut self.response else {
                return Ok(None);
            };
            let chunk = timeout(self.silence, response.chunk())
                .await
                .map_err(|_| Error::Timeout { sent: true })?
                .map_err(|error| self.wire.failed(&error))?;
            match chunk {
                Some(chunk) => self.lines.push(&chunk),
                None => {
                    self.response = None;
                    self.lines.finish();
                }
            }
        }
    }
}

struct Lines {
    timestamps: bool,
    open: Vec<u8>,
    skipping: bool,
    ready: VecDeque<LogLine>,
}

impl Lines {
    fn new(timestamps: bool) -> Self {
        Self {
            timestamps,
            open: Vec::new(),
            skipping: false,
            ready: VecDeque::new(),
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        for piece in chunk.split_inclusive(|byte| *byte == b'\n') {
            let (piece, ended) = match piece.strip_suffix(b"\n") {
                Some(piece) => (piece, true),
                None => (piece, false),
            };
            if !self.skipping {
                let room = LINE_CAP - self.open.len();
                if piece.len() > room {
                    self.open.extend_from_slice(&piece[..room]);
                    self.close(true);
                    self.skipping = true;
                } else {
                    self.open.extend_from_slice(piece);
                }
            }
            if ended {
                if !self.skipping {
                    self.close(false);
                }
                self.skipping = false;
            }
        }
    }

    fn finish(&mut self) {
        if !self.open.is_empty() {
            self.close(false);
        }
    }

    fn close(&mut self, cut: bool) {
        let text = String::from_utf8_lossy(&self.open);
        let stamped = self.timestamps.then(|| stamp(&text)).flatten();
        let (at, text) = match stamped {
            Some((at, rest)) => (Some(at), rest.to_owned()),
            None => (None, text.into_owned()),
        };
        self.open.clear();
        self.ready.push_back(LogLine { at, text, cut });
    }
}

fn stamp(line: &str) -> Option<(DateTime<Utc>, &str)> {
    let (at, rest) = line.split_once(' ').unwrap_or((line, ""));
    let at = DateTime::parse_from_rfc3339(at).ok()?;
    Some((at.to_utc(), rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(timestamps: bool, chunks: &[&[u8]]) -> Vec<LogLine> {
        let mut lines = Lines::new(timestamps);
        for chunk in chunks {
            lines.push(chunk);
        }
        lines.finish();
        lines.ready.into()
    }

    fn line(text: &str, cut: bool) -> LogLine {
        LogLine {
            at: None,
            text: text.to_owned(),
            cut,
        }
    }

    #[test]
    fn lines_survive_any_split_and_a_long_one_is_cut_once() {
        assert_eq!(
            read(false, &[b"one\ntw", b"o", b"\n\nlast"]),
            [
                line("one", false),
                line("two", false),
                line("", false),
                line("last", false)
            ]
        );
        assert_eq!(read(false, &[b"a\xffb\n"]), [line("a\u{fffd}b", false)]);
        let full = "x".repeat(LINE_CAP);
        let long = format!("{full}yy");
        assert_eq!(
            read(false, &[long.as_bytes(), b"zz\nnext\n"]),
            [line(&full, true), line("next", false)]
        );
        assert_eq!(
            read(false, &[full.as_bytes(), b"\nnext\n"]),
            [line(&full, false), line("next", false)]
        );
    }

    #[test]
    fn a_timestamp_is_taken_off_only_when_it_was_asked_for() {
        let raw: &[u8] = b"2026-12-25T17:36:00.5Z started\nplain\n";
        let asked = read(true, &[raw]);
        assert_eq!(asked[0].text, "started");
        assert_eq!(asked[0].at.unwrap().timestamp_millis() % 1000, 500);
        assert_eq!(asked[1], line("plain", false));
        assert_eq!(
            read(false, &[raw])[0].text,
            "2026-12-25T17:36:00.5Z started"
        );
    }
}
