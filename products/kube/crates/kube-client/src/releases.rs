use std::io::{BufReader, Read};

use base64::engine::general_purpose::STANDARD;
use base64::read::DecoderReader;
use flate2::read::GzDecoder;
use serde::Deserialize;
use tokio::sync::Semaphore;
use tokio::task;

use crate::address::{Name, Namespace};
use crate::client::Client;
use crate::error::Error;
use crate::text::clean;

const PACKED_CAP: usize = 1 << 20;
const UNPACKED_CAP: u64 = 32 << 20;
const NAME_CAP: usize = 253;
const VERSION_CAP: usize = 253;

static UNPACKING: Semaphore = Semaphore::const_new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseChart {
    pub name: String,
    pub version: String,
    pub app_version: Option<String>,
}

#[derive(Deserialize)]
struct RawRelease {
    chart: Option<RawChart>,
}

#[derive(Deserialize)]
struct RawChart {
    metadata: Option<RawMetadata>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMetadata {
    name: Option<String>,
    version: Option<String>,
    app_version: Option<String>,
}

impl ReleaseChart {
    pub(crate) fn unpack(packed: &[u8]) -> Result<Self, Error> {
        Self::unpack_within(packed, UNPACKED_CAP)
    }

    pub(crate) fn unpack_within(packed: &[u8], cap: u64) -> Result<Self, Error> {
        if packed.len() > PACKED_CAP {
            return Err(Error::TooLarge);
        }
        let mut unpacked = GzDecoder::new(DecoderReader::new(packed, &STANDARD)).take(cap + 1);
        let read: Result<RawRelease, _> = serde_json::from_reader(BufReader::new(&mut unpacked));
        if unpacked.limit() == 0 {
            return Err(Error::TooLarge);
        }
        let metadata = read
            .map_err(|_| unreadable())?
            .chart
            .and_then(|chart| chart.metadata)
            .ok_or_else(unreadable)?;
        let word = |text: Option<String>, cap| {
            text.map(|text| clean(&text, cap))
                .filter(|text| !text.is_empty())
        };
        Ok(Self {
            name: word(metadata.name, NAME_CAP).ok_or_else(unreadable)?,
            version: word(metadata.version, VERSION_CAP).unwrap_or_default(),
            app_version: word(metadata.app_version, VERSION_CAP),
        })
    }
}

fn unreadable() -> Error {
    Error::broken("the chart of the release is not readable")
}

impl Client {
    pub async fn release_chart(
        &self,
        namespace: &Namespace,
        secret: &Name,
    ) -> Result<ReleaseChart, Error> {
        let packed = self.packed_release(namespace, secret).await?;
        let turn = UNPACKING.acquire().await.map_err(|_| unreadable())?;
        task::spawn_blocking(move || {
            let _turn = turn;
            ReleaseChart::unpack(packed.expose())
        })
        .await
        .map_err(|_| unreadable())?
    }
}
