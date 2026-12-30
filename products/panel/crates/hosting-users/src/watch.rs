use std::sync::OnceLock;

use keel::prelude::*;

use crate::api::HostingUserWatch;

const MISSING: &str = "keel.error.service_missing";

#[derive(Default)]
pub(crate) struct Watches(OnceLock<Vec<HostingUserWatch>>);

impl Watches {
    pub(crate) fn fill<'a>(&self, watches: impl IntoIterator<Item = &'a HostingUserWatch>) {
        if self.0.set(watches.into_iter().cloned().collect()).is_err() {
            tracing::warn!(
                "the watches of the hosting users were filled twice; the first set stands"
            );
        }
    }

    pub(crate) async fn tell(&self, db: &Db) -> Result<()> {
        let watches = self.0.get().ok_or_else(|| {
            KeelError::unavailable(MISSING).param("service", "the watches of the hosting users")
        })?;
        for watch in watches {
            watch.changed(db).await?;
        }
        Ok(())
    }

    pub(crate) async fn mention(&self, db: &Db) {
        if let Err(error) = self.tell(db).await {
            tracing::warn!(
                error = %error,
                "a module that follows the hosting users did not take in the change yet"
            );
        }
    }
}
