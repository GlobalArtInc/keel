use bytes::Bytes;
use reqwest::Method;
use reqwest::header::ETAG;

use crate::client::{Ask, Client, Payload};
use crate::fault::{Failed, Fault};
use crate::listing::{id, named};
use crate::xml;

const SPACE: &str = "http://s3.amazonaws.com/doc/2006-03-01/";
const TAG_CAP: usize = 1 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    number: u32,
    tag: String,
}

impl Part {
    pub fn number(&self) -> u32 {
        self.number
    }
}

impl Client {
    pub async fn begin(&self, key: &str) -> Result<String, Fault> {
        let key = self.place.object(key)?;
        let ask =
            Ask::new(Method::POST, Some(key), vec![("uploads", "")]).classed(self.class.as_deref());
        let (_, text) = self.told(&ask).await?;
        let document = xml::document(&text).ok_or(Fault::NotStorage)?;
        let root = named(document.root_element(), "InitiateMultipartUploadResult")?;
        id(root, "UploadId").ok_or(Fault::NotStorage)
    }

    pub async fn part(
        &self,
        key: &str,
        upload: &str,
        number: u32,
        bytes: Bytes,
    ) -> Result<Part, Fault> {
        self.laid(key, upload, number, Payload::of(bytes)).await
    }

    pub(crate) async fn laid(
        &self,
        key: &str,
        upload: &str,
        number: u32,
        body: Payload,
    ) -> Result<Part, Fault> {
        let key = self.place.object(key)?;
        let count = number.to_string();
        let query = vec![("partNumber", count.as_str()), ("uploadId", upload)];
        let ask = Ask::new(Method::PUT, Some(key), query).with(body);
        let (headers, _) = self.told(&ask).await?;
        let tag = headers
            .get(ETAG)
            .and_then(|tag| tag.to_str().ok())
            .filter(|tag| is_tag(tag))
            .ok_or(Fault::NotStorage)?;
        Ok(Part {
            number,
            tag: tag.to_owned(),
        })
    }

    pub async fn complete(&self, key: &str, upload: &str, parts: &[Part]) -> Result<(), Fault> {
        self.completed(key, upload, parts)
            .await
            .map_err(Fault::from)
    }

    pub(crate) async fn completed(
        &self,
        key: &str,
        upload: &str,
        parts: &[Part],
    ) -> Result<(), Failed> {
        let key = self.place.object(key)?;
        let parts: String = parts
            .iter()
            .map(|part| {
                format!(
                    "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
                    part.number, part.tag
                )
            })
            .collect();
        let body =
            format!("<CompleteMultipartUpload xmlns=\"{SPACE}\">{parts}</CompleteMultipartUpload>");
        let ask = Ask::new(Method::POST, Some(key), vec![("uploadId", upload)])
            .with(Payload::of(Bytes::from(body)));
        let (_, text) = self.settled(&ask, self.finish).await?;
        let document = xml::document(&text).ok_or(Fault::NotStorage)?;
        named(document.root_element(), "CompleteMultipartUploadResult")?;
        Ok(())
    }

    pub async fn abort(&self, key: &str, upload: &str) -> Result<(), Fault> {
        let key = self.place.object(key)?;
        let ask = Ask::new(Method::DELETE, Some(key), vec![("uploadId", upload)]);
        self.gone(&ask).await
    }
}

pub(crate) fn is_tag(tag: &str) -> bool {
    (1..=TAG_CAP).contains(&tag.len())
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'<' | b'>' | b'&'))
}
