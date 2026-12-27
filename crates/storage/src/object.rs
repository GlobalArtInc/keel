use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use reqwest::Response;
use tokio::time::{Instant, timeout};

use crate::fault::Fault;
use crate::tls;

const IDLE: Duration = Duration::from_secs(60);

pub struct Object {
    answer: Response,
    size: u64,
    left: u64,
    patience: Duration,
}

impl fmt::Debug for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Object")
            .field("size", &self.size)
            .field("left", &self.left)
            .finish_non_exhaustive()
    }
}

impl Object {
    pub(crate) fn new(answer: Response, size: u64, patience: Duration) -> Self {
        Self {
            answer,
            size,
            left: size,
            patience,
        }
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub async fn chunk(&mut self) -> Result<Option<Bytes>, Fault> {
        let asked = Instant::now();
        let chunk = timeout(self.patience.min(IDLE), self.answer.chunk())
            .await
            .map_err(|_| Fault::Slow)?
            .map_err(|error| tls::fault(&error))?;
        self.patience = self.patience.saturating_sub(asked.elapsed());
        let Some(chunk) = chunk else {
            return if self.left == 0 {
                Ok(None)
            } else {
                Err(Fault::Unreachable)
            };
        };
        self.left = u64::try_from(chunk.len())
            .ok()
            .and_then(|length| self.left.checked_sub(length))
            .ok_or(Fault::NotStorage)?;
        Ok(Some(chunk))
    }
}
