use reqwest::Method;
use serde::{Deserialize, Deserializer};
use tokio::time::{Instant, timeout_at};

use crate::address::{Namespace, Path, Scope};
use crate::client::{Call, JSON, Wire};
use crate::error::Error;
use crate::model::PageMeta;

pub(crate) const METADATA: &str =
    "application/json;as=PartialObjectMetadataList;g=meta.k8s.io;v=v1";
pub(crate) const METADATA_KIND: &str = "PartialObjectMetadataList";
pub(crate) const PAGE: usize = 500;
pub(crate) const HEAVY_PAGE: usize = 50;
pub(crate) const MARK_CAP: usize = 16 << 10;
const GONE: u16 = 410;
const NOT_ACCEPTABLE: u16 = 406;
const UNSELECTIVE: [u16; 5] = [400, 413, 414, 422, 431];

pub(crate) struct Piece<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
}

pub(crate) struct Capped<T> {
    pub items: Vec<T>,
    pub cut: bool,
    pub closed: Vec<Namespace>,
}

pub(crate) trait Placed {
    fn home(&self) -> Option<&str>;
}

impl Scope {
    pub(crate) fn admits(&self, item: &impl Placed) -> bool {
        match self {
            Self::All | Self::Named(_) => true,
            Self::Except(_) => self.holds(item),
        }
    }

    pub(crate) fn holds(&self, item: &impl Placed) -> bool {
        let home = item.home().and_then(|home| Namespace::parse(home).ok());
        self.keeps(home.as_ref())
    }
}

pub(crate) trait Reader {
    type Item;

    fn accept(&self) -> &'static str;

    fn read(&mut self, wire: &Wire, body: &[u8], scope: &Scope)
    -> Result<Piece<Self::Item>, Error>;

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
    T: Placed + for<'de> Deserialize<'de>,
{
    type Item = U;

    fn accept(&self) -> &'static str {
        JSON
    }

    fn read(&mut self, wire: &Wire, body: &[u8], scope: &Scope) -> Result<Piece<U>, Error> {
        let page: Items<T> = wire.decode(body)?;
        let items = page
            .items
            .ok_or_else(|| Error::broken("the answer is not a list"))?;
        Ok(Piece {
            items: items
                .into_iter()
                .filter(|item| scope.admits(item))
                .map(self.0)
                .collect(),
            next: next(page.metadata),
        })
    }
}

struct Walked<T> {
    items: Vec<T>,
    cut: bool,
}

struct Walk {
    until: Instant,
    bytes: usize,
    page: usize,
    read: usize,
}

pub(crate) struct Tries<'s> {
    hiding: Option<&'s str>,
    is_renewed: bool,
}

impl<'s> Tries<'s> {
    pub(crate) fn of(hiding: Option<&'s str>) -> Self {
        Self {
            hiding,
            is_renewed: false,
        }
    }

    pub(crate) fn choose(&self, path: Path) -> Path {
        match self.hiding {
            Some(hiding) => path.fields(hiding),
            None => path,
        }
    }

    pub(crate) fn again(&mut self, error: &Error) -> bool {
        match error.status() {
            Some(GONE) => !std::mem::replace(&mut self.is_renewed, true),
            Some(status) if UNSELECTIVE.contains(&status) => self.hiding.take().is_some(),
            _ => false,
        }
    }
}

impl Wire {
    pub(crate) async fn capped<R: Reader>(
        &self,
        scope: &Scope,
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
            closed: Vec::new(),
        };
        let places = scope.places();
        let hiding = scope.hiding();
        let mut refused = None;
        for place in &places {
            let (bytes, read) = (walk.bytes, walk.read);
            let room = most - found.items.len();
            let mut tries = Tries::of(hiding.as_deref());
            let walked = loop {
                let path = || tries.choose(path(*place));
                let walked = self.steps(path, reader, scope, &mut walk, room).await;
                match &walked {
                    Err(error) if tries.again(error) => {
                        (walk.bytes, walk.read) = (bytes, read);
                    }
                    _ => break walked,
                }
            };
            let walked = match (walked, place) {
                (Err(error @ Error::Forbidden { .. }), Some(place)) => {
                    found.closed.push((*place).clone());
                    refused.get_or_insert(error);
                    continue;
                }
                (walked, _) => walked?,
            };
            found.items.extend(walked.items);
            if walked.cut {
                found.cut = true;
                break;
            }
        }
        match refused {
            Some(error) if found.closed.len() == places.len() => Err(error),
            _ => Ok(found),
        }
    }

    async fn steps<R: Reader>(
        &self,
        path: impl Fn() -> Path,
        reader: &mut R,
        scope: &Scope,
        walk: &mut Walk,
        room: usize,
    ) -> Result<Walked<R::Item>, Error> {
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
                            return Ok(Walked {
                                items: found,
                                cut: true,
                            });
                        }
                        None => return Err(Error::TooLarge),
                    }
                    reader.read(self, &body, scope)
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
                    return Ok(Walked {
                        items: found,
                        cut: true,
                    });
                }
                None => {
                    return Ok(Walked {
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
