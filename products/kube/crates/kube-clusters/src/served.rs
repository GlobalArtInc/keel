use keel::sdk::tokio::sync::OnceCell;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::catalog::Entry;
use keel_kube_client::{Client, Discovery, Found};

use crate::probe;
use crate::workload_page::within;

#[derive(Default)]
pub(crate) struct ServedKinds(OnceCell<Option<Found>>);

impl ServedKinds {
    pub(crate) async fn may_have(&self, client: &Client, entry: &Entry, until: Instant) -> bool {
        let found = self.0.get_or_init(|| named(client, until)).await;
        found.as_ref().is_none_or(|found| {
            let is_named = found
                .resources
                .iter()
                .any(|own| own.group == entry.group && own.plural == entry.plural);
            is_named || found.silent.iter().any(|group| group == entry.group)
        })
    }
}

async fn named(client: &Client, until: Instant) -> Option<Found> {
    match within(until, client.discovery()).await {
        Ok(Discovery::Known(found)) => Some(found),
        Ok(Discovery::Unknown) => None,
        Err(error) => {
            tracing::debug!(
                server = %client.server(),
                reason = probe::reason(&error),
                "a cluster did not name its own kinds"
            );
            None
        }
    }
}
