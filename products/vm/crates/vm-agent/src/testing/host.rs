use std::sync::OnceLock;

use keel::prelude::*;
use keel_host::api::{HostExecutor, Origin};

use super::FakeNode;
use super::node::failure;
use crate::errors::UNREACHABLE;

const SECTION: &str = "host";

pub static HOST: ModuleDef = ModuleDef {
    id: "host",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init,
};

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct HostConfig {
    node: String,
}

#[derive(Default)]
struct Wired(OnceLock<Arc<FakeNode>>);

fn init(r: &mut Registrar) -> Result<()> {
    let wired = Arc::new(Wired::default());
    let attached = Arc::clone(&wired);
    r.provide::<dyn HostExecutor>(wired)
        .contribute(ConfigSection::new::<HostConfig>(SECTION))
        .attach(move |ctx| async move {
            let config = ctx.config::<HostConfig>()?;
            let node = FakeNode::registered(&config.node).ok_or_else(|| {
                failure(
                    UNREACHABLE,
                    "the section host names no fake node that is alive",
                )
            })?;
            attached
                .0
                .set(node)
                .map_err(|_| failure(UNREACHABLE, "the fake host was attached twice"))
        });
    Ok(())
}

#[async_trait]
impl HostExecutor for Wired {
    async fn execute(&self, origin: &Origin, op: &str, args: Value) -> Result<Value> {
        match self.0.get() {
            Some(node) => node.execute(origin, op, args).await,
            None => Err(failure(UNREACHABLE, "the fake host is not attached")),
        }
    }
}
