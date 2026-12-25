use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::containers::{CONTAINER, Created};
use crate::decode::{or_default, tidied};
use crate::engine::{Engine, Inspect};
use crate::error::Error;
use crate::http::{ANSWER_LIMIT, Request};
use crate::path::{Path, printable};
use crate::wire::Timeouts;

const NETWORK: &str = "the number or the name of the network";

pub struct Networks<'a> {
    engine: &'a Engine,
    within: Timeouts,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Network {
    pub id: String,
    pub name: String,
    pub driver: String,
    #[serde(default, deserialize_with = "or_default")]
    pub created: String,
    #[serde(default, deserialize_with = "or_default")]
    pub scope: String,
    #[serde(default, deserialize_with = "or_default")]
    pub internal: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub labels: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    pub options: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    pub containers: BTreeMap<String, NetworkMember>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NetworkMember {
    #[serde(rename = "Name", default, deserialize_with = "or_default")]
    pub name: String,
    #[serde(rename = "IPv4Address", default, deserialize_with = "or_default")]
    pub ipv4_address: String,
}

impl<'a> Networks<'a> {
    pub(crate) fn new(engine: &'a Engine, within: Timeouts) -> Self {
        Self { engine, within }
    }

    pub fn list(&self) -> Result<Vec<Network>, Error> {
        self.engine.read(self.path(), self.within)
    }

    pub fn inspect(&self, id: &str) -> Result<Inspect<Network>, Error> {
        self.engine.inspect(self.of(id)?, self.within)
    }

    pub fn create(&self, body: &Value) -> Result<Created, Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Said {
            id: String,
            #[serde(default, deserialize_with = "tidied")]
            warning: String,
        }
        let request = Request::post(self.path().fixed("create")).with(body);
        let answer = self.engine.ask(&request, self.within)?;
        let said: Said = answer.body.json(ANSWER_LIMIT)?;
        Ok(Created {
            id: said.id,
            warnings: Some(said.warning)
                .filter(|warning| !warning.is_empty())
                .into_iter()
                .collect(),
        })
    }

    pub fn remove(&self, id: &str) -> Result<(), Error> {
        self.engine
            .ask(&Request::delete(self.of(id)?), self.within)
            .map(drop)
    }

    pub fn connect(&self, id: &str, container: &str, aliases: &[&str]) -> Result<(), Error> {
        printable(CONTAINER, container)?;
        self.post(
            self.of(id)?.fixed("connect"),
            &json!({ "Container": container, "EndpointConfig": { "Aliases": aliases } }),
        )
    }

    pub fn disconnect(&self, id: &str, container: &str) -> Result<(), Error> {
        printable(CONTAINER, container)?;
        self.post(
            self.of(id)?.fixed("disconnect"),
            &json!({ "Container": container, "Force": false }),
        )
    }

    fn post(&self, path: Path, body: &Value) -> Result<(), Error> {
        self.engine
            .ask(&Request::post(path).with(body), self.within)
            .map(drop)
    }

    fn path(&self) -> Path {
        self.engine.path().fixed("networks")
    }

    fn of(&self, id: &str) -> Result<Path, Error> {
        self.path().name(NETWORK, id)
    }
}
