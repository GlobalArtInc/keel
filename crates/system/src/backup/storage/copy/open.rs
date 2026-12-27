use std::fmt;
use std::io;

use keel_sdk::bytes::Bytes;
use keel_sdk::download::Body;
use keel_sdk::futures::stream::{self, StreamExt as _};
use keel_sdk::prelude::*;

use super::brief;
use super::read::{Held, Reading};

const TAIL: usize = 64 << 10;

pub struct Opened {
    pub size: u64,
    pub body: Body,
}

impl fmt::Debug for Opened {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Opened")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Opened {
    pub(super) async fn of(held: Held) -> Result<Self> {
        let begun = brief(held.begun_at_once()).await;
        let outlet = Outlet {
            reading: held.reading(begun)?,
            text: Vec::new(),
        };
        Ok(Self {
            size: outlet.reading.held.size,
            body: stream::try_unfold(Some(outlet), given).boxed(),
        })
    }
}

struct Outlet {
    reading: Reading,
    text: Vec<u8>,
}

async fn given(outlet: Option<Outlet>) -> io::Result<Option<(Bytes, Option<Outlet>)>> {
    let Some(Outlet {
        mut reading,
        mut text,
    }) = outlet
    else {
        return Ok(None);
    };
    loop {
        let is_more = reading.next(&mut text).await.map_err(|error| {
            tracing::warn!(
                copy = %reading.held.copy,
                error = %error,
                "a copy was cut off while it was being downloaded"
            );
            io::Error::other(error)
        })?;
        if !is_more {
            return Ok((!text.is_empty()).then(|| (Bytes::from(text), None)));
        }
        if text.len() >= 2 * TAIL {
            let tail = text.split_off(text.len() - TAIL);
            let outlet = Outlet {
                reading,
                text: tail,
            };
            return Ok(Some((Bytes::from(text), Some(outlet))));
        }
    }
}
