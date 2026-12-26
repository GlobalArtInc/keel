use reqwest::Method;
use serde::{Deserialize, Deserializer};
use tokio::time::{Instant, timeout_at};

use crate::address::{Namespace, Path};
use crate::client::{Call, JSON, Wire};
use crate::error::Error;
use crate::model::PageMeta;

pub(crate) const METADATA: &str =
    "application/json;as=PartialObjectMetadataList;g=meta.k8s.io;v=v1";
pub(crate) const METADATA_KIND: &str = "PartialObjectMetadataList";
pub(crate) const PAGE: usize = 500;
pub(crate) const HEAVY_PAGE: usize = 50;
pub(crate) const MARK_CAP: usize = 16 << 10;
pub(crate) const GONE: u16 = 410;
const NOT_ACCEPTABLE: u16 = 406;

pub(crate) struct Piece<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
}

pub(crate) struct Capped<T> {
    pub items: Vec<T>,
    pub cut: bool,
}

pub(crate) trait Reader {
    type Item;

    fn accept(&self) -> &'static str;

    fn read(&mut self, wire: &Wire, body: &[u8]) -> Result<Piece<Self::Item>, Error>;

    fn falls_back(&mut self) -> bool {
        false
    }
}

pub(crate) struct Objects<T, U>(pub fn(T) -> U);

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
struct Items<T> {
    metadata: Option<PageMeta>,
    #[serde(default, deserialize_with = "present")]
    items: Option<Vec<T>>,
}

pub(crate) fn present<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<Vec<T>>::deserialize(deserializer).map(|items| Some(items.unwrap_or_default()))
}

pub(crate) fn next(metadata: Option<PageMeta>) -> Option<String> {
    metadata
        .and_then(|metadata| metadata.r#continue)
        .filter(|next| !next.is_empty())
}

impl<T, U> Reader for Objects<T, U>
where
    T: for<'de> Deserialize<'de>,
{
    type Item = U;

    fn accept(&self) -> &'static str {
        JSON
    }

    fn read(&mut self, wire: &Wire, body: &[u8]) -> Result<Piece<U>, Error> {
        let page: Items<T> = wire.decode(body)?;
        let items = page
            .items
            .ok_or_else(|| Error::broken("the answer is not a list"))?;
        Ok(Piece {
            items: items.into_iter().map(self.0).collect(),
            next: next(page.metadata),
        })
    }
}

struct Walk {
    until: Instant,
    bytes: usize,
    page: usize,
    read: usize,
}

impl Wire {
    pub(crate) async fn capped<R: Reader>(
        &self,
        places: &[Option<&Namespace>],
        path: impl Fn(Option<&Namespace>) -> Path,
        reader: &mut R,
        most: usize,
    ) -> Result<Capped<R::Item>, Error> {
        let most = most.min(self.limits.list_items);
        let mut walk = Walk {
            until: Instant::now() + self.limits.list,
            bytes: self.limits.list_bytes,
            page: PAGE,
            read: 0,
        };
        let mut found = Capped {
            items: Vec::new(),
            cut: false,
        };
        for place in places {
            let (bytes, read) = (walk.bytes, walk.read);
            let room = most - found.items.len();
            let mut walked = self.steps(|| path(*place), reader, &mut walk, room).await;
            if matches!(
                walked,
                Err(Error::Broken {
                    status: Some(GONE),
                    ..
                })
            ) {
                (walk.bytes, walk.read) = (bytes, read);
                walked = self.steps(|| path(*place), reader, &mut walk, room).await;
            }
            let walked = walked?;
            found.items.extend(walked.items);
            if walked.cut {
                found.cut = true;
                break;
            }
        }
        Ok(found)
    }

    async fn steps<R: Reader>(
        &self,
        path: impl Fn() -> Path,
        reader: &mut R,
        walk: &mut Walk,
        room: usize,
    ) -> Result<Capped<R::Item>, Error> {
        let mut found = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..self.limits.list_pages {
            let mut path = path().query("limit", walk.page.to_string());
            if let Some(next) = &next {
                path = path.query("continue", next.as_str());
            }
            let call = Call::new(Method::GET, "list", path).accept(reader.accept());
            let answer = timeout_at(walk.until, self.answer(call))
                .await
                .unwrap_or(Err(Error::Timeout { sent: true }));
            let piece = match answer {
                Ok(body) => {
                    match walk.bytes.checked_sub(body.len()) {
                        Some(left) => walk.bytes = left,
                        None if walk.read > 0 => {
                            return Ok(Capped {
                                items: found,
                                cut: true,
                            });
                        }
                        None => return Err(Error::TooLarge),
                    }
                    reader.read(self, &body)
                }
                Err(error) => Err(error),
            };
            let piece = match piece {
                Ok(piece) => piece,
                Err(Error::TooLarge) if walk.page > HEAVY_PAGE => {
                    walk.page = HEAVY_PAGE;
                    continue;
                }
                Err(Error::Broken {
                    status: Some(NOT_ACCEPTABLE),
                    ..
                }) if reader.falls_back() => continue,
                Err(error) => return Err(error),
            };
            walk.read += 1;
            found.extend(piece.items);
            next = piece.next;
            let more = found.len() > room || (found.len() == room && next.is_some());
            if more {
                found.truncate(room);
            }
            match &next {
                _ if more => {
                    return Ok(Capped {
                        items: found,
                        cut: true,
                    });
                }
                None => {
                    return Ok(Capped {
                        items: found,
                        cut: false,
                    });
                }
                Some(next) if next.len() > MARK_CAP => {
                    return Err(Error::broken("the mark of the next page is too long"));
                }
                Some(_) => {}
            }
        }
        Err(Error::TooLarge)
    }
}
