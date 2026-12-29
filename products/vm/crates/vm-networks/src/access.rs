use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::AccountSource;

use crate::api::{NetworkRef, Networks, shown_to};
use crate::network;

const DETACHED: &str = "vm.network.error.detached";
const ROW: &str = "vm.network.error.row";

#[derive(Default)]
pub(crate) struct StoredNetworks {
    accounts: OnceLock<Arc<dyn AccountSource>>,
}

impl StoredNetworks {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        self.accounts
            .set(ctx.require::<dyn AccountSource>()?)
            .map_err(|_| KeelError::internal(DETACHED))
    }

    async fn usable(&self, db: &Db, account: &Id) -> Result<Condition> {
        let accounts = self
            .accounts
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))?;
        shown_to::<network::Entity>(accounts.as_ref(), account, db).await
    }
}

#[async_trait]
impl Networks for StoredNetworks {
    async fn by_id(&self, db: &Db, id: &Id) -> Result<Option<NetworkRef>> {
        network::Entity::find_by_id(id.to_string())
            .one(db)
            .await?
            .map(reference)
            .transpose()
    }

    async fn usable_by(&self, db: &Db, account: &Id) -> Result<Vec<NetworkRef>> {
        network::Entity::find()
            .filter(self.usable(db, account).await?)
            .order_by_asc(network::Column::Name)
            .order_by_asc(network::Column::Id)
            .all(db)
            .await?
            .into_iter()
            .map(reference)
            .collect()
    }

    async fn one_usable_by(&self, db: &Db, id: &Id, account: &Id) -> Result<Option<NetworkRef>> {
        if db.is_transaction() {
            let held = network::Entity::find_by_id(id.to_string())
                .lock_shared()
                .one(db)
                .await?;
            if held.is_none() {
                return Ok(None);
            }
        }
        network::Entity::find_by_id(id.to_string())
            .filter(self.usable(db, account).await?)
            .one(db)
            .await?
            .map(reference)
            .transpose()
    }
}

pub(crate) fn reference(row: network::Model) -> Result<NetworkRef> {
    let unknown = |member: &str| {
        KeelError::internal(ROW)
            .param("id", row.id.as_str())
            .param("member", member)
    };
    Ok(NetworkRef {
        id: row.id.parse().map_err(|_| unknown("id"))?,
        cluster: row.cluster_id.parse().map_err(|_| unknown("cluster"))?,
        vlan: row
            .vlan
            .map(u16::try_from)
            .transpose()
            .map_err(|_| unknown("vlan"))?,
        name: row.name,
        bridge: row.bridge,
    })
}
