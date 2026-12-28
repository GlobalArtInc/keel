use std::fmt::Display;
use std::future::Future;
use std::io;
use std::time::Duration;

use keel_sdk::Result;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout_at};

use crate::frame::{ERROR_TIMEOUT, ERROR_UNREACHABLE, failure};

#[derive(Clone, Copy)]
pub(crate) struct Term {
    limit: Duration,
    ends: Instant,
}

impl Term {
    pub(crate) fn of(limit: Duration) -> Self {
        Self {
            limit,
            ends: Instant::now() + limit,
        }
    }

    pub(crate) async fn within<T>(
        self,
        op: &str,
        whom: impl Display,
        step: impl Future<Output = T>,
    ) -> Result<T> {
        timeout_at(self.ends, step).await.map_err(|_| {
            failure(
                ERROR_TIMEOUT,
                format!(
                    "{op} got no answer from {whom} within {}s",
                    self.limit.as_secs()
                ),
            )
        })
    }

    pub(crate) async fn reached<T>(
        self,
        op: &str,
        whom: impl Display,
        step: impl Future<Output = io::Result<T>>,
    ) -> Result<T> {
        self.within(op, &whom, step)
            .await?
            .map_err(|error| failure(ERROR_UNREACHABLE, format!("{whom}: {error}")))
    }
}

pub(crate) async fn begun(
    stream: &mut (impl AsyncWrite + Unpin),
    line: &[u8],
) -> io::Result<usize> {
    match stream.write(line).await? {
        0 => Err(io::ErrorKind::WriteZero.into()),
        taken => Ok(taken),
    }
}
