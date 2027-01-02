use std::collections::HashMap;

use keel::prelude::*;
use keel_vm_agent::names::HOST_INVENTORY;
use keel_vm_agent::ops::host::{HostInventory, InventoryArgs, MachineSeen};

use crate::drive::{Links, PAGE};

pub(crate) struct Inventory<'a> {
    links: &'a Links,
    node: Id,
    request: String,
    pages: Vec<HostInventory>,
    is_over: bool,
}

pub(crate) struct Told<'a> {
    pub(crate) machines: HashMap<Id, &'a MachineSeen>,
    pub(crate) is_node_stopping: bool,
}

impl<'a> Inventory<'a> {
    pub(crate) fn of(links: &'a Links, node: Id) -> Self {
        Self {
            links,
            node,
            request: Id::generate().to_string(),
            pages: Vec::new(),
            is_over: false,
        }
    }

    pub(crate) async fn page(&mut self, at: usize) -> Result<Option<&HostInventory>> {
        while self.pages.len() <= at && !self.is_over {
            self.ask().await?;
        }
        Ok(self.pages.get(at))
    }

    async fn through(&mut self, last: Id) -> Result<Option<&[HostInventory]>> {
        let mut at = 0;
        loop {
            let Some(page) = self.page(at).await? else {
                return Ok(None);
            };
            if page.next.is_none_or(|next| next >= last) {
                return Ok(self.pages.get(..=at));
            }
            at += 1;
        }
    }

    pub(crate) async fn machines(
        &mut self,
        last: Id,
        boot: Option<&str>,
    ) -> Result<Option<Told<'_>>> {
        let node = self.node;
        let Some(pages) = self.through(last).await? else {
            return Ok(None);
        };
        if pages.iter().any(|page| page.boot_id.as_deref() != boot) {
            tracing::warn!(%node, "the node was started again while it was asked, and what it told of its machines is not used");
            return Ok(None);
        }
        let machines = pages.iter().flat_map(|page| &page.machines);
        Ok(Some(Told {
            machines: machines.map(|machine| (machine.id, machine)).collect(),
            is_node_stopping: pages.iter().any(|page| page.stopping),
        }))
    }

    async fn ask(&mut self) -> Result<()> {
        let node = self.node;
        let remote = self.links.nodes.host(&node, &self.request)?;
        let after = self.pages.last().and_then(|page| page.next);
        let page = InventoryArgs { after, limit: PAGE };
        let told = remote.op::<_, HostInventory>(HOST_INVENTORY, &page).await;
        self.is_over = true;
        match told {
            Ok(page) if page.next.is_some() && page.next <= after => {
                tracing::warn!(%node, "the node tells its machines without an end, and which of them run is not known until the next look at it");
            }
            Ok(page) => {
                self.is_over = page.next.is_none();
                self.pages.push(page);
            }
            Err(error) => {
                tracing::warn!(%node, error = %error, "which machines run is not known until the next look at the node");
            }
        }
        Ok(())
    }
}
