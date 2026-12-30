use std::collections::{BTreeSet, HashMap};

use keel::prelude::*;
use keel::sdk::system::Caller;
use keel_containers_publish::api::{
    Asking, Deed, HOSTING_OFF, Look, Place, Standing, Wanted, Website, Websites, Withdrawn,
};

pub static MODULE: ModuleDef = ModuleDef {
    id: "containers_publication_off",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["containers_publication"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.provide::<dyn Websites>(Arc::new(Off));
    Ok(())
}

struct Off;

fn off() -> KeelError {
    KeelError::conflict(HOSTING_OFF)
}

#[async_trait]
impl Websites for Off {
    fn is_here(&self) -> bool {
        false
    }

    fn is_on(&self, _: &dyn Components) -> bool {
        false
    }

    fn may(&self, _: &dyn Asking, _: Deed) -> bool {
        false
    }

    async fn admitted(&self, _: &dyn Caller, _: Vec<String>) -> Result<BTreeSet<String>> {
        Ok(BTreeSet::new())
    }

    async fn users(&self, _: &dyn Asking, _: &OptionsQuery) -> Result<Choices> {
        Ok(Choices::default())
    }

    async fn vacant(&self, _: &dyn Asking, _: &str) -> Result<bool> {
        Err(off())
    }

    async fn publish(&self, _: &dyn Asking, _: Wanted) -> Result<Website> {
        Err(off())
    }

    async fn retarget(&self, _: &dyn Asking, _: &str, _: &str, _: &str) -> Result<()> {
        Err(off())
    }

    async fn unpublish(&self, _: &dyn Asking, _: &str, _: &str) -> Result<Withdrawn> {
        Err(off())
    }

    async fn gone(&self, _: &dyn Asking, _: &[String]) -> Result<BTreeSet<String>> {
        Ok(BTreeSet::new())
    }

    async fn missing(&self, _: &dyn Caller, _: &[String]) -> Result<BTreeSet<String>> {
        Ok(BTreeSet::new())
    }

    async fn standing(&self, _: &dyn Caller, _: &str) -> Result<Standing> {
        Ok(Standing::Unsettled)
    }

    async fn look(&self, _: &dyn Asking, _: &[Place]) -> Result<HashMap<String, Look>> {
        Ok(HashMap::new())
    }
}
