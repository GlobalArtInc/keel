use std::future::Future;
use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use keel_sdk::{KeelError, Result};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStderr, Command};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::fault::CONNECTING;
use super::program::Tool;
use crate::error::{self, INTERNAL};

const KEPT: usize = 1024 * 1024;
const LAST_WORDS: Duration = Duration::from_secs(5);
const KILL_WAIT: Duration = Duration::from_secs(10);
const LINE: usize = 4096;
const SPEAKS: &str = "pg_restore: ";
const FAILS: &str = "error: ";
const PLACE: &str = "from TOC entry ";
const TERMINATED: &str = "terminated by user";
const COMMAND: &str = "Command was: ";
const SPARED: &str = "SET transaction_timeout = 0;";
const ONE_IGNORED: &str = "pg_restore: warning: errors ignored on restore: 1";

pub(super) struct Running<T = String> {
    tool: &'static Tool,
    child: Child,
    group: Option<Pid>,
    said: JoinHandle<io::Result<T>>,
}

pub(super) struct Ended {
    pub(super) status: Option<ExitStatus>,
    pub(super) said: String,
    pub(super) place: Option<String>,
}

impl Ended {
    pub(super) fn is_success(&self) -> bool {
        self.status.is_some_and(|status| status.success())
    }
}

impl<T: Send + 'static> Running<T> {
    pub(super) fn start<F>(
        tool: &'static Tool,
        command: &mut Command,
        listen: impl FnOnce(ChildStderr) -> F,
    ) -> Result<Self>
    where
        F: Future<Output = io::Result<T>> + Send + 'static,
    {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|source| failed(tool, &source))?;
        let pipe = child
            .stderr
            .take()
            .ok_or_else(|| error::failure(INTERNAL, format!("{} has no pipe", tool.name)))?;
        let group = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        Ok(Self {
            tool,
            child,
            group,
            said: tokio::spawn(listen(pipe)),
        })
    }

    async fn status(&mut self) -> Result<ExitStatus> {
        self.child
            .wait()
            .await
            .map_err(|source| failed(self.tool, &source))
    }

    async fn said(&mut self) -> Result<T> {
        let tool = self.tool;
        (&mut self.said)
            .await
            .map_err(|_| {
                error::failure(
                    INTERNAL,
                    format!("the words of {} were not read", tool.name),
                )
            })?
            .map_err(|source| failed(tool, &source))
    }
}

impl Running {
    pub(super) async fn ended(&mut self) -> Result<Ended> {
        let status = self.status().await?;
        let tool = self.tool;
        let said = timeout(LAST_WORDS, self.said()).await.map_err(|_| {
            error::failure(
                INTERNAL,
                format!("a pipe of {} stays open after its end", tool.name),
            )
        })??;
        self.group = None;
        Ok(Ended {
            status: Some(status),
            said,
            place: None,
        })
    }
}

impl Running<Heard> {
    pub(super) async fn heard(&mut self) -> Result<(Option<ExitStatus>, Heard)> {
        let heard = self.said().await?;
        if heard.is_hopeless() {
            return Ok((None, heard));
        }
        let status = self.status().await?;
        self.group = None;
        Ok((Some(status), heard))
    }
}

impl<T> Running<T> {
    pub(super) async fn cut(&mut self) {
        self.kill();
        let program = self.tool.name;
        match timeout(KILL_WAIT, self.child.wait()).await {
            Ok(Ok(_)) => (),
            Ok(Err(source)) => {
                tracing::error!(program, error = %source, "the end of a killed program was not seen");
            }
            Err(_) => tracing::error!(program, "a killed program did not end in time"),
        }
    }

    fn kill(&mut self) {
        if let Some(group) = self.group.take()
            && let Err(errno) = kill_process_group(group, Signal::KILL)
            && errno != Errno::SRCH
        {
            tracing::error!(program = self.tool.name, error = %errno, "the process group of a program was not killed");
        }
    }
}

impl<T> Drop for Running<T> {
    fn drop(&mut self) {
        self.kill();
        self.said.abort();
    }
}

fn failed(tool: &Tool, source: &io::Error) -> KeelError {
    error::failure(INTERNAL, format!("{}: {source}", tool.name))
}

pub(super) async fn kept(mut pipe: impl AsyncRead + Unpin) -> io::Result<String> {
    let mut kept = Vec::<u8>::new();
    let mut is_cut = false;
    while pipe.read_buf(&mut kept).await? > 0 {
        if kept.len() > 2 * KEPT {
            kept.drain(..kept.len() - KEPT);
            is_cut = true;
        }
    }
    if is_cut {
        let partial = kept
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(kept.len(), |end| end + 1);
        kept.drain(..partial);
    }
    Ok(String::from_utf8_lossy(&kept).trim().to_owned())
}

#[derive(Default)]
pub(super) struct Heard {
    pub(super) said: String,
    pub(super) place: Option<String>,
    spares: bool,
    errors: usize,
    is_in_error: bool,
    is_spared: bool,
    last: String,
}

impl Heard {
    pub(super) fn is_success(&self, status: ExitStatus) -> bool {
        status.success()
            || (self.is_spared
                && self.errors == 1
                && status.code() == Some(1)
                && self.last == ONE_IGNORED)
    }

    fn is_hopeless(&self) -> bool {
        self.spares
            && (self.errors > 1 || (self.errors == 1 && !self.is_in_error && !self.is_spared))
    }

    fn take(&mut self, line: &str) {
        if let Some(words) = line.strip_prefix(SPEAKS) {
            self.is_in_error = words.starts_with(FAILS);
            if self.is_in_error {
                self.errors += 1;
                line.clone_into(&mut self.said);
            } else if words.starts_with(PLACE) {
                self.place = Some(words.to_owned());
            } else if words == TERMINATED && self.said.is_empty() {
                line.clone_into(&mut self.said);
            }
        } else if self.is_in_error {
            if line.starts_with(CONNECTING) {
                self.said.push('\n');
                self.said.push_str(line);
            } else if let Some(command) = line.strip_prefix(COMMAND) {
                self.is_in_error = false;
                if self.spares && self.errors == 1 && self.place.is_none() && command == SPARED {
                    self.is_spared = true;
                    self.said.clear();
                }
            }
        }
        line.clone_into(&mut self.last);
    }
}

pub(super) async fn heard(pipe: impl AsyncRead + Unpin, spares: bool) -> io::Result<Heard> {
    let mut pipe = BufReader::new(pipe);
    let mut heard = Heard {
        spares,
        ..Heard::default()
    };
    let mut line = Vec::new();
    while next(&mut pipe, &mut line).await? {
        heard.take(&String::from_utf8_lossy(&line));
        if heard.is_hopeless() {
            break;
        }
    }
    Ok(heard)
}

async fn next(pipe: &mut (impl AsyncBufRead + Unpin), line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    let mut is_any = false;
    loop {
        let seen = pipe.fill_buf().await?;
        if seen.is_empty() {
            return Ok(is_any);
        }
        is_any = true;
        let end = seen.iter().position(|byte| *byte == b'\n');
        let part = &seen[..end.unwrap_or(seen.len())];
        line.extend_from_slice(&part[..part.len().min(LINE - line.len())]);
        let read = end.map_or(seen.len(), |end| end + 1);
        pipe.consume(read);
        if end.is_some() {
            return Ok(true);
        }
    }
}
