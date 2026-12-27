use std::panic;
use std::time::Duration;

use bytes::Bytes;
use keel_types::Id;
use reqwest::Method;
use tokio::time::{Instant, timeout, timeout_at};

use crate::address::CONNECT;
use crate::client::{Ask, Client};
use crate::fault::Fault;
use crate::listing::named;
use crate::place::Style;
use crate::{sign, xml};

const LIMIT: Duration = Duration::from_secs(15);
const TIDY: Duration = Duration::from_secs(15);
const FOLDER: &str = "check";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Address,
    Tls,
    List,
    Write,
    Read,
    Parts,
    Delete,
}

impl Step {
    pub const ALL: [Self; 7] = [
        Self::Address,
        Self::Tls,
        Self::List,
        Self::Write,
        Self::Read,
        Self::Parts,
        Self::Delete,
    ];

    pub fn right(self) -> Option<&'static str> {
        match self {
            Self::Address | Self::Tls => None,
            Self::List => Some("s3:ListBucket"),
            Self::Write => Some("s3:PutObject"),
            Self::Read => Some("s3:GetObject"),
            Self::Parts => Some("s3:AbortMultipartUpload"),
            Self::Delete => Some("s3:DeleteObject"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked {
    pub failed: Option<(Step, Fault)>,
    pub region: String,
    pub style: Style,
    pub left: bool,
}

impl Client {
    pub async fn reached(&self) -> Result<Self, (Step, Fault)> {
        let mut walk = Walk::of(self.hurried());
        let found = timeout(self.span, walk.found())
            .await
            .unwrap_or(Err(Fault::Slow));
        match found {
            Ok(()) => {
                let mut client = walk.client;
                (client.limit, client.pauses) = (self.limit, self.pauses);
                Ok(client)
            }
            Err(fault) => Err((walk.step, fault)),
        }
    }

    pub async fn check(&self) -> Checked {
        match tokio::spawn(self.hurried().checked()).await {
            Ok(checked) => checked,
            Err(error) if error.is_panic() => panic::resume_unwind(error.into_panic()),
            Err(_) => Checked {
                failed: Some((Step::Address, Fault::Unreachable)),
                region: self.region(),
                style: self.place.style(),
                left: true,
            },
        }
    }

    fn hurried(&self) -> Self {
        let mut client = self.clone();
        client.limit = client.limit.min(LIMIT);
        client.pauses = &client.pauses[..client.pauses.len().min(1)];
        client
    }

    async fn checked(self) -> Checked {
        let span = self.span;
        let mut walk = Walk::of(self);
        let fault = match timeout(span, walk.steps()).await {
            Ok(walked) => walked.err(),
            Err(_) => Some(Fault::Slow),
        };
        let (kept, left) = walk.tidied().await;
        let failed = fault.map(|fault| (walk.step, fault));
        Checked {
            failed: failed.or(kept.map(|fault| (Step::Delete, fault))),
            region: walk.client.region(),
            style: walk.client.place.style(),
            left,
        }
    }

    async fn restyled(&self, fault: &Fault) -> Option<Self> {
        if !is_about_style(fault) {
            return None;
        }
        let mut other = self.clone();
        other.place = self.place.styled(self.place.style().other())?;
        other.opened().await.is_ok().then_some(other)
    }

    async fn opened(&self) -> Result<(), Fault> {
        let within = self.place.within("")?;
        let query = vec![
            ("encoding-type", "url"),
            ("list-type", "2"),
            ("max-keys", "1"),
            ("prefix", within.as_str()),
        ];
        let (_, text) = self.told(&Ask::new(Method::GET, None, query)).await?;
        let document = xml::document(&text).ok_or(Fault::NotStorage)?;
        named(document.root_element(), "ListBucketResult").map(drop)
    }

    async fn same(&self, key: &str, body: &Bytes) -> Result<(), Fault> {
        let mut object = self.get(key).await?;
        let mut read = Vec::with_capacity(body.len());
        while read.len() <= body.len() {
            match object.chunk().await? {
                Some(chunk) => read.extend_from_slice(&chunk),
                None => break,
            }
        }
        if read == *body {
            Ok(())
        } else {
            Err(Fault::Mismatch)
        }
    }

    async fn removed(&self, key: &str) -> Result<(), Fault> {
        let end = Instant::now() + TIDY;
        timeout_at(end, self.delete(key))
            .await
            .unwrap_or(Err(Fault::Slow))?;
        match timeout_at(end, self.head(key)).await {
            Ok(Ok(Some(_))) => Err(Fault::Mismatch),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wrote {
    Nothing,
    Refused,
    Unknown,
    Whole,
}

struct Walk {
    client: Client,
    step: Step,
    key: String,
    wrote: Wrote,
    upload: Option<String>,
}

impl Walk {
    fn of(client: Client) -> Self {
        Self {
            client,
            step: Step::Address,
            key: format!("{FOLDER}/{}", Id::generate()),
            wrote: Wrote::Nothing,
            upload: None,
        }
    }

    async fn steps(&mut self) -> Result<(), Fault> {
        self.found().await?;
        self.step = Step::Write;
        let body = Bytes::from(sign::hash_of(self.key.as_bytes()));
        self.wrote = Wrote::Unknown;
        if let Err(fault) = self.client.put(&self.key, body.clone()).await {
            if !fault.is_passing() {
                self.wrote = Wrote::Refused;
            }
            return Err(fault);
        }
        self.wrote = Wrote::Whole;
        self.step = Step::Read;
        self.client.same(&self.key, &body).await?;
        self.step = Step::Parts;
        let upload = self.client.begin(&self.key).await?;
        self.upload = Some(upload.clone());
        self.client.abort(&self.key, &upload).await?;
        self.upload = None;
        Ok(())
    }

    async fn found(&mut self) -> Result<(), Fault> {
        let place = &self.client.place;
        self.client
            .network
            .reach(place.literal(), &place.name(), place.port(), CONNECT)
            .await?;
        self.step = Step::List;
        let Err(fault) = self.client.opened().await else {
            return Ok(());
        };
        if let Some(other) = self.client.restyled(&fault).await {
            self.client = other;
            return Ok(());
        }
        self.step = match fault {
            Fault::Forbidden | Fault::Plain | Fault::Unknown => Step::Address,
            Fault::Certificate | Fault::Handshake => Step::Tls,
            _ => Step::List,
        };
        Err(fault)
    }

    async fn tidied(&self) -> (Option<Fault>, bool) {
        let removing = async {
            match self.wrote {
                Wrote::Nothing => Ok(()),
                Wrote::Whole => self.client.removed(&self.key).await,
                Wrote::Refused | Wrote::Unknown => timeout(TIDY, self.client.delete(&self.key))
                    .await
                    .unwrap_or(Err(Fault::Slow)),
            }
        };
        let aborting = async {
            match &self.upload {
                Some(upload) => timeout(TIDY, self.client.abort(&self.key, upload))
                    .await
                    .unwrap_or(Err(Fault::Slow)),
                None => Ok(()),
            }
        };
        let (removed, aborted) = tokio::join!(removing, aborting);
        let left = aborted.is_err() || (removed.is_err() && self.wrote != Wrote::Refused);
        (removed.err(), left)
    }
}

fn is_about_style(fault: &Fault) -> bool {
    matches!(
        fault,
        Fault::Region { .. } | Fault::Refused { .. } | Fault::NotStorage | Fault::Missing
    )
}
