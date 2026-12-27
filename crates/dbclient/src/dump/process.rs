use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use keel_sdk::{KeelError, Result};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::error::{self, INTERNAL};

const KEPT: usize = 1024 * 1024;
const LAST_WORDS: Duration = Duration::from_secs(5);
const KILL_WAIT: Duration = Duration::from_secs(10);

pub(super) struct Running {
    child: Child,
    group: Option<Pid>,
    said: JoinHandle<io::Result<String>>,
}

pub(super) struct Ended {
    pub(super) status: ExitStatus,
    pub(super) said: String,
}

impl Ended {
    pub(super) fn is_success(&self) -> bool {
        self.status.success()
    }
}

impl Running {
    pub(super) fn start(command: &mut Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(failed)?;
        let pipe = child
            .stderr
            .take()
            .ok_or_else(|| error::failure(INTERNAL, "pg_dump has no pipe"))?;
        let group = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        Ok(Self {
            child,
            group,
            said: tokio::spawn(kept(pipe)),
        })
    }

    pub(super) async fn ended(&mut self) -> Result<Ended> {
        let status = self.child.wait().await.map_err(failed)?;
        let said = timeout(LAST_WORDS, &mut self.said)
            .await
            .map_err(|_| error::failure(INTERNAL, "a pipe of pg_dump stays open after its end"))?
            .map_err(|_| error::failure(INTERNAL, "the words of pg_dump were not read"))?
            .map_err(failed)?;
        self.group = None;
        Ok(Ended { status, said })
    }

    pub(super) async fn cut(&mut self) {
        self.kill();
        match timeout(KILL_WAIT, self.child.wait()).await {
            Ok(Ok(_)) => (),
            Ok(Err(source)) => {
                tracing::error!(error = %source, "the end of a killed pg_dump was not seen");
            }
            Err(_) => tracing::error!("a killed pg_dump did not end in time"),
        }
    }

    fn kill(&mut self) {
        if let Some(group) = self.group.take()
            && let Err(errno) = kill_process_group(group, Signal::KILL)
            && errno != Errno::SRCH
        {
            tracing::error!(error = %errno, "the process group of pg_dump was not killed");
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.kill();
        self.said.abort();
    }
}

fn failed(source: io::Error) -> KeelError {
    error::failure(INTERNAL, format!("pg_dump: {source}"))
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
