use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{CONTENT_RANGE, ETAG, HeaderMap};
use reqwest::{Response, StatusCode};
use tokio::time::{Instant, timeout};

use crate::fault::Fault;
use crate::parts::is_tag;
use crate::tls;

const IDLE: Duration = Duration::from_secs(60);
const WEAK: &str = "W/";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edition {
    tag: String,
    size: u64,
}

impl Edition {
    pub(crate) fn tag(&self) -> &str {
        &self.tag
    }
}

pub struct Object {
    answer: Response,
    size: u64,
    left: u64,
    mark: Option<Edition>,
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
    pub(crate) fn whole(answer: Response, size: u64, patience: Duration) -> Self {
        Self {
            mark: tag_of(answer.headers()).map(|tag| Edition {
                tag: tag.to_owned(),
                size,
            }),
            answer,
            size,
            left: size,
            patience,
        }
    }

    pub(crate) fn rest(
        answer: Response,
        from: u64,
        mark: &Edition,
        patience: Duration,
    ) -> Result<Self, Fault> {
        match answer.status() {
            StatusCode::PARTIAL_CONTENT => {}
            StatusCode::OK => return Err(Fault::NoRange),
            _ => return Err(Fault::NotStorage),
        }
        if tag_of(answer.headers()).is_some_and(|tag| tag != mark.tag) {
            return Err(Fault::Replaced);
        }
        let size = mark.size;
        let left = size.checked_sub(from).ok_or(Fault::NotStorage)?;
        let wanted = format!("bytes {from}-{}/{size}", size.saturating_sub(1));
        let is_the_rest = answer
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|range| range.to_str().ok())
            .is_some_and(|range| range.eq_ignore_ascii_case(&wanted));
        if !is_the_rest || answer.content_length() != Some(left) {
            return Err(Fault::NotStorage);
        }
        Ok(Self {
            answer,
            size,
            left,
            mark: Some(mark.clone()),
            patience,
        })
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn mark(&self) -> Option<&Edition> {
        self.mark.as_ref()
    }

    pub fn patience(&self) -> Duration {
        self.patience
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

fn tag_of(headers: &HeaderMap) -> Option<&str> {
    let tag = headers.get(ETAG)?.to_str().ok()?;
    (is_tag(tag) && !tag.starts_with(WEAK)).then_some(tag)
}
