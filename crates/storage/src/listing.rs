use chrono::{DateTime, Utc};
use reqwest::Method;
use roxmltree::Node;

use crate::answer::moment;
use crate::client::{Ask, Client};
use crate::encode;
use crate::fault::Fault;
use crate::place::is_name;
use crate::xml::{self, children, value};

const PAGE: &str = "200";
const ID_CAP: usize = 2 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub key: String,
    pub size: u64,
    pub changed: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub objects: Vec<Stored>,
    pub skipped: usize,
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upload {
    pub key: String,
    pub id: String,
    pub started: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    key: String,
    id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uploads {
    pub uploads: Vec<Upload>,
    pub skipped: usize,
    pub next: Option<Mark>,
}

impl Client {
    pub async fn list(&self, prefix: &str, after: Option<&str>) -> Result<Listed, Fault> {
        let within = self.place.within(prefix)?;
        let after = after.map(|after| self.place.full(after));
        let mut query = vec![
            ("encoding-type", "url"),
            ("list-type", "2"),
            ("max-keys", PAGE),
            ("prefix", within.as_str()),
        ];
        if let Some(after) = &after {
            query.push(("start-after", after));
        }
        let (_, text) = self.told(&Ask::new(Method::GET, None, query)).await?;
        let document = xml::document(&text).ok_or(Fault::NotStorage)?;
        let root = named(document.root_element(), "ListBucketResult")?;
        let is_encoded = is_encoded(root);
        let mut listed = Listed {
            objects: Vec::new(),
            skipped: 0,
            next: None,
        };
        let mut last = None;
        for entry in children(root, "Contents") {
            let Some(full) =
                name(entry, "Key", is_encoded).filter(|full| full.starts_with(&within))
            else {
                listed.skipped += 1;
                continue;
            };
            match self.place.own(&full).filter(|key| is_name(key)) {
                Some(key) => listed.objects.push(Stored {
                    key: key.to_owned(),
                    size: value(entry, "Size")
                        .and_then(|size| size.parse().ok())
                        .ok_or(Fault::NotStorage)?,
                    changed: value(entry, "LastModified").and_then(moment),
                }),
                None => listed.skipped += 1,
            }
            last = Some(full);
        }
        if is_cut(root) {
            let last = last
                .filter(|last| after.as_ref().is_none_or(|after| last > after))
                .ok_or(Fault::NotStorage)?;
            listed.next = self.place.own(&last).map(str::to_owned);
        }
        Ok(listed)
    }

    pub async fn uploads(&self, prefix: &str, after: Option<&Mark>) -> Result<Uploads, Fault> {
        let within = self.place.within(prefix)?;
        let mut query = vec![
            ("encoding-type", "url"),
            ("max-uploads", PAGE),
            ("prefix", within.as_str()),
            ("uploads", ""),
        ];
        if let Some(after) = after {
            query.push(("key-marker", after.key.as_str()));
            query.push(("upload-id-marker", after.id.as_str()));
        }
        let (_, text) = self.told(&Ask::new(Method::GET, None, query)).await?;
        let document = xml::document(&text).ok_or(Fault::NotStorage)?;
        let root = named(document.root_element(), "ListMultipartUploadsResult")?;
        let is_encoded = is_encoded(root);
        let mut found = Uploads {
            uploads: Vec::new(),
            skipped: 0,
            next: None,
        };
        for entry in children(root, "Upload") {
            let full = name(entry, "Key", is_encoded).filter(|full| full.starts_with(&within));
            let key = full
                .as_deref()
                .and_then(|full| self.place.own(full))
                .filter(|key| is_name(key));
            match (key, id(entry, "UploadId")) {
                (Some(key), Some(id)) => found.uploads.push(Upload {
                    key: key.to_owned(),
                    id,
                    started: value(entry, "Initiated").and_then(moment),
                }),
                _ => found.skipped += 1,
            }
        }
        if is_cut(root) {
            let next = Mark {
                key: name(root, "NextKeyMarker", is_encoded).ok_or(Fault::NotStorage)?,
                id: id(root, "NextUploadIdMarker").ok_or(Fault::NotStorage)?,
            };
            if after.is_some_and(|after| next.key < after.key || next == *after) {
                return Err(Fault::NotStorage);
            }
            found.next = Some(next);
        }
        Ok(found)
    }
}

pub(crate) fn named<'a, 'input>(
    root: Node<'a, 'input>,
    name: &str,
) -> Result<Node<'a, 'input>, Fault> {
    if root.tag_name().name() == name {
        Ok(root)
    } else {
        Err(Fault::NotStorage)
    }
}

pub(crate) fn id(node: Node<'_, '_>, name: &'static str) -> Option<String> {
    value(node, name)
        .filter(|id| {
            (1..=ID_CAP).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .map(str::to_owned)
}

fn name(node: Node<'_, '_>, name: &'static str, is_encoded: bool) -> Option<String> {
    let text = value(node, name)?;
    if is_encoded {
        encode::decoded(text)
    } else {
        Some(text.to_owned())
    }
}

fn is_encoded(root: Node<'_, '_>) -> bool {
    value(root, "EncodingType").is_some_and(|kind| kind.eq_ignore_ascii_case("url"))
}

fn is_cut(root: Node<'_, '_>) -> bool {
    value(root, "IsTruncated").is_some_and(|cut| cut.trim() == "true")
}
