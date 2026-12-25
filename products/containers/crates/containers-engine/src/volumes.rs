use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::decode::or_default;
use crate::engine::{Engine, Inspect};
use crate::error::Error;
use crate::http::{ANSWER_LIMIT, Request};
use crate::path::Path;
use crate::wire::Timeouts;

const VOLUME: &str = "the name of the volume";

pub struct Volumes<'a> {
    engine: &'a Engine,
    within: Timeouts,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Volume {
    pub name: String,
    pub driver: String,
    pub mountpoint: String,
    #[serde(default, deserialize_with = "or_default")]
    pub created_at: String,
    #[serde(default, deserialize_with = "or_default")]
    pub scope: String,
    #[serde(default, deserialize_with = "or_default")]
    pub labels: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    pub options: BTreeMap<String, String>,
}

impl<'a> Volumes<'a> {
    pub(crate) fn new(engine: &'a Engine, within: Timeouts) -> Self {
        Self { engine, within }
    }

    pub fn list(&self) -> Result<Vec<Volume>, Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Said {
            #[serde(default, deserialize_with = "or_default")]
            volumes: Vec<Volume>,
        }
        let said: Said = self.engine.read(self.path(), self.within)?;
        Ok(said.volumes)
    }

    pub fn inspect(&self, name: &str) -> Result<Inspect<Volume>, Error> {
        self.engine
            .inspect(self.path().name(VOLUME, name)?, self.within)
    }

    pub fn create(&self, body: &Value) -> Result<Volume, Error> {
        let request = Request::post(self.path().fixed("create")).with(body);
        self.engine
            .ask(&request, self.within)?
            .body
            .json(ANSWER_LIMIT)
    }

    pub fn remove(&self, name: &str) -> Result<(), Error> {
        let path = self.path().name(VOLUME, name)?.flag("force", false)?;
        self.engine
            .ask(&Request::delete(path), self.within)
            .map(drop)
    }

    fn path(&self) -> Path {
        self.engine.path().fixed("volumes")
    }
}
