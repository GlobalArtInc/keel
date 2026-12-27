use keel_sdk::prelude::*;
use keel_storage::{Checked, Keys, Place};

use super::given::Reached;

#[async_trait]
pub trait StorageProbe: Send + Sync {
    async fn check(&self, place: &Place, keys: &Keys, class: Option<&str>) -> Checked;
}

pub(super) async fn probe<P>(call: &Call<P>, reached: &Reached) -> Checked {
    match call.require::<dyn StorageProbe>() {
        Ok(other) => {
            other
                .check(&reached.place, &reached.keys, reached.class.as_deref())
                .await
        }
        Err(_) => reached.client.check().await,
    }
}
