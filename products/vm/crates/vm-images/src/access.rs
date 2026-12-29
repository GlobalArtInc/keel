use std::collections::HashMap;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Query;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel::sdk::system::AccountSource;

use crate::api::{Arch, CopyState, Family, Firmware, ImageCopy, ImageRef, Images};
use crate::audience::shown_to;
use crate::{copy, image};

const DETACHED: &str = "vm.image.error.detached";
const ROW: &str = "vm.image.error.row";

#[derive(Default)]
pub(crate) struct StoredImages {
    accounts: OnceLock<Arc<dyn AccountSource>>,
}

impl StoredImages {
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
        Ok(Condition::all()
            .add(image::Column::State.eq(image::ACTIVE))
            .add(shown_to(accounts.as_ref(), account, db).await?))
    }

    pub(crate) async fn offered(&self, db: &Db, account: &Id) -> Result<Condition> {
        let delivered = Query::select()
            .column(copy::Column::ImageId)
            .from(copy::Entity)
            .and_where(copy::Column::State.eq(CopyState::Ready.as_str()))
            .to_owned();
        Ok(self
            .usable(db, account)
            .await?
            .add(image::Column::Id.in_subquery(delivered)))
    }
}

#[async_trait]
impl Images for StoredImages {
    async fn by_id(&self, db: &Db, id: &Id) -> Result<Option<ImageRef>> {
        let found = image::Entity::find_by_id(id.to_string()).one(db).await?;
        Ok(references(db, found.into_iter().collect()).await?.pop())
    }

    async fn usable_by(&self, db: &Db, account: &Id) -> Result<Vec<ImageRef>> {
        let rows = image::Entity::find()
            .filter(self.usable(db, account).await?)
            .order_by_asc(image::Column::Name)
            .order_by_asc(image::Column::Id)
            .all(db)
            .await?;
        references(db, rows).await
    }

    async fn one_usable_by(&self, db: &Db, id: &Id, account: &Id) -> Result<Option<ImageRef>> {
        if db.is_transaction() {
            let held = image::Entity::find_by_id(id.to_string())
                .lock_shared()
                .one(db)
                .await?;
            if held.is_none() {
                return Ok(None);
            }
        }
        let found = image::Entity::find_by_id(id.to_string())
            .filter(self.usable(db, account).await?)
            .one(db)
            .await?;
        Ok(references(db, found.into_iter().collect()).await?.pop())
    }
}

pub(crate) async fn copies_of<C: ConnectionTrait>(
    db: &C,
    images: &[image::Model],
) -> Result<HashMap<String, Vec<copy::Model>>> {
    let mut copies: HashMap<String, Vec<copy::Model>> = HashMap::new();
    let ids = images.iter().map(|image| image.id.as_str());
    for copy in copy::Entity::find()
        .filter(copy::Column::ImageId.is_in(ids))
        .order_by_asc(copy::Column::NodeId)
        .order_by_asc(copy::Column::StorageId)
        .all(db)
        .await?
    {
        copies.entry(copy.image_id.clone()).or_default().push(copy);
    }
    Ok(copies)
}

async fn references(db: &Db, images: Vec<image::Model>) -> Result<Vec<ImageRef>> {
    let mut copies = copies_of(db, &images).await?;
    images
        .into_iter()
        .map(|image| {
            let copies = copies.remove(&image.id).unwrap_or_default();
            reference(image, copies)
        })
        .collect()
}

fn reference(row: image::Model, copies: Vec<copy::Model>) -> Result<ImageRef> {
    let unknown = |member: &str| {
        KeelError::internal(ROW)
            .param("id", row.id.as_str())
            .param("member", member)
    };
    let copies = copies
        .into_iter()
        .map(|copy| {
            Ok(ImageCopy {
                node: copy.node_id.parse().map_err(|_| unknown("node"))?,
                storage: copy.storage_id.parse().map_err(|_| unknown("storage"))?,
                state: CopyState::from_name(&copy.state).ok_or_else(|| unknown("state"))?,
                digest: copy.digest,
            })
        })
        .collect::<Result<_>>()?;
    Ok(ImageRef {
        id: row.id.parse().map_err(|_| unknown("id"))?,
        family: Family::from_name(&row.family).ok_or_else(|| unknown("family"))?,
        arch: Arch::from_name(&row.arch).ok_or_else(|| unknown("arch"))?,
        min_disk_mib: u64::try_from(row.min_disk_mib).map_err(|_| unknown("minDiskMib"))?,
        firmware: match row.firmware.as_str() {
            "bios" => Firmware::Bios,
            "uefi" => Firmware::Uefi,
            _ => return Err(unknown("firmware")),
        },
        name: row.name,
        version: row.version,
        login: row.login,
        copies,
    })
}
