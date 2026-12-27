use std::panic;
use std::time::Duration;

use bytes::Bytes;
use keel_types::Id;
use reqwest::Method;

use crate::client::{Ask, Client};
use crate::fault::Fault;
use crate::listing::named;
use crate::place::Style;
use crate::{sign, xml};

const LIMIT: Duration = Duration::from_secs(15);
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
    pub async fn check(&self) -> Checked {
        let client = Self {
            limit: self.limit.min(LIMIT),
            pauses: &self.pauses[..self.pauses.len().min(1)],
            ..self.clone()
        };
        match tokio::spawn(client.checked()).await {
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

    async fn checked(self) -> Checked {
        let client = match self.found().await {
            Ok(client) => client,
            Err(failed) => return self.verdict(Some(failed), false),
        };
        let key = format!("{FOLDER}/{}", Id::generate());
        let (failed, left) = client.probed(&key).await;
        client.verdict(failed, left)
    }

    fn verdict(&self, failed: Option<(Step, Fault)>, left: bool) -> Checked {
        Checked {
            failed,
            region: self.region(),
            style: self.place.style(),
            left,
        }
    }

    async fn found(&self) -> Result<Self, (Step, Fault)> {
        let place = &self.place;
        self.network
            .reach(place.literal(), &place.name(), place.port())
            .await
            .map_err(|fault| (Step::Address, fault))?;
        let Err(fault) = self.opened().await else {
            return Ok(self.clone());
        };
        if is_about_style(&fault)
            && let Some(place) = place.styled(place.style().other())
        {
            let other = Self {
                place,
                ..self.clone()
            };
            if other.opened().await.is_ok() {
                return Ok(other);
            }
        }
        let step = match fault {
            Fault::Forbidden | Fault::Plain | Fault::Unknown => Step::Address,
            Fault::Certificate | Fault::Handshake => Step::Tls,
            _ => Step::List,
        };
        Err((step, fault))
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

    async fn probed(&self, key: &str) -> (Option<(Step, Fault)>, bool) {
        let body = Bytes::from(sign::hash_of(key.as_bytes()));
        if let Err(fault) = self.put(key, body.clone()).await {
            let left = fault.is_passing() && self.delete(key).await.is_err();
            return (Some((Step::Write, fault)), left);
        }
        let mut failed = self
            .same(key, &body)
            .await
            .err()
            .map(|fault| (Step::Read, fault));
        let mut left = false;
        if failed.is_none() {
            match self.begin(key).await {
                Ok(upload) => {
                    if let Err(fault) = self.abort(key, &upload).await {
                        failed = Some((Step::Parts, fault));
                        left = true;
                    }
                }
                Err(fault) => failed = Some((Step::Parts, fault)),
            }
        }
        if let Err(fault) = self.removed(key).await {
            failed = failed.or(Some((Step::Delete, fault)));
            left = true;
        }
        (failed, left)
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
        self.delete(key).await?;
        match self.head(key).await? {
            None => Ok(()),
            Some(_) => Err(Fault::Mismatch),
        }
    }
}

fn is_about_style(fault: &Fault) -> bool {
    matches!(
        fault,
        Fault::Region { .. } | Fault::Refused { .. } | Fault::NotStorage | Fault::Missing
    )
}
