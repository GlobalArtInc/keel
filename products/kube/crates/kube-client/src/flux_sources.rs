use serde::Deserialize;

use crate::address::{Namespace, ObjectKind, Path, Scope};
use crate::client::Client;
use crate::error::Error;
use crate::pages::{Objects, Placed};
use crate::source::shown_address;
use crate::text::clean;

const NAME_CAP: usize = 253;
const ADDRESS_CAP: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluxSources {
    pub sources: Vec<FluxSource>,
    pub cut: bool,
    pub closed: Vec<Namespace>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluxSource {
    pub name: String,
    pub namespace: Option<Namespace>,
    pub address: String,
}

#[derive(Deserialize)]
struct RawSource {
    metadata: Option<RawMeta>,
    spec: Option<RawSpec>,
}

#[derive(Default, Deserialize)]
struct RawMeta {
    name: Option<String>,
    namespace: Option<String>,
}

#[derive(Deserialize)]
struct RawSpec {
    url: Option<String>,
}

impl Placed for RawSource {
    fn home(&self) -> Option<&str> {
        self.metadata.as_ref()?.namespace.as_deref()
    }
}

impl Client {
    pub async fn flux_sources(
        &self,
        kind: &ObjectKind,
        scope: &Scope,
        most: usize,
    ) -> Result<FluxSources, Error> {
        let found = self
            .wire
            .capped(
                scope,
                |namespace| Path::of(kind, namespace),
                &mut Objects(RawSource::read),
                most,
            )
            .await?;
        Ok(FluxSources {
            sources: found.items.into_iter().flatten().collect(),
            cut: found.cut,
            closed: found.closed,
        })
    }
}

impl RawSource {
    fn read(self) -> Option<FluxSource> {
        let own = self.metadata.unwrap_or_default();
        let name = own.name?;
        let url = self.spec.and_then(|spec| spec.url)?;
        let address = shown_address(&url)?;
        let is_plain = clean(&address, ADDRESS_CAP) == address;
        is_plain.then(|| FluxSource {
            name: clean(&name, NAME_CAP),
            namespace: own
                .namespace
                .and_then(|namespace| Namespace::parse(&namespace).ok()),
            address,
        })
    }
}
